//! `run` with a changed file that no test is known to reach. Under the default `warn` the selected tests run, but the
//! run must not look like a pass: it exits 3 (selection uncertain), as `select --exit-code` does. A failure still exits
//! 1, and `--strict` runs everything and keeps its own exit code.
mod common;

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

/// A recorded Python project with one passing unittest and an unrelated data file, then the data file is edited.
/// Nothing imports `data/rates.json`, so the change is unobserved.
fn repo() -> TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "data/rates.json", "{\"eur\": 1}\n");
    write(d.path(), "tests/__init__.py", "");
    write(d.path(), "tests/test_plain.py", "import unittest\n\nclass T(unittest.TestCase):\n    def test_plain(self):\n        self.assertTrue(True)\n");
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "data/rates.json", "{\"eur\": 2}\n");
    d
}

fn run(d: &TempDir, extra: &[&str]) -> std::process::Output {
    bin().arg("--root").arg(d.path()).arg("run").args(extra).output().unwrap()
}

#[test]
fn passing_run_with_an_unobserved_change_exits_3() {
    let d = repo();
    let out = run(&d, &[]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(3), "an untraced change must not look like a clean pass\n{text}");
    assert!(text.contains("data/rates.json"), "the unobserved file is still reported\n{text}");
}

#[test]
fn strict_runs_everything_and_keeps_its_own_exit_code() {
    let d = repo();
    let out = run(&d, &["--strict"]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_failing_test_still_exits_1_when_a_change_is_unobserved() {
    let d = repo();
    write(d.path(), "tests/test_plain.py", "import unittest\n\nclass T(unittest.TestCase):\n    def test_plain(self):\n        self.assertTrue(False)\n");
    let out = run(&d, &[]);
    assert_eq!(out.status.code(), Some(1), "a failure outranks uncertainty\n{}", String::from_utf8_lossy(&out.stderr));
}

/// Two Python projects. `b` is fully run by an edit to its config, so one adapter runs everything while `a` still
/// has an untraced change: `a`'s test reads its data file through a computed path, so nothing links them.
/// The run must not exit 0 just because another adapter ran in full.
#[test]
fn an_untraced_change_still_exits_3_when_another_adapter_runs_in_full() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "trimtest.toml", "[[project]]\nkind = \"python\"\ndir = \"a\"\n\n[[project]]\nkind = \"python\"\ndir = \"b\"\n");
    for p in ["a", "b"] {
        write(d.path(), &format!("{p}/pyproject.toml"), "[project]\nname='x'\n");
        write(d.path(), &format!("{p}/tests/__init__.py"), "");
        write(d.path(), &format!("{p}/tests/test_{p}.py"), "import unittest\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        self.assertTrue(True)\n");
    }
    write(d.path(), "shared/data/rates.json", "{\"eur\": 1}\n");
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "b/pyproject.toml", "[project]\nname='y'\n");
    write(d.path(), "shared/data/rates.json", "{\"eur\": 2}\n");
    let out = run(&d, &[]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(3), "an untraced change must not look like a clean pass even when another adapter runs in full\n{text}");
}

/// A data file under `docs/` that a test reads through a computed path is not documentation: nothing links the test
/// to it, and `--strict` must still run it, so a broken value fails the run.
#[test]
fn a_data_file_under_docs_is_not_silent_when_a_test_reads_it() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "docs/rates.txt", "1\n");
    write(d.path(), "tests/__init__.py", "");
    // The path is built at runtime, so no import or literal links the test to docs/rates.txt.
    write(
        d.path(),
        "tests/test_rates.py",
        "import os, unittest\n\nclass T(unittest.TestCase):\n    def test_rate(self):\n        root = os.path.dirname(os.path.dirname(__file__))\n        d = os.path.join(root, ''.join(map(chr, [100, 111, 99, 115])))\n        p = os.path.join(d, sorted(os.listdir(d))[0])\n        self.assertEqual(open(p).read().strip(), '1')\n",
    );
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "docs/rates.txt", "2\n");
    let out = run(&d, &["--strict"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(1), "--strict must run the test that reads the changed data file, and it fails\n{text}");
}

