//! #139: a program a test starts can write `default.profraw` into the repository while `record --coverage` runs.
//! The recorder removes the ones it caused, and no others. Python stands in for the child here; the real SwiftPM
//! case is in `swift_real.rs`.
mod common;

use std::path::Path;
use std::process::{Command, Output};

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn has_coverage() -> bool {
    let argv = ["python3".to_string(), "-c".to_string(), "import coverage".to_string()];
    let have = trimtest_core::proc::command(&argv, Path::new(".")).output().map(|o| o.status.success()).unwrap_or(false);
    if !have {
        common::skip_or_fail("python", "python3 with coverage not available");
    }
    have
}

fn tm(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr)
}

fn git(d: &Path, args: &[&str]) {
    let o = Command::new("git").arg("-C").arg(d).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

/// A committed project whose test leaves profiles behind, as an instrumented child with a cleared environment does.
fn project(body: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "trimtest.toml", "on_unobserved = \"full\"\n");
    write(d.path(), ".gitignore", "__pycache__/\n");
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "lib.py", "def answer():\n    return 42\n");
    write(d.path(), "tests/__init__.py", "");
    let test = format!(
        "import unittest\nimport lib\n\nclass T(unittest.TestCase):\n    def test_it(self):\n        open('default.profraw', 'wb').write(b'x')\n        open('tests/default_1.profraw', 'wb').write(b'x')\n        {body}\n"
    );
    write(d.path(), "tests/test_lib.py", &test);
    git(d.path(), &["init", "-q"]);
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "base"]);
    d
}

#[test]
fn profiles_written_while_recording_are_removed() {
    if !has_coverage() {
        return;
    }
    let d = project("self.assertEqual(lib.answer(), 42)");
    let out = tm(d.path(), &["record", "--coverage"]);
    assert!(out.status.success() && text(&out).contains("1 measured"), "{}", text(&out));
    assert!(!d.path().join("default.profraw").exists(), "left in the repository root");
    assert!(!d.path().join("tests/default_1.profraw").exists(), "left beside the test");
    let sel = tm(d.path(), &["select", "--base", "HEAD"]);
    assert!(!text(&sel).contains("profraw") && !text(&sel).contains("FULL RUN"), "{}", text(&sel));
}

#[test]
fn profiles_are_removed_when_a_measurement_fails() {
    if !has_coverage() {
        return;
    }
    let d = project("self.fail('boom')");
    let out = tm(d.path(), &["record", "--coverage"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(!d.path().join("default.profraw").exists(), "left after a failed recording");
}

#[test]
fn profiles_that_were_already_there_are_kept() {
    if !has_coverage() {
        return;
    }
    let d = project("self.assertEqual(lib.answer(), 42)");
    // One tracked but deleted from the working tree, so only git knows it is the user's; one merely present.
    write(d.path(), "default.profraw", "tracked");
    git(d.path(), &["add", "-f", "default.profraw"]);
    git(d.path(), &["commit", "-qm", "profile"]);
    std::fs::remove_file(d.path().join("default.profraw")).unwrap();
    write(d.path(), "fixtures/mine.profraw", "mine");
    let out = tm(d.path(), &["record", "--coverage"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(d.path().join("default.profraw").exists(), "a tracked file is never removed");
    assert_eq!(std::fs::read_to_string(d.path().join("fixtures/mine.profraw")).unwrap(), "mine");
}
