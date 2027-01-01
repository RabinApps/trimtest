//! Regression tests for silent-miss bugs in the core (large files, build dirs, git paths, ...).
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    write_bytes(dir, rel, content.as_bytes());
}

fn write_bytes(dir: &Path, rel: &str, content: &[u8]) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn record(d: &Path) {
    let out = bin().arg("--root").arg(d).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    record(d.path());
    d
}

fn select_args(d: &Path, args: &[&str]) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d).args(["select", "--paths"]).args(args).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn selected(d: &TempDir) -> BTreeSet<String> {
    select_args(d.path(), &[])
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn git(d: &Path, args: &[&str]) {
    let o = Command::new("git").args(["-c", "user.email=a@b.c", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).current_dir(d).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn head(d: &Path) -> String {
    let o = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(d).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

const PY: &[(&str, &str)] = &[
    ("pyproject.toml", "[project]\nname='x'\n"),
    ("pkg/__init__.py", ""),
    ("pkg/util.py", "def f():\n    return 1\n"),
    ("tests/test_a.py", "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n"),
    ("tests/test_b.py", "def test_b():\n    pass\n"),
];

#[test]
fn huge_lockfile_edit_still_triggers_a_full_run() {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in PY {
        write(d.path(), p, c);
    }
    // Larger than the parse limit: it used to hash as an empty file, hiding every edit.
    let mut big = vec![b'a'; 33 * 1024 * 1024];
    write_bytes(d.path(), "requirements.txt", &big);
    record(d.path());
    assert_eq!(select_args(d.path(), &[]), set(&[]));
    let n = big.len();
    big[n - 2] = b'b';
    write_bytes(d.path(), "requirements.txt", &big);
    assert_eq!(select_args(d.path(), &[]), set(&["tests/test_a.py", "tests/test_b.py"]));
}

#[test]
fn source_packages_named_build_or_dist_are_tracked() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/build/__init__.py", ""),
        ("pkg/build/helper.py", "def h():\n    return 1\n"),
        ("pkg/dist/__init__.py", ""),
        ("pkg/dist/pack.py", "def p():\n    return 1\n"),
        ("tests/test_h.py", "from pkg.build.helper import h\n\ndef test_h():\n    assert h() == 1\n"),
        ("tests/test_p.py", "from pkg.dist.pack import p\n\ndef test_p():\n    assert p() == 1\n"),
    ]);
    write(d.path(), "pkg/build/helper.py", "def h():\n    return 2\n");
    assert_eq!(selected(&d), set(&["tests/test_h.py"]));
    write(d.path(), "pkg/build/helper.py", "def h():\n    return 1\n");
    write(d.path(), "pkg/dist/pack.py", "def p():\n    return 2\n");
    assert_eq!(selected(&d), set(&["tests/test_p.py"]));
}

#[test]
fn build_output_next_to_its_marker_is_still_skipped() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("tests/test_a.py", "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n"),
    ]);
    // setuptools output beside pyproject.toml must not count as source.
    write(d.path(), "build/lib/pkg/util.py", "def f():\n    return 99\n");
    assert_eq!(selected(&d), set(&[]));
}

#[test]
fn root_lockfile_triggers_a_subproject_adapter() {
    let d = repo(&[
        ("pnpm-lock.yaml", "lockfileVersion: 9\n"),
        ("web/package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("web/src/a.ts", "export const a = 1;\n"),
        ("web/src/a.test.ts", "import { a } from './a';\nimport { test } from 'vitest';\ntest('a', () => a);\n"),
    ]);
    write(d.path(), "pnpm-lock.yaml", "lockfileVersion: 9\npackages: {}\n");
    assert_eq!(selected(&d), set(&["web/src/a.test.ts"]), "a lockfile above the project root must force a full run");
}

#[test]
fn deleting_a_fixture_selects_the_tests_that_mention_it() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("tests/data/sample.json", "{}\n"),
        ("tests/test_a.py", "def test_a():\n    open('tests/data/sample.json')\n"),
        ("tests/test_b.py", "def test_b():\n    pass\n"),
    ]);
    std::fs::remove_file(d.path().join("tests/data/sample.json")).unwrap();
    assert_eq!(selected(&d), set(&["tests/test_a.py"]));
}

#[test]
fn media_in_test_data_dirs_is_not_inert() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("tests/data/sample.png", "png-1"),
        ("tests/test_a.py", "def test_a():\n    open('tests/data/sample.png', 'rb')\n"),
        ("tests/test_b.py", "def test_b():\n    pass\n"),
        ("docs/logo.png", "logo-1"),
    ]);
    write(d.path(), "docs/logo.png", "logo-2");
    assert_eq!(selected(&d), set(&[]), "a docs image cannot affect tests");
    write(d.path(), "tests/data/sample.png", "png-2");
    assert_eq!(selected(&d), set(&["tests/test_a.py"]), "a fixture image can");
}

