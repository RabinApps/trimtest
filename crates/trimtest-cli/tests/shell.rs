//! Shell tests: bats, shunit2, plain scripts and those a Makefile runs. Only the last test needs bats; it skips itself
//! when bats is missing.
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const FILES: &[(&str, &str)] = &[
    ("lib/add.sh", "add() { echo $(($1 + $2)); }\n"),
    ("lib/greet.sh", "greet() { sed \"s/NAME/$1/\" \"$ROOT/templates/greeting.txt\"; }\n"),
    ("templates/greeting.txt", "Hello NAME\n"),
    ("templates/other.txt", "unused\n"),
    ("bin/sum", "#!/bin/sh\n. \"$(dirname \"$0\")/../lib/add.sh\"\nadd \"$@\"\n"),
    ("tests/common.sh", "ROOT=$(cd \"$(dirname \"$0\")/..\" && pwd)\nsame() { [ \"$1\" = \"$2\" ] || { echo \"got $1, not $2\" >&2; exit 1; }; }\n"),
    ("tests/test-sum.sh", "#!/bin/sh\n. \"$(dirname \"$0\")/common.sh\"\nsame \"$(\"$ROOT/bin/sum\" 1 2)\" 3\n"),
    ("tests/test-greet.sh", "#!/bin/sh\n. \"$(dirname \"$0\")/common.sh\"\n. \"$ROOT/lib/greet.sh\"\nsame \"$(greet Ada)\" 'Hello Ada'\n"),
    ("tests/smoke.sh", "#!/bin/sh\ncd \"$(mktemp -d)\" && echo ok > x && grep -q ok x\n"),
    ("tests/greet.bats", "setup() {\n  ROOT=\"$BATS_TEST_DIRNAME/..\"\n  load ../lib/greet.sh\n}\n@test \"greets\" {\n  run greet Bo\n  [ \"$output\" = \"Hello Bo\" ]\n}\n"),
    ("Makefile", "test:\n\tsh tests/smoke.sh\n"),
];
const SUM: &str = "tests/test-sum.sh";
const GREET: &str = "tests/test-greet.sh";
const SMOKE: &str = "tests/smoke.sh";
const BATS: &str = "tests/greet.bats";

fn trimtest(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(dir).args(args).output().unwrap()
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, content).unwrap();
    #[cfg(unix)]
    if content.starts_with("#!") {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn repo(more: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in FILES.iter().chain(more) {
        write(d.path(), p, c);
    }
    let out = trimtest(d.path(), &["record"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    d
}

fn selected(d: &TempDir) -> BTreeSet<String> {
    let out = trimtest(d.path(), &["select", "--paths"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_change_selects_the_tests_that_use_it() {
    for (file, text, expect) in [
        ("lib/add.sh", "add() { echo 0; }\n", &[SUM][..]),
        ("bin/sum", "#!/bin/sh\necho 0\n", &[SUM]),
        ("lib/greet.sh", "greet() { echo no; }\n", &[GREET, BATS]),
        ("templates/greeting.txt", "Bye NAME\n", &[GREET, BATS]),
        ("templates/other.txt", "still unused\n", &[]),
        ("tests/common.sh", "exit 1\n", &[SUM, GREET]),
        ("tests/smoke.sh", "#!/bin/sh\nexit 1\n", &[SMOKE]),
        ("tests/test-new.sh", "#!/bin/sh\ntrue\n", &["tests/test-new.sh"]),
    ] {
        let d = repo(&[]);
        assert_eq!(selected(&d), set(&[]), "an unchanged tree selects nothing");
        write(d.path(), file, text);
        assert_eq!(selected(&d), set(expect), "{file}");
    }
}

#[test]
fn a_deleted_script_selects_the_tests_that_used_it() {
    let d = repo(&[]);
    std::fs::remove_file(d.path().join("lib/add.sh")).unwrap();
    assert_eq!(selected(&d), set(&[SUM]));
}

#[test]
fn a_test_that_runs_a_program_runs_for_every_change() {
    let test = ("tests/test-app.sh", "#!/bin/sh\npython3 \"$(dirname \"$0\")/../app.py\"\n");
    let d = repo(&[test, ("app.py", "import settings\n"), ("settings.py", "X = 1\n")]);
    write(d.path(), "settings.py", "X = 2\n");
    assert_eq!(selected(&d), set(&[test.0]));
    let out = trimtest(d.path(), &["explain", test.0]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("tests/test-app.sh, which runs app.py"), "{}", String::from_utf8_lossy(&out.stdout));
}

/// The shell project covers the whole repository, which must not hide that a file belongs to no other project.
#[test]
fn a_build_file_outside_every_project_still_runs_them_all() {
    let py = [("py/pyproject.toml", "[tool.pytest.ini_options]\n"), ("py/tests/test_a.py", "def test_a():\n    pass\n"), ("docker/Dockerfile", "FROM a\n")];
    let d = repo(&py);
    write(d.path(), "docker/Dockerfile", "FROM b\n");
    assert!(selected(&d).contains("py/tests/test_a.py"), "{:?}", selected(&d));
}

#[cfg(unix)]
#[test]
fn run_fails_when_a_script_breaks_a_test() {
    let d = repo(&[]);
    std::fs::remove_file(d.path().join(BATS)).unwrap();
    write(d.path(), "lib/add.sh", "add() { echo $(($1 + $2 + 0)); }\n");
    let out = trimtest(d.path(), &["run"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "lib/add.sh", "add() { echo 4; }\n");
    let out = trimtest(d.path(), &["run"]);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("got 4, not 3"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(unix)]
#[test]
fn bats_runs_the_selected_file() {
    if Command::new("bats").arg("--version").output().is_err() {
        return common::skip_or_fail("bats", "bats is not installed");
    }
    let d = repo(&[]);
    write(d.path(), "templates/greeting.txt", "Hello  NAME\n");
    assert!(!trimtest(d.path(), &["run"]).status.success());
    write(d.path(), "templates/greeting.txt", "Hello NAME\n# more\n");
    let out = trimtest(d.path(), &["run"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("greets"), "{}", String::from_utf8_lossy(&out.stdout));
}
