//! Recorded-tier regression tests.
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn selected(d: &Path) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d).args(["select", "--paths"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn repo_with_recording(tool: Option<&str>) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("pkg/core.py", "from pkg.util import f\n\ndef g():\n    return f()\n"),
        ("tests/test_core.py", "from pkg.core import g\n\ndef test_g():\n    assert g() == 1\n"),
    ] {
        write(d.path(), p, c);
    }
    assert!(bin().arg("--root").arg(d.path()).arg("record").output().unwrap().status.success());
    let p = d.path().join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let fp = m["cache"]["pytest"]["tests/test_core.py"]["fp"].as_str().unwrap().to_string();
    // Measured: the test reached core.py only, never util.py.
    let mut rec = serde_json::json!({ "fp": fp, "files": ["pkg/core.py", "tests/test_core.py"] });
    if let Some(t) = tool {
        rec["tool"] = serde_json::json!(t);
    }
    m["rec"] = serde_json::json!({ "pytest": { "tests/test_core.py": rec } });
    std::fs::write(p, serde_json::to_string(&m).unwrap()).unwrap();
    d
}

#[test]
fn recording_from_a_different_coverage_tool_is_ignored() {
    // Matching/unknown version: the measurement is trusted (util.py was not reached).
    let d = repo_with_recording(None);
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    assert!(selected(d.path()).is_empty());
    // A recording stamped by some other tool version falls back to the static graph.
    let d = repo_with_recording(Some("coverage 0.0.0-someone-else"));
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    assert_eq!(selected(d.path()), ["tests/test_core.py".to_string()].into_iter().collect());
}

/// A doctest-only file has nothing to measure; it must not stop the crate's other tests from being
/// measured. Needs `cargo llvm-cov`; skipped when it is not installed.
#[test]
fn unmeasurable_units_do_not_abort_recording_of_the_rest() {
    let ok = Command::new("cargo").args(["llvm-cov", "--version"]).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok {
        common::skip_or_fail("cargo-llvm-cov", "cargo-llvm-cov not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("Cargo.toml", "[package]\nname = \"c\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        // `a.rs` sorts first and has only a doctest; `b.rs` has a real inline test.
        ("src/lib.rs", "pub mod a;\npub mod b;\n"),
        ("src/a.rs", "/// ```\n/// assert_eq!(c::a::one(), 1);\n/// ```\npub fn one() -> i32 { 1 }\n"),
        ("src/b.rs", "pub fn two() -> i32 { 2 }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::two(), 2); }\n}\n"),
    ] {
        write(d.path(), p, c);
    }
    let o = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    assert!(m["rec"]["cargo"].get("src/b.rs").is_some(), "src/b.rs must be measured: {}", m["rec"]);
}

/// zod's tests were started with a package manager the project refuses, so every unit "failed when run alone".
/// `--lenient` skipped all 205, wrote a baseline with nothing measured and exited 0.
#[test]
fn lenient_recording_fails_when_no_unit_of_a_runner_could_run() {
    let d = tempfile::tempdir().unwrap();
    // A launcher that always exits non-zero, on every platform: this binary with a command it does not have.
    let launcher = format!("\"{}\" no-such-command", env!("CARGO_BIN_EXE_trimtest")).replace('\\', "/");
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n".to_string()),
        ("trimtest.toml", format!("[runner]\npython = '{launcher}'\n")),
        ("pkg/__init__.py", String::new()),
        ("pkg/a.py", "def f():\n    return 1\n".to_string()),
        ("tests/test_a.py", "from pkg.a import f\n\ndef test_a():\n    assert f() == 1\n".to_string()),
        ("tests/test_b.py", "from pkg.a import f\n\ndef test_b():\n    assert f() == 1\n".to_string()),
    ] {
        write(d.path(), p, &c);
    }
    let o = bin().arg("--root").arg(d.path()).args(["record", "--coverage", "--lenient"]).output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success(), "a recording that measured nothing must fail: {}{err}", String::from_utf8_lossy(&o.stdout));
    assert!(err.contains("all 2 test unit(s) failed when run alone") && err.contains("[runner]"), "{err}");
    assert!(!d.path().join(".trimtest/map.json").exists(), "no baseline may be written");
}

/// coverage.py ignores `--include` when the project's config sets `source`, which would drop files
/// outside it from the recording. Needs python3 with pytest and coverage; skipped otherwise.
#[test]
fn coveragerc_source_does_not_narrow_the_recording() {
    let has =
        |m: &str| trimtest_core::proc::command(&["python3".to_string(), "-c".to_string(), format!("import {m}")], std::path::Path::new(".")).output().map(|o| o.status.success()).unwrap_or(false);
    if !has("pytest") || !has("coverage") {
        common::skip_or_fail("python", "python3 with pytest and coverage not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n"),
        (".coveragerc", "[run]\nsource = pkg\n"),
        ("pkg/__init__.py", ""),
        ("pkg/a.py", "def f():\n    return 1\n"),
        ("helper/__init__.py", ""),
        ("helper/h.py", "def g():\n    return 2\n"),
        (
            "tests/test_x.py",
            "import sys, os\nsys.path.insert(0, os.path.dirname(os.path.dirname(__file__)))\nfrom pkg.a import f\nfrom helper.h import g\n\ndef test_x():\n    assert f() + g() == 3\n",
        ),
    ] {
        write(d.path(), p, c);
    }
    let o = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    let files = m["rec"]["pytest"]["tests/test_x.py"]["files"].to_string();
    assert!(files.contains("helper/h.py") && files.contains("pkg/a.py"), "recording must include files outside `source`: {files}");
}

#[test]
fn conftest_scope_rule_defers_to_a_valid_recording() {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("pkg/core.py", "def g():\n    return 2\n"),
        // conftest imports util, so a static graph must assume every test is affected by util.
        ("tests/conftest.py", "from pkg import util  # noqa\n"),
        ("tests/test_a.py", "from pkg.core import g\n\ndef test_a():\n    assert g() == 2\n"),
        ("tests/test_b.py", "from pkg.core import g\n\ndef test_b():\n    assert g() == 2\n"),
    ] {
        write(d.path(), p, c);
    }
    assert!(bin().arg("--root").arg(d.path()).arg("record").output().unwrap().status.success());
    let p = d.path().join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let fp = m["cache"]["pytest"]["tests/test_a.py"]["fp"].as_str().unwrap().to_string();
    // test_a was measured and never ran util.py; test_b has no recording. A recording lists the conftest it ran
    // (a scope file missing from it was added later, and the recording cannot speak for it).
    m["rec"] = serde_json::json!({ "pytest": { "tests/test_a.py": { "fp": fp, "files": ["pkg/core.py", "tests/conftest.py", "tests/test_a.py"] } } });
    std::fs::write(&p, serde_json::to_string(&m).unwrap()).unwrap();
    write(d.path(), "pkg/util.py", "def f():\n    return 5\n");
    let got = selected(d.path());
    assert!(!got.contains("tests/test_a.py"), "recorded test is decided by its measurement: {got:?}");
    assert!(got.contains("tests/test_b.py"), "unrecorded test still falls back to the static scope rule: {got:?}");
}
