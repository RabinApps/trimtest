//! The recorded tier of shell tests, with a real `strace`. Every test skips itself where that is missing (always on
//! macOS and Windows).
#![cfg(target_os = "linux")]
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn strace_works() -> bool {
    let works = Command::new("strace").args(["-f", "-o", "/dev/null", "--seccomp-bpf", "-e", "trace=execve", "true"]).output().is_ok_and(|o| o.status.success());
    if !works {
        common::skip_or_fail("strace", "no working strace");
    }
    works
}

fn trimtest(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(dir).args(args).output().unwrap()
}

fn write(dir: &Path, rel: &str, content: &str) {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, content).unwrap();
    if content.starts_with("#!") {
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn record(d: &Path) -> String {
    let out = trimtest(d, &["record", "--coverage", "--jobs", "2"]);
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{said}");
    said
}

fn selected(d: &Path, more: &[&str]) -> BTreeSet<String> {
    let out = trimtest(d, &[&["select", "--paths"], more].concat());
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

/// A repository with the test `tests/test-a.sh` of this body, recorded.
fn recorded(body: &str, files: &[(&str, &str)]) -> (TempDir, String) {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    write(d.path(), "tests/test-a.sh", &format!("#!/bin/sh\nset -e\n{body}\n"));
    write(d.path(), "unused.txt", "unused\n");
    let said = record(d.path());
    (d, said)
}

const A: &str = "tests/test-a.sh";

/// Does changing (or making, or with `None` deleting) a file select the test?
fn reacts(d: &Path, rel: &str, content: Option<&str>) -> bool {
    let p = d.join(rel);
    let old = std::fs::read(&p).ok();
    match content {
        Some(c) => write(d, rel, c),
        None => std::fs::remove_file(&p).unwrap(),
    }
    let out = selected(d, &[]).contains(A);
    match old {
        Some(o) => std::fs::write(&p, o).unwrap(),
        None => std::fs::remove_file(&p).unwrap(),
    }
    out
}

#[test]
fn a_test_that_runs_every_program_is_narrowed_to_what_it_opened() {
    if !strace_works() {
        return;
    }
    // A name that is computed by a program: the static graph has to take every change.
    let (d, said) = recorded("f=$(printf '%s' txt.atad | rev)\n[ \"$(cat \"lib/$f\")\" = hello ]", &[("lib/data.txt", "hello\n"), ("lib/more.txt", "more\n")]);
    assert!(said.contains("1 measured"), "{said}");
    let d = d.path();
    write(d, "lib/more.txt", "changed\n");
    assert!(selected(d, &["--tier", "static"]).contains(A), "the static graph cannot follow this");
    assert!(selected(d, &[]).is_empty());
    assert!(reacts(d, "lib/data.txt", Some("other\n")));
    assert!(reacts(d, A, Some("#!/bin/sh\nexit 1\n")));
    assert!(!reacts(d, "unused.txt", Some("x\n")));
    // The test did not look at the whole folder.
    assert!(!reacts(d, "lib/new.txt", Some("x\n")));
}

#[test]
fn files_that_come_or_go_are_noticed_where_the_test_looked() {
    if !strace_works() {
        return;
    }
    let (d, _) =
        recorded("for f in plugins/*.sh; do . \"./$f\"; done\n[ ! -f local.conf ] || . ./local.conf\n[ -d docs ]", &[("plugins/a.sh", "A=1\n"), ("docs/x.cfg", "x\n"), ("other/y.cfg", "y\n")]);
    let d = d.path();
    assert!(reacts(d, "plugins/b.sh", Some("exit 1\n")), "listed the folder");
    assert!(reacts(d, "plugins/a.sh", None));
    assert!(reacts(d, "local.conf", Some("exit 1\n")), "looked for it");
    assert!(reacts(d, "docs/x.cfg", None), "the folder is gone with it");
    assert!(!reacts(d, "docs/x.cfg", Some("z\n")));
    assert!(!reacts(d, "docs/z.cfg", Some("z\n")));
    assert!(!reacts(d, "other/y.cfg", None), "nothing else makes a deleted file run everything");
}

#[test]
fn a_renamed_file_is_gone_for_a_test_that_opened_it() {
    if !strace_works() {
        return;
    }
    let (d, _) = recorded("f=$(printf '%s' txt.atad | rev); grep -q 'quite a long line' \"lib/$f\"", &[("lib/data.txt", "quite a long line of text\nand another one\n")]);
    std::fs::rename(d.path().join("lib/data.txt"), d.path().join("lib/moved.txt")).unwrap();
    assert!(selected(d.path(), &[]).contains(A));
}

#[test]
fn links_count_with_the_files_they_lead_to() {
    if !strace_works() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [("real/data.txt", "one\n"), ("real/other.txt", "two\n")] {
        write(d.path(), p, c);
    }
    std::os::unix::fs::symlink("real", d.path().join("alias")).unwrap();
    write(d.path(), A, "#!/bin/sh\ncat alias/data.txt\n");
    record(d.path());
    assert!(reacts(d.path(), "real/data.txt", Some("x\n")));
    assert!(!reacts(d.path(), "real/other.txt", Some("x\n")));
}

#[test]
fn what_a_test_makes_itself_is_not_part_of_it() {
    if !strace_works() {
        return;
    }
    let body = "t=$(mktemp -d)\ncp lib/a.sh \"$t/copy.sh\"\n. \"$t/copy.sh\"\nmkdir -p out\necho x > out/log\ncat out/log\nrm -r out \"$t\"";
    let (d, said) = recorded(body, &[("lib/a.sh", "A=1\n"), ("lib/b.sh", "B=1\n")]);
    assert!(!said.contains("every change"), "{said}");
    assert!(reacts(d.path(), "lib/a.sh", Some("A=2\n")));
    assert!(!reacts(d.path(), "lib/b.sh", Some("B=2\n")));
}

#[test]
fn a_test_that_uses_build_output_or_git_runs_for_every_change() {
    if !strace_works() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(args).current_dir(d.path()).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    for (p, c) in [
        (".gitignore", "/build/\n"),
        ("src/x.c", "int x;\n"),
        ("build/tool", "#!/bin/sh\necho built\n"),
        (A, "#!/bin/sh\nbuild/tool\n"),
        ("tests/test-git.sh", "#!/bin/sh\ngit ls-files | grep -q x.c\n"),
    ] {
        write(d.path(), p, c);
    }
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "x"]);
    record(d.path());
    write(d.path(), "src/x.c", "int y;\n");
    assert_eq!(selected(d.path(), &[]), BTreeSet::from([A.to_string(), "tests/test-git.sh".to_string()]));
}

#[test]
fn a_test_that_leaves_a_process_running_keeps_the_static_graph() {
    if !strace_works() {
        return;
    }
    let (d, said) = recorded("sleep 8 >/dev/null 2>&1 &\ncat lib/a.txt", &[("lib/a.txt", "a\n")]);
    assert!(said.contains("left a process running"), "{said}");
    assert!(reacts(d.path(), "lib/a.txt", Some("b\n")));
}

#[test]
fn recording_again_measures_only_tests_that_could_see_a_change() {
    if !strace_works() {
        return;
    }
    let (d, _) = recorded("for f in plugins/*.sh; do . \"./$f\"; done", &[("plugins/a.sh", "A=1\n"), ("tests/test-b.sh", "#!/bin/sh\ncat lib/b.txt\n"), ("lib/b.txt", "b\n")]);
    let d = d.path();
    write(d, "unused.txt", "changed\n");
    let said = record(d);
    assert!(said.contains("2 kept"), "{said}");
    write(d, "plugins/b.sh", "B=1\n");
    let said = record(d);
    assert!(said.contains("2 measured (1 kept"), "{said}");
    assert!(reacts(d, "plugins/b.sh", Some("B=2\n")));
}
