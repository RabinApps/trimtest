//! Renamed and moved files carry their baseline edges and recordings (when provably safe) instead of
//! looking like a deletion plus an addition. Anything ambiguous keeps the conservative behaviour.
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    d
}

fn mv(d: &TempDir, from: &str, to: &str) {
    let dest = d.path().join(to);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::rename(d.path().join(from), dest).unwrap();
}

fn selection(d: &TempDir) -> serde_json::Value {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--json"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn picked(sel: &serde_json::Value) -> BTreeSet<String> {
    sel["adapters"].as_array().unwrap().iter().flat_map(|a| a["selected"].as_array().unwrap().iter()).map(|t| t["test"].as_str().unwrap().to_string()).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Simulate a `record --coverage` result for pytest without the coverage tooling.
fn inject_rec(d: &TempDir, recs: &[(&str, &[&str])]) {
    let p = d.path().join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let mut rec = serde_json::Map::new();
    for (test, files) in recs {
        let fp = m["cache"]["pytest"][test]["fp"].as_str().unwrap().to_string();
        // Line-level data as `record --coverage` writes it: the function that ran in each measured source file.
        let mut exec = serde_json::Map::new();
        if files.contains(&"pkg/util.py") {
            exec.insert("pkg/util.py".to_string(), serde_json::json!(["f"]));
        }
        rec.insert(test.to_string(), serde_json::json!({ "fp": fp, "files": files, "exec": exec }));
    }
    m["rec"] = serde_json::json!({ "pytest": rec });
    std::fs::write(&p, serde_json::to_string(&m).unwrap()).unwrap();
}

fn base_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("pkg/core.py", "from pkg import util\n\ndef g():\n    return util.f()\n"),
        ("pkg/other.py", "def h():\n    return 2\n"),
        ("tests/test_core.py", "from pkg.core import g\n\ndef test_g():\n    assert g() == 1\n"),
        ("tests/test_other.py", "from pkg import other\n\ndef test_h():\n    assert other.h() == 2\n"),
    ]
}

#[test]
fn renamed_test_file_is_not_a_full_run_and_keeps_its_recording() {
    let d = repo(&base_files());
    inject_rec(&d, &[("tests/test_core.py", &["pkg/core.py", "pkg/util.py", "tests/test_core.py"]), ("tests/test_other.py", &["pkg/other.py", "tests/test_other.py"])]);
    mv(&d, "tests/test_core.py", "tests/test_core_renamed.py");
    let sel = selection(&d);
    assert_eq!(picked(&sel), set(&["tests/test_core_renamed.py"]), "only the renamed test runs, not everything: {sel}");
    let reasons: Vec<String> = sel["adapters"][0]["selected"][0]["reasons"].as_array().unwrap().iter().map(|r| r.as_str().unwrap().to_string()).collect();
    assert!(reasons.iter().any(|r| r == "renamed from tests/test_core.py (recording carried over)"), "{reasons:?}");
    // `record` keeps the carried recording under the new name instead of dropping it.
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success());
    let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    let rec = &m["rec"]["pytest"];
    assert!(rec["tests/test_core_renamed.py"].is_object(), "recording remapped: {rec}");
    assert!(rec.get("tests/test_core.py").is_none());
    assert_eq!(rec["tests/test_core_renamed.py"]["files"], serde_json::json!(["pkg/core.py", "pkg/util.py", "tests/test_core_renamed.py"]));
}

#[test]
fn ambiguous_test_renames_stay_conservative() {
    // Two identical tests both renamed: the fingerprint matches two candidates each way.
    let mut files = base_files();
    files.push(("tests/test_dup_a.py", "def test_x():\n    assert True\n"));
    files.push(("tests/test_dup_b.py", "def test_x():\n    assert True\n"));
    let d = repo(&files);
    mv(&d, "tests/test_dup_a.py", "tests/test_dup_c.py");
    mv(&d, "tests/test_dup_b.py", "tests/test_dup_d.py");
    let sel = selection(&d);
    assert!(sel["adapters"][0]["full"].is_string(), "ambiguous rename keeps today's full run: {sel}");
    assert_eq!(picked(&sel).len(), 4);
}

#[test]
fn moved_source_with_unchanged_importers_keeps_edges_and_recordings() {
    let d = repo(&base_files());
    inject_rec(&d, &[("tests/test_core.py", &["pkg/core.py", "pkg/util.py", "tests/test_core.py"])]);
    // `from pkg import util` resolves to the package just as well: importer text is untouched.
    mv(&d, "pkg/util.py", "pkg/util/__init__.py");
    let sel = selection(&d);
    assert!(sel["adapters"][0]["full"].is_null(), "a provable move is not a full run: {sel}");
    assert!(!picked(&sel).contains("tests/test_core.py"), "recorded test, identical code, importers resolve the same: {sel}");
    assert!(!picked(&sel).contains("tests/test_other.py"));
}

#[test]
fn moved_source_whose_importer_text_changed_still_selects_dependents() {
    let d = repo(&base_files());
    inject_rec(&d, &[("tests/test_core.py", &["pkg/core.py", "pkg/util.py", "tests/test_core.py"])]);
    mv(&d, "pkg/util.py", "pkg/lib/util.py");
    write(d.path(), "pkg/lib/__init__.py", "");
    write(d.path(), "pkg/core.py", "from pkg.lib import util\n\ndef g():\n    return util.f()\n");
    let sel = selection(&d);
    assert!(picked(&sel).contains("tests/test_core.py"), "importer changed with the move: {sel}");
}

#[test]
fn moved_source_that_breaks_an_unchanged_importer_is_still_selected() {
    // core.py is untouched but now imports a module that no longer exists at that path.
    let d = repo(&base_files());
    inject_rec(&d, &[("tests/test_core.py", &["pkg/core.py", "pkg/util.py", "tests/test_core.py"])]);
    mv(&d, "pkg/util.py", "pkg/lib/util.py");
    write(d.path(), "pkg/lib/__init__.py", "");
    let sel = selection(&d);
    assert!(picked(&sel).contains("tests/test_core.py"), "unresolved import after a move must run the test: {sel}");
}