/// A `[map]` rule that selects a test for a file means the file is reached: it is not reported as unobserved. The
/// test here is a Node test with a recording, the case where the listing used to include the mapped file.
#[test]
fn a_mapped_file_that_selects_a_test_is_not_unobserved() {
    let node = Command::new("node").arg("--version").output().ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().trim_start_matches('v').split('.').next()?.parse::<u32>().ok());
    if node.map(|m| m < 22).unwrap_or(true) {
        common::skip_or_fail("node22", "node 22+ not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "trimtest.toml", "[map]\n\"lib/**\" = [\"test/a.test.js\"]\n");
    write(d.path(), "package.json", "{\"name\":\"n\",\"private\":true,\"scripts\":{\"test\":\"node --test\"}}");
    write(d.path(), "src/math.js", "function add(a, b) { return a + b; }\nmodule.exports = { add };\n");
    write(d.path(), "lib/other.js", "module.exports = 1;\n");
    write(
        d.path(),
        "test/a.test.js",
        "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/math');\ntest('add', () => assert.ok(add(1, 2) === 3));\n",
    );
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "lib/other.js", "module.exports = 2;\n");
    let out = bin().arg("--root").arg(d.path()).args(["select", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let unobserved: Vec<&str> = v["unobserved"].as_array().unwrap().iter().filter_map(|s| s.as_str()).collect();
    assert!(!unobserved.contains(&"lib/other.js"), "the mapped file reaches test/a.test.js, so it is not unobserved: {v}");
}

/// A top-level document with no extension (`README`, `LICENSE`) is documentation, so editing it is silent and a
/// passing run does not exit 3.
#[test]
fn an_extensionless_top_level_doc_does_not_make_a_passing_run_uncertain() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "tests/__init__.py", "");
    write(d.path(), "tests/test_plain.py", "import unittest\n\nclass T(unittest.TestCase):\n    def test_plain(self):\n        self.assertTrue(True)\n");
    write(d.path(), "README", "old\n");
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "README", "new\n");
    let out = run(&d, &[]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "a README edit is documentation, not an untraced change\n{text}");
}

/// `--project a` narrows the run to `a`. When `a` runs in full, the untraced change in `shared/` is outside every
/// project this run covers, so a passing narrowed run must still exit 3 rather than look like a clean pass.
#[test]
fn a_narrowed_run_with_a_full_project_still_exits_3_for_an_untraced_change() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "trimtest.toml", "[[project]]\nkind = \"python\"\ndir = \"a\"\n\n[[project]]\nkind = \"python\"\ndir = \"b\"\n");
    for p in ["a", "b"] {
        write(d.path(), &format!("{p}/pyproject.toml"), "[project]\nname='x'\n");
        write(d.path(), &format!("{p}/tests/__init__.py"), "");
        write(d.path(), &format!("{p}/tests/test_{p}.py"), "import unittest\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        self.assertTrue(True)\n");
    }
    write(d.path(), "shared/data/rates.json", "{\"eur\": 1}\n");
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "a/pyproject.toml", "[project]\nname='y'\n");
    write(d.path(), "shared/data/rates.json", "{\"eur\": 2}\n");
    let out = run(&d, &["--project", "a"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(3), "a narrowed run must not hide an untraced change outside its projects\n{text}");
}

/// A file the project ignores (a test runner's result cache) is not test input, so changing it is not an untraced change
/// and a passing run exits 0. The ignore rule is recorded before the baseline, as in a real project.
#[test]
fn a_gitignored_file_is_not_an_untraced_change() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), ".gitignore", ".cache-test\n");
    write(d.path(), "tests/__init__.py", "");
    write(d.path(), "tests/test_plain.py", "import unittest\n\nclass T(unittest.TestCase):\n    def test_plain(self):\n        self.assertTrue(True)\n");
    write(d.path(), ".cache-test", "old\n");
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), ".cache-test", "new\n");
    let out = run(&d, &[]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "an ignored file is not an untraced change\n{text}");
}

/// A narrowed run covers only its selected projects. An untraced file that a selected project runs in full is covered
/// by that run, and one that belongs to a project the run did not select is out of its scope: both exit 0. This is the
/// shape of the repo's own dogfood job (`run --project cargo --project go`).
#[test]
fn a_narrowed_run_ignores_untraced_files_its_projects_cover_or_exclude() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "trimtest.toml", "[[project]]\nkind = \"python\"\ndir = \"a\"\n\n[[project]]\nkind = \"python\"\ndir = \"b\"\n");
    for p in ["a", "b"] {
        write(d.path(), &format!("{p}/pyproject.toml"), "[project]\nname='x'\n");
        write(d.path(), &format!("{p}/tests/__init__.py"), "");
        write(d.path(), &format!("{p}/tests/test_{p}.py"), "import unittest\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        self.assertTrue(True)\n");
        write(d.path(), &format!("{p}/tools/helper.py"), "x = 1\n");
    }
    write(d.path(), "b/tools/other.py", "y = 1\n");
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "a/pyproject.toml", "[project]\nname='y'\n");
    write(d.path(), "a/tools/helper.py", "x = 2\n");
    write(d.path(), "b/tools/other.py", "y = 2\n");
    let out = run(&d, &["--project", "a"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "a file covered by a full selected project, or outside the selected projects, is not uncertain\n{text}");
}

