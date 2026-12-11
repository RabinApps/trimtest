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
