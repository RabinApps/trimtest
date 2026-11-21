//! Windows-oriented behaviour that must hold on every platform: line endings are not content, config
//! paths may use backslashes, and a repository path with spaces works.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

fn selected(d: &Path) -> BTreeSet<String> {
    String::from_utf8_lossy(&tm(d, &["select", "--paths"]).stdout).lines().map(String::from).collect()
}

fn repo(root: &Path) {
    write(root, "pyproject.toml", "[project]\nname='x'\n");
    write(root, "util.py", "def helper():\n    return 1\n");
    write(root, "tests/test_a.py", "import util\n\n\ndef test_a():\n    assert util.helper() == 1\n");
    write(root, "tests/test_b.py", "def test_b():\n    assert True\n");
}

fn crlf(s: &str) -> String {
    s.replace('\n', "\r\n")
}

#[test]
fn a_crlf_checkout_selects_exactly_what_an_lf_checkout_does() {
    let d = tempfile::tempdir().unwrap();
    repo(d.path());
    assert!(tm(d.path(), &["record"]).status.success());

    // The same content with Windows line endings (core.autocrlf=true) is not a change.
    for f in ["pyproject.toml", "util.py", "tests/test_a.py", "tests/test_b.py"] {
        let text = std::fs::read_to_string(d.path().join(f)).unwrap();
        write(d.path(), f, &crlf(&text));
    }
    assert_eq!(selected(d.path()), BTreeSet::new(), "line endings alone must select nothing");

    // A real edit, written with CRLF, is still seen and reaches only the test that imports it.
    write(d.path(), "util.py", &crlf("def helper():\n    return 2\n"));
    assert_eq!(selected(d.path()), ["tests/test_a.py".to_string()].into_iter().collect::<BTreeSet<_>>());
}

#[test]
fn a_map_recorded_from_a_crlf_checkout_matches_an_lf_checkout() {
    let d = tempfile::tempdir().unwrap();
    repo(d.path());
    for f in ["pyproject.toml", "util.py", "tests/test_a.py", "tests/test_b.py"] {
        let text = std::fs::read_to_string(d.path().join(f)).unwrap();
        write(d.path(), f, &crlf(&text));
    }
    assert!(tm(d.path(), &["record"]).status.success());
    // Another machine checks the same commit out with LF endings.
    repo(d.path());
    assert_eq!(selected(d.path()), BTreeSet::new(), "the same commit must not look changed across line-ending styles");
}

#[test]
fn project_dirs_in_the_config_may_use_backslashes() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "svc/api/pyproject.toml", "[project]\nname='api'\n");
    write(d.path(), "svc/api/tests/test_x.py", "def test_x():\n    assert True\n");
    write(d.path(), "trimtest.toml", "[[project]]\nkind = 'python'\ndir = 'svc\\\\api'\n");
    let o = tm(d.path(), &["detect"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(text.contains("svc/api"), "the project at svc\\api is found as svc/api: {text}");
}

#[test]
fn a_repository_path_with_spaces_works() {
    let outer = tempfile::tempdir().unwrap();
    let d = outer.path().join("my project (v2)");
    repo(&d);
    assert!(tm(&d, &["record"]).status.success());
    write(&d, "util.py", "def helper():\n    return 3\n");
    assert_eq!(selected(&d), ["tests/test_a.py".to_string()].into_iter().collect::<BTreeSet<_>>());
}