/// Two python projects where a `[map]` rule ties the unowned `shared/data/x.json` to a test in `b`. Both are recorded,
/// then the mapped file and an unrelated unowned file (`shared/data/y.json`, which nothing reaches) are edited.
fn mapped_two_project_repo(change: &[&str]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "trimtest.toml", "[[project]]\nkind = \"python\"\ndir = \"a\"\n\n[[project]]\nkind = \"python\"\ndir = \"b\"\n\n[map]\n\"shared/data/x.json\" = [\"b/tests/test_b.py\"]\n");
    for p in ["a", "b"] {
        write(d.path(), &format!("{p}/pyproject.toml"), "[project]\nname='x'\n");
        write(d.path(), &format!("{p}/tests/__init__.py"), "");
        write(d.path(), &format!("{p}/tests/test_{p}.py"), "import unittest\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        self.assertTrue(True)\n");
    }
    write(d.path(), "shared/data/x.json", "{\"v\": 1}\n");
    write(d.path(), "shared/data/y.json", "{\"v\": 1}\n");
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    for f in change {
        write(d.path(), f, "{\"v\": 2}\n");
    }
    d
}

fn select_exit(d: &TempDir) -> std::process::Output {
    bin().arg("--root").arg(d.path()).args(["select", "--exit-code", "--project", "a"]).output().unwrap()
}

/// A file a `[map]` rule ties to a test in the unselected project `b` is covered by `b`, not unobserved for `--project a`.
#[test]
fn a_narrowed_run_ignores_a_file_an_unselected_project_reaches_through_a_map_rule() {
    let d = mapped_two_project_repo(&["shared/data/x.json"]);
    let out = run(&d, &["--project", "a"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "x.json is reached by project b's test, so a narrowed run on a is not uncertain\n{text}");
}

/// The same file under `select --exit-code --project a` is not an uncertain selection.
#[test]
fn a_narrowed_select_ignores_a_file_an_unselected_project_reaches_through_a_map_rule() {
    let d = mapped_two_project_repo(&["shared/data/x.json"]);
    let out = select_exit(&d);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "x.json is reached by project b, so select must not exit 3\n{text}");
}

/// A file nothing reaches stays unobserved under `--project a`, even when a mapped sibling is ignored.
#[test]
fn a_narrowed_run_still_exits_3_for_an_unowned_file_nothing_reaches() {
    let d = mapped_two_project_repo(&["shared/data/x.json", "shared/data/y.json"]);
    let out = run(&d, &["--project", "a"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(3), "y.json is reached by no project\n{text}");
}

#[test]
fn a_narrowed_select_still_exits_3_for_an_unowned_file_nothing_reaches() {
    let d = mapped_two_project_repo(&["shared/data/x.json", "shared/data/y.json"]);
    let out = select_exit(&d);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(3), "y.json is reached by no project\n{text}");
}

/// `a` is a Maestro project owning `a/.maestro/*.js`; a `[map]` rule ties `a/.maestro/mapped.js` to a test in the python
/// project `b`. Maestro's own flows reach neither script, so with no `--project` both are unobserved to `a`, and the
/// mapped one is reached by `b`. Committed, then both scripts are edited.
fn maestro_and_python_repo() -> TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "trimtest.toml", "[[project]]\nkind = \"maestro\"\ndir = \"a\"\n\n[[project]]\nkind = \"python\"\ndir = \"b\"\n\n[map]\n\"a/.maestro/mapped.js\" = [\"b/tests/test_b.py\"]\n");
    write(d.path(), "a/.maestro/flow.yaml", "appId: com.x\n---\n- launchApp\n");
    write(d.path(), "a/.maestro/mapped.js", "1\n");
    write(d.path(), "a/.maestro/loose.js", "1\n");
    write(d.path(), "b/pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "b/tests/__init__.py", "");
    write(d.path(), "b/tests/test_b.py", "import unittest\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        self.assertTrue(True)\n");
    write(d.path(), ".gitignore", ".trimtest\n");
    let git = |args: &[&str]| {
        let o = Command::new("git").current_dir(d.path()).args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    git(&["init", "-q", "."]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);
    write(d.path(), "a/.maestro/mapped.js", "2\n");
    d
}

fn select_project_a(d: &TempDir) -> std::process::Output {
    bin().arg("--root").arg(d.path()).args(["select", "--exit-code", "--base", "HEAD", "--project", "a"]).output().unwrap()
}

/// Regression for #117: a changed file a non-selected project reaches (here `b`, through a `[map]` rule) is not
/// unobserved under `--project a`, so `select --exit-code` does not exit 3 for it.
#[test]
fn a_narrowed_select_does_not_count_a_file_a_non_selected_project_reaches_as_unobserved() {
    let d = maestro_and_python_repo();
    let out = select_project_a(&d);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "mapped.js is reached by b, which --project a did not select\n{text}");
}

