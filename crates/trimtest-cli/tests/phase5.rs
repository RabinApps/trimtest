//! CLI surface: check, strict, github output, project/shard, exit-code, init, explain.
use std::path::Path;
use std::process::{Command, Output};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn t(d: &Path, args: &[&str]) -> Output {
    bin().arg("--root").arg(d).args(args).output().unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("tests/test_a.py", "from pkg.util import f\n\ndef test_a():\n    assert f() == 1\n"),
        ("tests/test_b.py", "from pkg.util import f\n\ndef test_b():\n    assert f() == 1\n"),
        ("tests/test_c.py", "def test_c():\n    assert True\n"),
        ("notes/readme.cfg", "a=1\n"),
    ] {
        write(d.path(), p, c);
    }
    assert!(t(d.path(), &["record"]).status.success());
    d
}

#[test]
fn check_reports_config_errors_with_the_file_name() {
    let d = repo();
    write(d.path(), "trimtest.toml", "bogus_key = 1\n");
    let o = t(d.path(), &["check"]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("trimtest.toml") && err.contains("bogus_key"), "{err}");
    write(d.path(), "trimtest.toml", "ignore = [\"a[\"]\n");
    let o = t(d.path(), &["check"]);
    assert!(!o.status.success(), "bad glob must be rejected");
    write(d.path(), "trimtest.toml", "ignore = [\"vendor/**\"]\n");
    let o = t(d.path(), &["check"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(out(&o).contains("pytest"));
}

#[test]
fn init_template_is_idempotent_and_parses() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "tests/test_a.py", "def test_a(): pass\n");
    assert!(t(d.path(), &["init"]).status.success());
    let first = std::fs::read_to_string(d.path().join("trimtest.toml")).unwrap();
    let gi = std::fs::read_to_string(d.path().join(".gitignore")).unwrap();
    assert!(t(d.path(), &["init"]).status.success());
    assert_eq!(first, std::fs::read_to_string(d.path().join("trimtest.toml")).unwrap());
    assert_eq!(gi, std::fs::read_to_string(d.path().join(".gitignore")).unwrap());
    // Uncommenting the documented top-level keys must still parse (they precede the tables).
    let uncommented = first
        .replace("# ignore =", "ignore =")
        .replace("# exclude_projects =", "exclude_projects =")
        .replace("# on_unobserved =", "on_unobserved =")
        .replace("# unobserved_exclude =", "unobserved_exclude =");
    write(d.path(), "trimtest.toml", &uncommented);
    assert!(t(d.path(), &["check"]).status.success(), "{}", String::from_utf8_lossy(&t(d.path(), &["check"]).stderr));
}

#[test]
fn strict_runs_everything_when_a_change_reaches_no_test() {
    let d = repo();
    write(d.path(), "notes/readme.cfg", "a=2\n");
    let normal = out(&t(d.path(), &["select", "--paths"]));
    assert!(normal.trim().is_empty(), "{normal}");
    let strict = out(&t(d.path(), &["select", "--paths", "--strict"]));
    assert_eq!(strict.lines().count(), 3, "{strict}");
    write(d.path(), "trimtest.toml", "on_unobserved = \"full\"\n");
    assert_eq!(out(&t(d.path(), &["select", "--paths"])).lines().count(), 3);
}

#[test]
fn excluded_paths_never_trigger_strict_or_exit_3() {
    // Like `repo()`, but the config is in place before recording: writing `trimtest.toml`
    // afterwards would itself be a changed file no test reaches.
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("tests/test_a.py", "from pkg.util import f\n\ndef test_a():\n    assert f() == 1\n"),
        ("tests/test_b.py", "from pkg.util import f\n\ndef test_b():\n    assert f() == 1\n"),
        ("tests/test_c.py", "def test_c():\n    assert True\n"),
        ("notes/readme.cfg", "a=1\n"),
        ("trimtest.toml", "unobserved_exclude = [\"notes/**\"]\n"),
    ] {
        write(d.path(), p, c);
    }
    assert!(t(d.path(), &["record"]).status.success());
    write(d.path(), "notes/readme.cfg", "a=2\n");
    let strict = out(&t(d.path(), &["select", "--paths", "--strict"]));
    assert!(strict.trim().is_empty(), "acknowledged paths must not force a full run: {strict}");
    assert_eq!(t(d.path(), &["select", "--exit-code"]).status.code(), Some(0));
    // Deleting an acknowledged file is likewise silent (no orphan-deleted full run).
    std::fs::remove_file(d.path().join("notes/readme.cfg")).unwrap();
    let strict = out(&t(d.path(), &["select", "--paths", "--strict"]));
    assert!(strict.trim().is_empty(), "deleted acknowledged file must not force a full run: {strict}");
    assert_eq!(t(d.path(), &["select", "--exit-code"]).status.code(), Some(0));
}

#[test]
fn exit_code_and_github_output() {
    let d = repo();
    assert_eq!(t(d.path(), &["select", "--exit-code"]).status.code(), Some(0));
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    assert_eq!(t(d.path(), &["select", "--exit-code"]).status.code(), Some(1));
    let gh = d.path().join("gh_out");
    let o = bin().arg("--root").arg(d.path()).args(["select", "--format", "github"]).env("GITHUB_OUTPUT", &gh).output().unwrap();
    assert!(o.status.success());
    let text = std::fs::read_to_string(&gh).unwrap();
    assert!(text.contains("any=true") && text.contains("count=2"), "{text}");
    let m: serde_json::Value = serde_json::from_str(text.lines().find_map(|l| l.strip_prefix("matrix=")).unwrap()).unwrap();
    let inc = m["include"].as_array().unwrap();
    assert!(!inc.is_empty() && inc[0]["adapter"] == "pytest" && inc[0]["command"].as_str().unwrap().contains("test_a.py"), "{m}");
}

#[test]
fn project_filter_and_shards_partition_the_selection() {
    let d = repo();
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    let all: Vec<String> = out(&t(d.path(), &["select", "--paths"])).lines().map(String::from).collect();
    assert_eq!(all.len(), 2);
    let mut got: Vec<String> = Vec::new();
    for i in 1..=2 {
        got.extend(out(&t(d.path(), &["select", "--paths", "--shard", &format!("{i}/2")])).lines().map(String::from));
    }
    got.sort();
    assert_eq!(got, all, "shards cover the selection exactly once");
    assert!(!t(d.path(), &["select", "--shard", "3/2"]).status.success());
    assert!(out(&t(d.path(), &["select", "--paths", "--project", "pytest"])).lines().count() == 2);
    assert!(!t(d.path(), &["select", "--project", "nothing-like-this"]).status.success());
}

#[test]
fn explain_lists_every_reason_tier_and_accepts_changed_sources() {
    let d = repo();
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    write(d.path(), "tests/test_a.py", "from pkg.util import f\n\ndef test_a():\n    assert f() == 2\n");
    assert!(t(d.path(), &["select"]).status.success());
    let a = out(&t(d.path(), &["explain", "tests/test_a.py"]));
    assert!(a.contains("SELECTED") && a.contains("static evidence") && a.contains("test changed") && a.contains("pkg/util.py"), "{a}");
    let b = out(&t(d.path(), &["explain", "pkg/util.py"]));
    assert!(b.contains("pulled in") && b.contains("tests/test_b.py"), "{b}");
    assert!(out(&t(d.path(), &["explain", "tests/test_c.py"])).contains("NOT selected"));
}
