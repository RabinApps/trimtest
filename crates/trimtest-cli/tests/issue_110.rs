//! #110: `.trimtest/` keeps itself out of git, and `--base` output tells untracked files apart from the diff.
use std::path::Path;
use std::process::{Command, Output};

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn t(d: &Path, args: &[&str]) -> Output {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    o
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn git(d: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "core.excludesFile=", "-c", "core.hooksPath="])
        .args(args)
        .current_dir(d)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    out(&o)
}

/// A committed project that has a `trimtest.toml` but never saw `trimtest init`.
fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "trimtest.toml", "");
    write(d.path(), "tests/test_a.py", "def test_a():\n    assert True\n");
    git(d.path(), &["init", "-q"]);
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "base"]);
    d
}

#[test]
fn select_does_not_leave_trimtest_dir_in_git_status() {
    let d = repo();
    t(d.path(), &["select", "--base", "HEAD"]);
    assert!(d.path().join(".trimtest/last-selection.json").exists());
    assert_eq!(git(d.path(), &["status", "--porcelain"]), "");
}

#[test]
fn record_does_not_leave_trimtest_dir_in_git_status() {
    let d = repo();
    t(d.path(), &["record"]);
    assert!(d.path().join(".trimtest/map.json").exists());
    assert_eq!(git(d.path(), &["status", "--porcelain"]), "");
}

#[test]
fn an_existing_gitignore_inside_trimtest_is_left_alone() {
    let d = repo();
    write(d.path(), ".trimtest/.gitignore", "*\n!map.json\n");
    t(d.path(), &["record"]);
    assert_eq!(std::fs::read_to_string(d.path().join(".trimtest/.gitignore")).unwrap(), "*\n!map.json\n");
}

#[test]
fn init_adds_the_ignore_rule_when_trimtest_toml_already_exists() {
    let d = repo();
    t(d.path(), &["init"]);
    let gi = std::fs::read_to_string(d.path().join(".gitignore")).unwrap();
    assert!(gi.lines().any(|l| l == ".trimtest/"), "{gi}");
}

#[test]
fn base_output_counts_untracked_files_and_hints_at_non_source_ones() {
    let d = repo();
    write(d.path(), "tests/test_a.py", "def test_a():\n    assert 1\n");
    write(d.path(), "coverage_add.lcov", "x\n");
    write(d.path(), "coverage_html_new/amber.png", "x\n");
    let text = out(&t(d.path(), &["select", "--base", "HEAD", "--verbose"]));
    assert!(text.contains("3 changed file(s), 2 untracked"), "{text}");
    assert!(text.contains("changed: coverage_add.lcov (untracked)"), "{text}");
    assert!(text.lines().any(|l| l == "  changed: tests/test_a.py"), "{text}");
    assert!(text.contains(".gitignore"), "{text}");
}

#[test]
fn an_untracked_source_file_gets_no_junk_hint() {
    let d = repo();
    write(d.path(), "tests/test_b.py", "def test_b():\n    assert True\n");
    let text = out(&t(d.path(), &["select", "--base", "HEAD"]));
    assert!(text.contains("1 changed file(s), 1 untracked"), "{text}");
    assert!(!text.contains("not source files"), "{text}");
}

#[test]
fn a_clean_diff_says_nothing_about_untracked_files() {
    let d = repo();
    write(d.path(), "tests/test_a.py", "def test_a():\n    assert 1\n");
    let text = out(&t(d.path(), &["select", "--base", "HEAD"]));
    assert!(text.contains("1 changed file(s)\n"), "{text}");
}