/// A file no project reaches is still unobserved under `--project a`, next to the mapped one.
#[test]
fn a_narrowed_select_still_exits_3_for_a_file_no_project_reaches_beside_a_mapped_one() {
    let d = maestro_and_python_repo();
    write(d.path(), "a/.maestro/loose.js", "2\n");
    let out = select_project_a(&d);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(3), "loose.js is reached by no project\n{text}");
    assert!(text.contains("loose.js") && !text.contains("  a/.maestro/mapped.js\n"), "only loose.js is reported unobserved\n{text}");
}

/// A workspace whose root manifest is a full-run trigger. Its member manifests are not triggers themselves, but the
/// cargo project runs every test of the workspace in a full run, so a narrowed run that changes them must not exit 3.
#[test]
fn a_narrowed_run_counts_member_manifests_its_full_cargo_run_covers() {
    let d = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let o = Command::new("git").arg("-C").arg(d.path()).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    write(d.path(), "Cargo.toml", "[workspace]\nmembers = [\"crates/x\", \"crates/y\"]\nresolver = \"2\"\n");
    for c in ["x", "y"] {
        write(d.path(), &format!("crates/{c}/Cargo.toml"), &format!("[package]\nname = \"{c}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"));
        write(d.path(), &format!("crates/{c}/src/lib.rs"), "#[test]\nfn it_works() {\n    assert!(true);\n}\n");
    }
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    write(d.path(), "Cargo.toml", "[workspace]\nmembers = [\"crates/x\", \"crates/y\"]\nresolver = \"2\"\n# bumped\n");
    write(d.path(), "crates/x/Cargo.toml", "[package]\nname = \"x\"\nversion = \"0.1.1\"\nedition = \"2021\"\n");
    write(d.path(), "crates/y/Cargo.toml", "[package]\nname = \"y\"\nversion = \"0.1.1\"\nedition = \"2021\"\n");
    let out = run(&d, &["--base", "HEAD", "--project", "cargo"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "member manifests are covered by the cargo project's full run\n{text}");
}

/// A Rust crate whose test embeds `src/hook.cjs`, beside a Python project, with a CI workflow. Then the hook, the
/// workflow (which makes every project run in full) and `extra` are edited.
fn embedded_script_repo(extra: &[&str]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "trimtest.toml", "[[project]]\nkind = \"rust\"\ndir = \".\"\n\n[[project]]\nkind = \"python\"\ndir = \"b\"\n");
    write(d.path(), "Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
    write(d.path(), "src/lib.rs", "const HOOK: &str = include_str!(\"hook.cjs\");\n\n#[test]\nfn hook_is_there() {\n    assert!(!HOOK.is_empty());\n}\n");
    write(d.path(), "b/pyproject.toml", "[project]\nname='b'\n");
    write(d.path(), "b/tests/test_b.py", "import unittest\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        self.assertTrue(True)\n");
    for f in ["src/hook.cjs", "src/loose.cjs", ".github/workflows/docs.yml"] {
        write(d.path(), f, "// 1\n");
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    for f in ["src/hook.cjs", ".github/workflows/docs.yml"].iter().chain(extra) {
        write(d.path(), f, "// 2\n");
    }
    d
}

/// A full run of the selected project runs the test that embeds the changed script, so the script is not untraced,
/// even though the project does not own `.cjs` files and another file is what made it run in full.
#[test]
fn a_narrowed_full_run_covers_a_file_its_own_tests_embed() {
    let out = run(&embedded_script_repo(&[]), &["--project", "cargo"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("FULL RUN"), "the workflow should force a full run\n{text}");
    assert_eq!(out.status.code(), Some(0), "the full run ran the test that embeds the script\n{text}");
}

/// The same run with a script nothing reads: no test is known to reach that one, so the run is still uncertain.
#[test]
fn a_narrowed_full_run_still_exits_3_for_a_file_none_of_its_tests_read() {
    let out = run(&embedded_script_repo(&["src/loose.cjs"]), &["--project", "cargo"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(3), "nothing reads src/loose.cjs\n{text}");
    assert!(text.contains("src/loose.cjs") && !text.contains("  src/hook.cjs"), "only the unread script is untraced\n{text}");
}

/// A recorded pytest project: `tests/conftest.py` imports `helpers.py` and applies to `tests/test_a.py`, which names
/// neither. `lonely/conftest.py` has no test below it.
fn conftest_repo() -> TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n[tool.pytest.ini_options]\n");
    write(d.path(), "helpers.py", "X = 1\n");
    write(d.path(), "tests/conftest.py", "import helpers\n");
    write(d.path(), "tests/test_a.py", "def test_a():\n    assert True\n");
    write(d.path(), "other/test_b.py", "def test_b():\n    assert True\n");
    write(d.path(), "lonely/conftest.py", "Y = 1\n");
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    d
}

/// `select` with `extra`: (stdout and stderr, exit code).
fn select(d: &TempDir, extra: &[&str]) -> (String, Option<i32>) {
    let out = bin().arg("--root").arg(d.path()).arg("select").args(extra).output().unwrap();
    (format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)), out.status.code())
}

/// A `conftest.py` no test imports still reaches the tests it applies to, and so does a file it imports. Reporting
/// either as "no test is known to reach" next to the tests it selected is a contradiction, and made `--strict` run
/// everything.
#[test]
fn a_conftest_that_selects_tests_is_not_reported_as_reaching_none() {
    for changed in ["tests/conftest.py", "helpers.py"] {
        let d = conftest_repo();
        let old = std::fs::read_to_string(d.path().join(changed)).unwrap();
        write(d.path(), changed, &format!("{old}Z = 2\n"));
        for extra in [&[][..], &["--strict"][..]] {
            let (text, _) = select(&d, extra);
            assert!(text.contains("tests/test_a.py"), "{changed} {extra:?}: the test below the conftest runs\n{text}");
            assert!(!text.contains("other/test_b.py"), "{changed} {extra:?}: a test outside its directory does not\n{text}");
            assert!(!text.contains("no test is known to reach") && !text.contains("not known to affect any test"), "{changed} {extra:?}\n{text}");
        }
    }
}

/// A `conftest.py` with no test below it selects nothing: that one is still reported, and `--strict` runs everything.
#[test]
fn a_conftest_with_no_test_below_it_is_still_reported() {
    let d = conftest_repo();
    write(d.path(), "lonely/conftest.py", "Y = 2\n");
    let (text, code) = select(&d, &["--exit-code"]);
    assert!(text.contains("no test is known to reach") && text.contains("lonely/conftest.py"), "{text}");
    assert_eq!(code, Some(3), "{text}");
    let (text, _) = select(&d, &["--strict"]);
    assert!(text.contains("FULL RUN, 2 tests"), "{text}");
}

/// Two Python projects with one passing test each, committed to git, then `edits` are changed.
fn two_projects_repo(edits: &[&str]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let o = Command::new("git").arg("-C").arg(d.path()).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    for p in ["a", "b"] {
        write(d.path(), &format!("{p}/pyproject.toml"), &format!("[project]\nname='{p}'\n"));
        write(d.path(), &format!("{p}/Makefile"), "# 1\n");
        write(d.path(), &format!("{p}/tests/__init__.py"), "");
        write(d.path(), &format!("{p}/used.py"), "X = 1\n");
        write(d.path(), &format!("{p}/loose.py"), "X = 1\n");
        write(d.path(), &format!("{p}/named_by_{p}.txt"), "1\n");
        write(
            d.path(),
            &format!("{p}/tests/test_{p}.py"),
            &format!("import unittest\nimport used\n\nDATA = 'named_by_{p}.txt'\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        self.assertTrue(True)\n"),
        );
    }
    for f in [".github/workflows/ci.yml", ".github/workflows/release.yml", "data/rates.txt"] {
        write(d.path(), f, "# 1\n");
    }
    git(&["init", "-q"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "base"]);
    for f in edits {
        let old = std::fs::read_to_string(d.path().join(f)).unwrap();
        write(d.path(), f, &format!("{old}# 2\n"));
    }
    d
}

/// A full run covers every changed file that triggers it, not only the one its reason names.
#[test]
fn a_passing_full_run_covers_every_trigger_that_changed() {
    let workflows = [".github/workflows/ci.yml", ".github/workflows/release.yml"];
    let of_a = ["a/Makefile", "a/pyproject.toml"];
    // Every project in full, a narrowed run, and one project in full beside one with nothing to run.
    for (edits, extra) in [(&workflows, &[][..]), (&workflows, &["--project", "@a"][..]), (&of_a, &[][..]), (&of_a, &["--project", "@a"][..])] {
        let d = two_projects_repo(edits);
        let out = run(&d, &[&["--base", "HEAD"], extra].concat());
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(text.contains("FULL RUN"), "{edits:?} {extra:?}\n{text}");
        assert!(!text.contains("no test is known to reach"), "{edits:?} {extra:?}\n{text}");
        assert_eq!(out.status.code(), Some(0), "{edits:?} {extra:?}\n{text}");
    }
}

/// Two triggers of one project are no reason for `--strict` to run the others.
#[test]
fn strict_does_not_run_other_projects_for_a_second_trigger() {
    let (text, _) = select(&two_projects_repo(&["a/Makefile", "a/pyproject.toml"]), &["--base", "HEAD", "--strict"]);
    assert!(text.contains("unittest@a: FULL RUN") && text.contains("unittest@b: 0 of 1 tests selected"), "{text}");
}

/// A changed file that is no trigger and that no test reaches is still reported beside two triggers.
#[test]
fn an_untraced_file_beside_two_triggers_still_exits_3() {
    let d = two_projects_repo(&["a/Makefile", "a/pyproject.toml", "data/rates.txt"]);
    let out = run(&d, &["--base", "HEAD"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(3), "{text}");
    assert!(text.contains("  data/rates.txt") && !text.contains("  a/pyproject.toml"), "only the data file is untraced\n{text}");
}

/// A trigger changed beside a file one of the project's tests reaches (a source file, the test itself, a data file it
/// names) does not make that file untraced: the full run ran those tests.
#[test]
fn a_passing_full_run_covers_the_files_its_tests_reach() {
    for changed in ["a/used.py", "a/tests/test_a.py", "a/named_by_a.txt"] {
        for extra in [&[][..], &["--strict"][..], &["--project", "@a"][..]] {
            let d = two_projects_repo(&["a/pyproject.toml", changed]);
            let out = run(&d, &[&["--base", "HEAD"], extra].concat());
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(text.contains("unittest@a: FULL RUN") && !text.contains("unittest@b: FULL RUN"), "{changed} {extra:?}\n{text}");
            assert!(!text.contains("no test is known to reach"), "{changed} {extra:?}\n{text}");
            assert_eq!(out.status.code(), Some(0), "{changed} {extra:?}\n{text}");
        }
    }
}

/// One shard of a run in which every project runs in full.
#[test]
fn a_shard_of_a_full_run_covers_the_files_its_tests_reach() {
    let d = two_projects_repo(&[".github/workflows/ci.yml", "a/used.py"]);
    let out = run(&d, &["--base", "HEAD", "--shard", "1/1"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{text}");
}

/// Deleting a source file with no recording to trace it makes its project run in full, which covers the deletion.
#[test]
fn a_full_run_forced_by_a_deleted_file_covers_it() {
    let d = two_projects_repo(&[]);
    std::fs::remove_file(d.path().join("a/loose.py")).unwrap();
    let out = run(&d, &["--base", "HEAD"]);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("unittest@a: FULL RUN"), "{text}");
    assert_eq!(out.status.code(), Some(0), "{text}");
}

/// A source file no test reaches is as untraced beside a trigger as it is alone: exit 3, and `--strict` runs every
/// project, since another one could depend on it in a way trimtest cannot see.
#[test]
fn an_unreached_source_file_beside_a_trigger_is_still_reported() {
    for edits in [&["a/loose.py"][..], &["a/pyproject.toml", "a/loose.py"][..]] {
        let d = two_projects_repo(edits);
        let out = run(&d, &["--base", "HEAD"]);
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.status.code(), Some(3), "{edits:?}\n{text}");
        assert!(text.contains("  a/loose.py"), "{edits:?}\n{text}");
        let (text, _) = select(&d, &["--base", "HEAD", "--strict"]);
        assert!(text.contains("unittest@a: FULL RUN") && text.contains("unittest@b: FULL RUN"), "{edits:?}\n{text}");
    }
}