#[test]
fn jest_snapshot_changes_select_their_test() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"jest":"29"}}"#),
        ("src/a.test.js", "test('a', () => expect(1).toMatchSnapshot());\n"),
        ("src/b.test.js", "test('b', () => {});\n"),
        ("src/__snapshots__/a.test.js.snap", "exports[`a 1`] = `1`;\n"),
    ]);
    write(d.path(), "src/__snapshots__/a.test.js.snap", "exports[`a 1`] = `2`;\n");
    assert_eq!(selected(&d), set(&["src/a.test.js"]));
}

#[test]
fn non_utf8_source_files_are_tracked() {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in PY {
        write(d.path(), p, c);
    }
    write_bytes(d.path(), "pkg/latin.py", b"# -*- coding: latin-1 -*-\nX = '\xe9'\n");
    write(d.path(), "tests/test_l.py", "from pkg.latin import X\n\ndef test_l():\n    assert X\n");
    record(d.path());
    write_bytes(d.path(), "pkg/latin.py", b"# -*- coding: latin-1 -*-\nX = '\xe8'\n");
    assert_eq!(select_args(d.path(), &[]), set(&["tests/test_l.py"]));
}

#[test]
fn git_paths_with_spaces_and_unicode_survive() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "pyproject.toml", "[project]\nname='x'\n");
    write(p, "tests/data/café notes.txt", "one\n");
    write(p, "tests/test_a.py", "def test_a():\n    open('tests/data/café notes.txt')\n");
    write(p, "tests/test_b.py", "def test_b():\n    pass\n");
    git(p, &["init", "-q"]);
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "init"]);
    write(p, "tests/data/café notes.txt", "two\n");
    assert_eq!(select_args(p, &["--base", "HEAD"]), set(&["tests/test_a.py"]));
}

#[test]
fn tracked_but_ignored_paths_are_traced_in_git_mode() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for (f, c) in PY {
        write(p, f, c);
    }
    write(p, ".gitignore", "gen/\n");
    write(p, "gen/data.py", "X = 1\n");
    write(p, "gen/test_gen.py", "from gen.data import X\n\ndef test_x():\n    assert X\n");
    git(p, &["init", "-q"]);
    git(p, &["add", "-A"]);
    git(p, &["add", "-f", "gen"]);
    git(p, &["commit", "-qm", "init"]);
    write(p, "gen/data.py", "X = 2\n");
    assert_eq!(select_args(p, &["--base", "HEAD"]), set(&["gen/test_gen.py"]), "a tracked file is traced like any other");
}

#[test]
fn recordings_from_another_commit_are_not_trusted_with_base() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "pyproject.toml", "[project]\nname='x'\n");
    write(p, "pkg/__init__.py", "");
    write(p, "pkg/a.py", "def a():\n    return 1\n");
    write(p, "pkg/b.py", "def b():\n    return 1\n");
    write(p, "tests/test_a.py", "from pkg.a import a\n\ndef test_a():\n    assert a() == 1\n");
    git(p, &["init", "-q"]);
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "c1"]);
    record(p);
    // Recording (made at c1): test_a executed only pkg/a.py.
    let mp = p.join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&mp).unwrap()).unwrap();
    let fp = m["cache"]["pytest"]["tests/test_a.py"]["fp"].as_str().unwrap().to_string();
    m["rec"] = serde_json::json!({ "pytest": { "tests/test_a.py": { "fp": fp, "files": ["pkg/a.py", "tests/test_a.py"], "exec": {} } } });
    std::fs::write(&mp, serde_json::to_string(&m).unwrap()).unwrap();
    assert_eq!(m["commit"].as_str().unwrap(), head(p));
    // c2: pkg/a.py starts using pkg/b.py. c3: pkg/b.py changes.
    write(p, "pkg/a.py", "from pkg.b import b\n\ndef a():\n    return b()\n");
    git(p, &["commit", "-qam", "c2"]);
    let c2 = head(p);
    write(p, "pkg/b.py", "def b():\n    return 2\n");
    git(p, &["commit", "-qam", "c3"]);
    // Base c2 is not the recording's commit, so the stale recording must be ignored.
    assert_eq!(select_args(p, &["--base", &c2]), set(&["tests/test_a.py"]));
}

/// A repo on `main` with a `feature` branch editing `pkg/a.py`, and `main` one commit further on.
fn diverged() -> TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "pyproject.toml", "[project]\nname='x'\n");
    write(p, "pkg/__init__.py", "");
    write(p, "pkg/a.py", "def a():\n    return 1\n");
    write(p, "pkg/b.py", "def b():\n    return 1\n");
    write(p, "tests/test_a.py", "from pkg.a import a\n\ndef test_a():\n    assert a()\n");
    write(p, "tests/test_b.py", "from pkg.b import b\n\ndef test_b():\n    assert b()\n");
    git(p, &["init", "-q"]);
    git(p, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "init"]);
    git(p, &["checkout", "-qb", "feature"]);
    write(p, "pkg/a.py", "def a():\n    return 2\n");
    git(p, &["commit", "-qam", "feature"]);
    git(p, &["checkout", "-q", "main"]);
    write(p, "README.md", "x\n");
    git(p, &["add", "-A"]);
    // Dated before the PR head, so that with two merge-bases git reports the PR head (as in a real run).
    let o = Command::new("git")
        .args(["-c", "user.email=a@b.c", "-c", "user.name=t", "-c", "commit.gpgsign=false", "commit", "-qm", "main moves on"])
        .env("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z")
        .current_dir(p)
        .output()
        .unwrap();
    assert!(o.status.success());
    d
}

