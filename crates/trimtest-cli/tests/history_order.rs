//! `.trimtest/history.json` orders the selected tests (recent and frequent failures first) without
//! changing which tests are selected. A missing or corrupt history leaves the order alone.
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

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// Three tests that all import `pkg/util.py`, recorded, then `util.py` edited: all three are affected.
fn repo() -> TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "pkg/__init__.py", "");
    write(d.path(), "pkg/util.py", "def f():\n    return 1\n");
    for t in ["a", "b", "c"] {
        write(d.path(), &format!("tests/test_{t}.py"), &format!("from pkg import util\n\ndef test_{t}():\n    assert util.f() == 1\n"));
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    d
}

fn selected_in_order(d: &TempDir) -> Vec<String> {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--json"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    let sel: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    sel["adapters"].as_array().unwrap().iter().flat_map(|a| a["selected"].as_array().unwrap().iter()).map(|t| t["test"].as_str().unwrap().to_string()).collect()
}

fn as_set(v: &[String]) -> BTreeSet<String> {
    v.iter().cloned().collect()
}

#[test]
fn recent_failures_run_first_and_the_selected_set_is_unchanged() {
    let d = repo();
    let plain = selected_in_order(&d);
    assert_eq!(plain, ["tests/test_a.py", "tests/test_b.py", "tests/test_c.py"], "no history: rank then name");
    let t = now();
    let history = serde_json::json!({
        "version": 1,
        "tests": { "tests/test_c.py": { "runs": 4, "passes": 3, "fails": 1, "flaky_passes": 0, "last_flaky": 0, "last_seen": t, "last_fail": t } }
    });
    write(d.path(), ".trimtest/history.json", &history.to_string());
    let ordered = selected_in_order(&d);
    assert_eq!(as_set(&ordered), as_set(&plain), "the same tests are selected");
    assert_eq!(ordered, ["tests/test_c.py", "tests/test_a.py", "tests/test_b.py"], "the recently failing test runs first");
}

#[test]
fn a_corrupt_or_wrong_version_history_leaves_the_order_alone() {
    let d = repo();
    let plain = selected_in_order(&d);
    write(d.path(), ".trimtest/history.json", "{ not json");
    assert_eq!(selected_in_order(&d), plain, "corrupt history: unchanged order");
    let other_version = serde_json::json!({ "version": 99, "tests": { "tests/test_c.py": { "runs": 1, "fails": 1, "last_fail": now() } } });
    write(d.path(), ".trimtest/history.json", &other_version.to_string());
    assert_eq!(selected_in_order(&d), plain, "other-version history: unchanged order");
}
