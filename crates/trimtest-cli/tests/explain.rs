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

/// A static import chain: pkg/util.py <- pkg/mid.py <- tests/test_chain.py.
fn chain_repo() -> TempDir {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("pkg/mid.py", "from pkg.util import f\n\ndef g():\n    return f()\n"),
        ("tests/test_chain.py", "from pkg.mid import g\n\ndef test_g():\n    assert g() == 1\n"),
    ]);
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    assert_eq!(selected(&d), set(&["tests/test_chain.py"]));
    d
}

fn explain_graph(d: &TempDir, args: &[&str]) -> std::process::Output {
    bin().arg("--root").arg(d.path()).arg("explain").args(args).output().unwrap()
}

#[test]
fn graph_dot_snapshot_for_static_chain() {
    let d = chain_repo();
    let out = explain_graph(&d, &["tests/test_chain.py", "--graph", "dot"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let expected = r##"digraph trimtest {
  rankdir=LR;
  node [shape=box];
  "pkg/util.py" [style=filled, fillcolor="#fde68a"];
  "pkg/mid.py";
  "tests/test_chain.py" [style="bold,filled", fillcolor="#bbf7d0"];
  "pkg/util.py" -> "pkg/mid.py" [label="static import chain"];
  "pkg/mid.py" -> "tests/test_chain.py" [label="static import chain"];
}
"##;
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
}

#[test]
fn graph_mermaid_contains_expected_edge() {
    let d = chain_repo();
    let out = explain_graph(&d, &["tests/test_chain.py", "--graph", "mermaid"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.starts_with("flowchart LR\n"), "{text}");
    assert!(text.contains("n0[\"pkg/util.py\"]"), "{text}");
    assert!(text.contains("n2[\"tests/test_chain.py\"]"), "{text}");
    // The changed file feeds the middle module, which feeds the test.
    assert!(text.lines().any(|l| l.trim() == "n0 -->|static import chain| n1"), "{text}");
    assert!(text.lines().any(|l| l.trim() == "n1 -->|static import chain| n2"), "{text}");
}

#[test]
fn graph_html_is_one_self_contained_svg_page() {
    let d = chain_repo();
    let out = explain_graph(&d, &["tests/test_chain.py", "--graph", "html"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.starts_with("<!DOCTYPE html>"), "{text}");
    assert!(text.contains("<svg"), "{text}");
    assert!(text.contains("pkg/mid.py"), "{text}");
    // No external resources: no scripts, stylesheets or links to other hosts.
    assert!(!text.contains("<script"), "{text}");
    assert!(!text.contains("<link"), "{text}");
    assert!(!text.contains("http"), "{text}");
}

#[test]
fn graph_caps_nodes_and_says_it_was_truncated() {
    // A changed file that 250 tests import: the graph would have 251 nodes, the cap is 200.
    let mut files: Vec<(String, String)> =
        vec![("pyproject.toml".into(), "[project]\nname='x'\n".into()), ("pkg/__init__.py".into(), String::new()), ("pkg/util.py".into(), "def f():\n    return 1\n".into())];
    for i in 0..250 {
        files.push((format!("tests/test_{i:03}.py"), "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n".into()));
    }
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let d = repo(&refs);
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    assert_eq!(selected(&d).len(), 250);
    let out = explain_graph(&d, &["pkg/util.py", "--graph", "dot"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("truncated"), "{text}");
    let nodes = text.lines().filter(|l| l.trim_start().starts_with('"') && !l.contains("->")).count();
    assert!(nodes <= 200, "{nodes} nodes\n{text}");
}

#[test]
fn graph_refuses_a_test_that_was_not_selected() {
    let d = chain_repo();
    let out = explain_graph(&d, &["tests/test_nope.py", "--graph", "dot"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not selected"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn graph_recorded_selection_draws_the_changed_file_edge() {
    // The recording shows test_a executed `f` in pkg/util.py: that execution is the edge that selected it.
    let d = explain_repo();
    write(d.path(), "pkg/util.py", &UTIL.replacen("    return 1\n", "    return 2\n", 1));
    assert_eq!(selected(&d), set(&["tests/test_a.py"]));
    let out = explain_graph(&d, &["tests/test_a.py", "--graph", "dot"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("\"pkg/util.py\" -> \"tests/test_a.py\" [label=\"recorded coverage edge\"];"), "{text}");
}