#[test]
fn a_pr_merged_before_the_job_ran_still_selects_its_tests() {
    // The base takes the PR with a merge commit of its own, or by fast-forwarding to a branch that has it.
    for fast_forward in [false, true] {
        let d = diverged();
        let p = d.path();
        // The CI checkout: refs/pull/N/merge, parents (base, PR head).
        git(p, &["checkout", "-q", "--detach", "main"]);
        git(p, &["merge", "-q", "--no-ff", "-m", "ci merge", "feature"]);
        let ci = head(p);
        if fast_forward {
            git(p, &["branch", "-qf", "release", "main"]);
            git(p, &["checkout", "-q", "feature"]);
            git(p, &["merge", "-q", "--no-ff", "-m", "update feature", "release"]);
            git(p, &["branch", "-qf", "main", "feature"]);
        } else {
            git(p, &["checkout", "-q", "main"]);
            git(p, &["merge", "-q", "--no-ff", "-m", "merge the PR", "feature"]);
        }
        git(p, &["checkout", "-q", "--detach", &ci]);
        assert_eq!(select_args(p, &["--base", "main"]), set(&["tests/test_a.py"]), "fast_forward={fast_forward}");
    }
}

#[test]
fn checking_out_an_already_merged_pr_head_says_why_nothing_is_selected() {
    let d = diverged();
    let p = d.path();
    git(p, &["checkout", "-q", "main"]);
    git(p, &["merge", "-q", "--no-ff", "-m", "merge the PR", "feature"]);
    git(p, &["checkout", "-q", "feature"]);
    // trimtest's own untracked state (a restored map, an earlier run) must not hide the warning.
    write(p, ".trimtest/last-selection.json", "{}");
    let out = bin().arg("--root").arg(p).args(["select", "--paths", "--base", "main"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("already contains HEAD"), "{err}");
}

#[test]
fn merging_the_base_into_a_branch_still_selects_only_the_branch_changes() {
    let d = diverged();
    let p = d.path();
    git(p, &["checkout", "-q", "main"]);
    write(p, "pkg/b.py", "def b():\n    return 2\n");
    git(p, &["commit", "-qam", "main edits b"]);
    git(p, &["checkout", "-q", "feature"]);
    git(p, &["merge", "-q", "--no-ff", "-m", "update feature", "main"]);
    assert_eq!(select_args(p, &["--base", "main"]), set(&["tests/test_a.py"]));
}

#[test]
fn bad_config_is_reported_with_its_file_name() {
    let d = tempfile::tempdir().unwrap();
    for (f, c) in PY {
        write(d.path(), f, c);
    }
    write(d.path(), "trimtest.toml", "[full-run]\nextra = []\n");
    let out = bin().arg("--root").arg(d.path()).args(["select", "--paths"]).output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("trimtest.toml"), "{err}");
    write(d.path(), "trimtest.toml", "ignore = [\"a/[b\"]\n");
    let out = bin().arg("--root").arg(d.path()).args(["select", "--paths"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid glob"));
}

#[test]
fn caches_from_another_trimtest_version_are_dropped() {
    let d = repo(PY);
    let mp = d.path().join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&mp).unwrap()).unwrap();
    // An older version extracted no imports for the test; its cache must not be trusted.
    m["tool"] = serde_json::json!("0.0.1");
    m["cache"]["pytest"]["tests/test_a.py"]["ex"]["imports"] = serde_json::json!([]);
    std::fs::write(&mp, serde_json::to_string(&m).unwrap()).unwrap();
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    assert_eq!(selected(&d), set(&["tests/test_a.py"]));
}

#[test]
fn ignore_config_accepts_directory_patterns() {
    let d = repo(&[("pyproject.toml", "[project]\nname='x'\n"), ("trimtest.toml", "ignore = [\"vendor/\"]\n"), ("vendor/lib/x.py", "X = 1\n"), ("tests/test_a.py", "def test_a():\n    pass\n")]);
    write(d.path(), "vendor/lib/x.py", "X = 2\n");
    assert_eq!(selected(&d), set(&[]));
    let out = bin().arg("--root").arg(d.path()).args(["select", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["unobserved"], serde_json::json!(["vendor/lib/x.py"]), "an edit under `ignore` selects nothing but is reported");
}
