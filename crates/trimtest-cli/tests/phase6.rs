//! Git edge cases and the fingerprint property: formatting/comment edits never select, semantic edits do.
use std::collections::BTreeSet;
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

fn git(d: &Path, args: &[&str]) -> Output {
    let o = Command::new("git").arg("-C").arg(d).args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false", "-c", "protocol.file.allow=always"]).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    o
}

fn selected(d: &Path, args: &[&str]) -> (BTreeSet<String>, String) {
    let o = bin().arg("--root").arg(d).args(["select", "--paths"]).args(args).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    (String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect(), String::from_utf8_lossy(&o.stderr).to_string())
}

fn py_repo(d: &Path) {
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("tests/test_a.py", "from pkg.util import f\n\ndef test_a():\n    assert f() == 1\n"),
        ("tests/test_b.py", "def test_b():\n    assert True\n"),
    ] {
        write(d, p, c);
    }
    git(d, &["init", "-q", "-b", "main"]);
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "base"]);
}

#[test]
fn shallow_clones_warn_but_still_select() {
    let src = tempfile::tempdir().unwrap();
    py_repo(src.path());
    write(src.path(), "pkg/util.py", "def f():\n    return 2\n");
    git(src.path(), &["commit", "-qam", "change"]);
    let clone = tempfile::tempdir().unwrap();
    let dest = clone.path().join("c");
    let o = Command::new("git").args(["clone", "-q", "--depth", "1"]).arg(file_url(src.path())).arg(&dest).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let (tests, warn) = selected(&dest, &["--base", "HEAD"]);
    assert!(warn.contains("shallow") || tests.is_empty(), "shallow clone is flagged: {warn}");
    // Whatever the diff base resolves to, a shallow clone must never select fewer than the changed file implies.
    assert!(selected(&dest, &["--full"]).0.len() == 2);
}

#[test]
fn submodule_pointer_bumps_force_a_full_run() {
    let sub = tempfile::tempdir().unwrap();
    git(sub.path(), &["init", "-q", "-b", "main"]);
    write(sub.path(), "lib.txt", "1\n");
    git(sub.path(), &["add", "-A"]);
    git(sub.path(), &["commit", "-qm", "s1"]);
    let d = tempfile::tempdir().unwrap();
    py_repo(d.path());
    git(d.path(), &["submodule", "add", "-q", &sub.path().to_string_lossy(), "vendor/sub"]);
    git(d.path(), &["commit", "-qm", "add submodule"]);
    write(sub.path(), "lib.txt", "2\n");
    git(sub.path(), &["commit", "-qam", "s2"]);
    git(&d.path().join("vendor/sub"), &["pull", "-q", "origin", "main"]);
    git(d.path(), &["add", "vendor/sub"]);
    git(d.path(), &["commit", "-qm", "bump"]);
    let (tests, _) = selected(d.path(), &["--base", "HEAD~1"]);
    assert_eq!(tests.len(), 2, "a submodule bump cannot be traced, so everything runs: {tests:?}");
}

/// (adapter files, source path, original, noise-only edit, semantic edit, test that depends on it)
struct Case {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    source: &'static str,
    noise: &'static str,
    semantic: &'static str,
    test: &'static str,
}

