//! Regression tests for issue #46: non-code files (fixtures) that tests load by directory, path
//! prefix, or glob must select the tests that read them. A file no test references stays unobserved.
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

/// `select --json` value after the edits were applied.
fn select_json(d: &TempDir) -> serde_json::Value {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--json"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Paths of the selected tests across all adapters.
fn selected(v: &serde_json::Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for a in v["adapters"].as_array().into_iter().flatten() {
        for t in a["selected"].as_array().into_iter().flatten() {
            if let Some(s) = t["test"].as_str() {
                out.insert(s.to_string());
            }
        }
    }
    out
}

fn unobserved(v: &serde_json::Value) -> BTreeSet<String> {
    v["unobserved"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const PYPROJECT: &str = "[project]\nname='x'\n";

/// The shared fixture set: two JSON files under `Tests/RelayContract/transcripts/`.
fn transcripts() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Tests/RelayContract/transcripts/01-run-lifecycle.json", "{\"a\": 1}\n"),
        ("Tests/RelayContract/transcripts/02-declines.json", "{\"b\": 2}\n"),
    ]
}

/// A fixture under `Tests/RelayContract/transcripts/` is read by directory: the test source names
/// the directory, not the file name.
#[test]
fn directory_referenced_fixture_selects_its_test() {
    let mut files = vec![
        ("pyproject.toml", PYPROJECT),
        ("suites/test_relay.py", "import os\n\ndef test_relay():\n    os.listdir(\"Tests/RelayContract/transcripts/\")\n"),
    ];
    files.extend(transcripts());
    let d = repo(&files);
    write(d.path(), "Tests/RelayContract/transcripts/01-run-lifecycle.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("suites/test_relay.py"), "directory mention must select the test: {v}");
    assert!(!unobserved(&v).contains("Tests/RelayContract/transcripts/01-run-lifecycle.json"), "a linked fixture must not be unobserved: {v}");
}

/// A fixture is read by a glob: the test source has `transcripts/*.json`.
#[test]
fn glob_referenced_fixture_selects_its_test() {
    let mut files = vec![
        ("pyproject.toml", PYPROJECT),
        ("suites/test_glob.py", "import glob\n\ndef test_glob():\n    glob.glob(\"Tests/RelayContract/transcripts/*.json\")\n"),
    ];
    files.extend(transcripts());
    let d = repo(&files);
    write(d.path(), "Tests/RelayContract/transcripts/01-run-lifecycle.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("suites/test_glob.py"), "glob mention must select the test: {v}");
    assert!(!unobserved(&v).contains("Tests/RelayContract/transcripts/01-run-lifecycle.json"), "a linked fixture must not be unobserved: {v}");
}

/// A fixture is read through a built path: the test source joins a directory and a name.
#[test]
fn built_path_referenced_fixture_selects_its_test() {
    let mut files = vec![
        ("pyproject.toml", PYPROJECT),
        ("suites/test_built.py", "def test_built(name):\n    open(\"Tests/RelayContract/transcripts/\" + name)\n"),
    ];
    files.extend(transcripts());
    let d = repo(&files);
    write(d.path(), "Tests/RelayContract/transcripts/01-run-lifecycle.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("suites/test_built.py"), "built path must select the test: {v}");
    assert!(!unobserved(&v).contains("Tests/RelayContract/transcripts/01-run-lifecycle.json"), "a linked fixture must not be unobserved: {v}");
}

/// A fixture that no test references still lands in `unobserved`.
#[test]
fn unreferenced_fixture_stays_unobserved() {
    let d = repo(&[
        ("pyproject.toml", PYPROJECT),
        ("suites/test_x.py", "def test_x():\n    pass\n"),
        ("misc/unreferenced.json", "{\"c\": 3}\n"),
    ]);
    write(d.path(), "misc/unreferenced.json", "{\"c\": 4}\n");
    let v = select_json(&d);
    assert_eq!(unobserved(&v), set(&["misc/unreferenced.json"]), "{v}");
    assert!(selected(&v).is_empty(), "no test may be selected for an unreferenced file: {v}");
}

/// A changed file under a directory that holds test sources selects the tests in that directory.
#[test]
fn file_under_a_test_directory_selects_that_directories_tests() {
    let d = repo(&[
        ("pyproject.toml", PYPROJECT),
        ("Tests/RelayContract/test_dir.py", "def test_dir():\n    pass\n"),
        ("Tests/RelayContract/data/notes.json", "{\"n\": 1}\n"),
    ]);
    write(d.path(), "Tests/RelayContract/data/notes.json", "{\"n\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("Tests/RelayContract/test_dir.py"), "directory ownership must select the tests in that directory: {v}");
    assert!(!unobserved(&v).contains("Tests/RelayContract/data/notes.json"), "a linked fixture must not be unobserved: {v}");
}
