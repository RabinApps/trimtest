//! `trimtest explain`: why a test was, or was not, selected.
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

fn selected(d: &TempDir) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--paths"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Simulate a `record --coverage` result by editing `.trimtest/map.json`.
fn inject_rec_exec(d: &TempDir, test: &str, files: &[&str], exec: serde_json::Value) {
    let p = d.path().join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let fp = m["cache"]["pytest"][test]["fp"].as_str().unwrap().to_string();
    m["rec"] = serde_json::json!({ "pytest": { test: { "fp": fp, "files": files, "exec": exec } } });
    std::fs::write(p, serde_json::to_string(&m).unwrap()).unwrap();
}

const UTIL: &str =
    "LIMIT = 5\n\ndef f():\n    return 1\n\ndef g():\n    return LIMIT\n\nclass Box:\n    size = 2\n\n    def area(self):\n        return self.size\n\nif __name__ == \"__main__\":\n    print(f())\n";

fn explain_json(d: &TempDir, args: &[&str]) -> serde_json::Value {
    let out = bin().arg("--root").arg(d.path()).arg("explain").args(args).arg("--json").output().unwrap();
    assert!(out.status.success(), "explain failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("not json ({e}): {}", String::from_utf8_lossy(&out.stdout)))
}

fn explain_text(d: &TempDir, args: &[&str]) -> String {
    let out = bin().arg("--root").arg(d.path()).arg("explain").args(args).output().unwrap();
    assert!(out.status.success(), "explain failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn strs(v: &serde_json::Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

fn explain_repo() -> TempDir {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", UTIL),
        ("tests/test_a.py", "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n"),
        ("tests/test_free.py", "def test_z():\n    pass\n"),
    ]);
    inject_rec_exec(&d, "tests/test_a.py", &["pkg/util.py", "tests/test_a.py"], serde_json::json!({ "pkg/util.py": ["f"] }));
    d
}

#[test]
fn explain_names_changed_unit_and_file_for_recorded_pick() {
    let d = explain_repo();
    write(d.path(), "pkg/util.py", &UTIL.replacen("    return 1\n", "    return 2\n", 1));
    assert_eq!(selected(&d), set(&["tests/test_a.py"]));
    let v = explain_json(&d, &["tests/test_a.py"]);
    assert_eq!(v["selected"], true);
    assert_eq!(v["tier"], "recorded");
    assert_eq!(v["adapter"], "pytest");
    assert_eq!(strs(&v["changed_files"]), vec!["pkg/util.py"]);
    assert_eq!(strs(&v["changed_units"]), vec!["f"]);
    assert!(strs(&v["changed"]).contains(&"pkg/util.py".to_string()));
    assert!(v["baseline_id"].is_string());
    let t = explain_text(&d, &["tests/test_a.py"]);
    assert!(t.contains("pkg/util.py"), "{t}");
    assert!(t.contains("changed unit"), "{t}");
    assert!(t.contains("recorded coverage"), "{t}");
}

#[test]
fn explain_why_not_selected_names_recording_and_static_difference() {
    let d = explain_repo();
    // `g` changed; the test only ran `f`, so the recording rules it out; the static graph cannot.
    write(d.path(), "pkg/util.py", &UTIL.replacen("return LIMIT", "return LIMIT + 1", 1));
    assert_eq!(selected(&d), set(&[]));
    let v = explain_json(&d, &["tests/test_a.py"]);
    assert_eq!(v["selected"], false);
    assert_eq!(v["verdict"]["status"], "not_selected");
    assert_eq!(v["verdict"]["has_recording"], true);
    assert_eq!(v["verdict"]["would_select_static"], true);
    let t = explain_text(&d, &["tests/test_a.py"]);
    assert!(t.contains("NOT selected"), "{t}");
    assert!(t.contains("--tier static"), "{t}");
    assert!(t.contains("pkg/util.py"), "{t}");

    // A test that nothing reaches: the static graph does not pick it either.
    let v = explain_json(&d, &["tests/test_free.py"]);
    assert_eq!(v["selected"], false);
    assert_eq!(v["verdict"]["would_select_static"], false);
}

#[test]
fn explain_unknown_test_says_cannot_tell() {
    let d = explain_repo();
    write(d.path(), "pkg/util.py", &UTIL.replacen("    return 1\n", "    return 2\n", 1));
    assert_eq!(selected(&d), set(&["tests/test_a.py"]));
    let v = explain_json(&d, &["tests/test_nope.py"]);
    assert_eq!(v["selected"], false);
    assert_eq!(v["verdict"]["status"], "unknown");
    let t = explain_text(&d, &["tests/test_nope.py"]);
    assert!(t.contains("cannot tell"), "{t}");
    assert!(!t.contains("safe to skip"), "{t}");
}

#[test]
fn explain_with_base_recomputes_without_a_previous_run() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "pyproject.toml", "[project]\nname='x'\n");
    write(p, "m.py", "def f():\n    return 1\n");
    write(p, "test_m.py", "from m import f\n\ndef test_f():\n    assert f() == 1\n");
    let git = |args: &[&str]| {
        let s = Command::new("git").args(args).current_dir(p).output().unwrap();
        assert!(s.status.success(), "{}", String::from_utf8_lossy(&s.stderr));
    };
    git(&["init", "-q"]);
    git(&["-c", "user.email=a@b.c", "-c", "user.name=t", "add", "-A"]);
    git(&["-c", "user.email=a@b.c", "-c", "user.name=t", "commit", "-qm", "init"]);
    write(p, "m.py", "def f():\n    return 2\n");
    assert!(!p.join(".trimtest/last-selection.json").exists());
    let v = explain_json(&d, &["test_m.py", "--base", "HEAD"]);
    assert_eq!(v["selected"], true);
    assert_eq!(strs(&v["changed_files"]), vec!["m.py"]);
}