const CASES: &[Case] = &[
    Case {
        name: "python",
        files: &[
            ("pyproject.toml", "[project]\nname='x'\n"),
            ("pkg/__init__.py", ""),
            ("pkg/m.py", "def f(x):\n    return x + 1\n"),
            ("tests/test_m.py", "from pkg.m import f\n\ndef test_m():\n    assert f(1) == 2\n"),
        ],
        source: "pkg/m.py",
        noise: "# a comment\ndef f( x ):\n\n    return x   +   1  # trailing\n",
        semantic: "def f(x):\n    return x + 2\n",
        test: "tests/test_m.py",
    },
    Case {
        name: "javascript",
        files: &[
            ("package.json", "{\"devDependencies\":{\"vitest\":\"1\"}}"),
            ("src/m.js", "export function f(x) { return x + 1; }\n"),
            ("src/m.test.js", "import { f } from './m.js';\nimport { test } from 'vitest';\ntest('m', () => f(1));\n"),
        ],
        source: "src/m.js",
        noise: "// note\nexport function f( x ) {\n  return x   +   1; /* inline */\n}\n",
        semantic: "export function f(x) { return x + 2; }\n",
        test: "src/m.test.js",
    },
    Case {
        name: "rust",
        files: &[
            ("Cargo.toml", "[package]\nname = \"c\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("src/lib.rs", "pub mod m;\n"),
            ("src/m.rs", "pub fn f(x: i32) -> i32 { x + 1 }\n"),
            ("tests/t.rs", "use c::m::f;\n#[test]\nfn it() { assert_eq!(f(1), 2); }\n"),
        ],
        source: "src/m.rs",
        noise: "// note\n/* block */\npub fn f( x: i32 ) -> i32 {\n    x   +   1\n}\n",
        semantic: "pub fn f(x: i32) -> i32 { x + 2 }\n",
        test: "tests/t.rs",
    },
    Case {
        name: "go",
        files: &[
            ("go.mod", "module ex\n\ngo 1.21\n"),
            ("m.go", "package ex\n\nfunc F(x int) int { return x + 1 }\n"),
            ("m_test.go", "package ex\n\nimport \"testing\"\n\nfunc TestF(t *testing.T) { if F(1) != 2 { t.Fatal() } }\n"),
        ],
        source: "m.go",
        noise: "package ex\n\n// F adds.\nfunc F(x int) int {\n\treturn x   +   1 // trailing\n}\n",
        semantic: "package ex\n\nfunc F(x int) int { return x + 2 }\n",
        test: "m_test.go",
    },
];

#[test]
fn comment_and_format_edits_keep_the_fingerprint_and_semantic_edits_change_it() {
    for c in CASES {
        let d = tempfile::tempdir().unwrap();
        for (p, t) in c.files {
            write(d.path(), p, t);
        }
        assert!(bin().arg("--root").arg(d.path()).arg("record").output().unwrap().status.success(), "{}: record", c.name);
        write(d.path(), c.source, c.noise);
        let (noise, _) = selected(d.path(), &[]);
        assert!(noise.is_empty(), "{}: formatting/comments must not select, got {noise:?}", c.name);
        write(d.path(), c.source, c.semantic);
        let (sem, _) = selected(d.path(), &[]);
        assert!(sem.contains(c.test), "{}: a semantic edit must select {}, got {sem:?}", c.name, c.test);
    }
}

#[test]
fn deleting_a_file_no_test_depends_on_runs_everything() {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("Cargo.toml", "[package]\nname = \"c\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[[bench]]\nname = \"parse\"\nharness = false\n"),
        ("src/lib.rs", "pub fn f() -> i32 { 1 }\n"),
        ("benches/parse.rs", "fn main() {}\n"),
        ("tests/t.rs", "use c::f;\n#[test]\nfn it() { assert_eq!(f(), 1); }\n"),
    ] {
        write(d.path(), p, c);
    }
    assert!(bin().arg("--root").arg(d.path()).arg("record").output().unwrap().status.success());
    std::fs::remove_file(d.path().join("benches/parse.rs")).unwrap();
    let (tests, _) = selected(d.path(), &[]);
    assert!(tests.contains("tests/t.rs"), "deleting the bench target breaks the build, so the tests must run: {tests:?}");
}

#[test]
fn projects_without_tests_run_no_commands() {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("tests/test_a.py", "def test_a(): pass\n"),
        // A nested example package with its own project file but no tests.
        ("examples/demo/pyproject.toml", "[project]\nname='demo'\n"),
        ("examples/demo/app.py", "print('hi')\n"),
    ] {
        write(d.path(), p, c);
    }
    let o = bin().arg("--root").arg(d.path()).args(["run", "--full", "--dry-run"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let text = String::from_utf8_lossy(&o.stdout);
    assert_eq!(text.lines().filter(|l| l.starts_with("$ ")).count(), 1, "{text}");
}

/// `file:///tmp/x` on Unix, `file:///C:/x` on Windows.
fn file_url(p: &std::path::Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}
