//! `--base` sees a renamed file as a deletion of the old path plus an addition of the new path, so neither
//! the old path's importers nor the new path's importers are skipped.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn git(d: &Path, args: &[&str]) {
    let out = Command::new("git").arg("-C").arg(d).args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"]).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// `main` has `pkg/util.py` with two importers; the branch renames it to `pkg/util2.py` and repoints `pkg/core.py`
/// only. `tests/test_old.py` still imports the old path, so it is broken by the rename and must run.
fn renamed_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "pyproject.toml", "[project]\nname='x'\n");
    write(p, "pkg/__init__.py", "");
    write(p, "pkg/util.py", "def f():\n    return 1\n");
    write(p, "pkg/core.py", "from pkg import util\n\ndef g():\n    return util.f()\n");
    write(p, "tests/test_old.py", "from pkg.util import f\n\ndef test_old():\n    assert f() == 1\n");
    write(p, "tests/test_core.py", "from pkg.core import g\n\ndef test_core():\n    assert g() == 1\n");
    git(p, &["init", "-q"]);
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "base"]);
    git(p, &["checkout", "-qb", "feature"]);
    git(p, &["mv", "pkg/util.py", "pkg/util2.py"]);
    write(p, "pkg/core.py", "from pkg import util2 as util\n\ndef g():\n    return util.f()\n");
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "rename"]);
    d
}

fn selected(d: &tempfile::TempDir) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--base", "main", "--json"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    let sel: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    sel["adapters"].as_array().unwrap().iter().flat_map(|a| a["selected"].as_array().unwrap().iter()).map(|t| t["test"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_git_base_rename_does_not_skip_the_old_or_the_new_importers() {
    let d = renamed_repo();
    let picked = selected(&d);
    assert!(picked.contains("tests/test_old.py"), "the old path's importer must run: {picked:?}");
    assert!(picked.contains("tests/test_core.py"), "the new path's importer must run: {picked:?}");
}
