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
    let d = committed(&[
        (".gitignore", "/build/\n"),
        ("src/x.c", "int x;\n"),
        ("build/tool", "#!/bin/sh\necho built\n"),
        (A, "#!/bin/sh\nbuild/tool\n"),
        ("tests/test-git.sh", "#!/bin/sh\ngit ls-files | grep -q x.c\n"),
    ]);
    let said = record(d.path());
    assert!(said.contains("test-a.sh uses build/tool") && said.contains("test-git.sh asks git"), "{said}");
    write(d.path(), "src/x.c", "int y;\n");
    assert_eq!(selected(d.path(), &[]), set(&[A, "tests/test-git.sh"]));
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

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn git(d: &Path, args: &[&str]) {
    let out = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com"]).args(args).current_dir(d).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

/// A git repository with these files, committed.
fn committed(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    git(d.path(), &["init", "-q"]);
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "x"]);
    d
}

#[test]
fn a_folder_that_was_moved_away_and_back_still_counts() {
    if !strace_works() {
        return;
    }
    let (d, said) = recorded("mv config config.off\n[ ! -d config ]\nmv config.off config\ncat config/x", &[("config/x", "ok\n")]);
    assert!(said.contains("moves a folder"), "{said}");
    assert!(reacts(d.path(), "config/x", Some("bad\n")));
}

#[test]
fn a_link_that_leads_elsewhere_selects_the_tests_that_met_it() {
    if !strace_works() {
        return;
    }
    for body in ["for f in current/*.sh; do . \"./$f\"; done", "[ ! -f current/local.sh ] || . ./current/local.sh", "[ \"$(readlink current)\" = v1 ]"] {
        let d = tempfile::tempdir().unwrap();
        for (p, c) in [("v1/a.sh", "A=1\n"), ("v2/a.sh", "A=1\n"), ("v2/local.sh", "exit 1\n")] {
            write(d.path(), p, c);
        }
        let link = d.path().join("current");
        std::os::unix::fs::symlink("v1", &link).unwrap();
        write(d.path(), A, &format!("#!/bin/sh\nset -e\n{body}\n"));
        record(d.path());
        assert!(!reacts(d.path(), "v2/a.sh", Some("A=2\n")), "{body}");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("v2", &link).unwrap();
        assert!(selected(d.path(), &[]).contains(A), "{body}");
        // Nor is such a recording kept: the test is measured again, and fails now.
        assert!(!trimtest(d.path(), &["record", "--coverage"]).status.success(), "{body}");
    }
}

#[test]
fn new_documentation_selects_a_test_that_asks_git_for_the_files() {
    if !strace_works() {
        return;
    }
    let lint = "#!/bin/sh\nfor f in $(git ls-files '*.md'); do grep -q fine \"$f\" || exit 1; done\n";
    let d = committed(&[("docs/a.md", "fine\n"), (A, lint), ("tests/test-head.sh", "#!/bin/sh\ngit rev-parse --git-dir\n")]);
    let said = record(d.path());
    assert!(said.contains("test-a.sh asks git"), "{said}");
    write(d.path(), "docs/new.md", "bad\n");
    git(d.path(), &["add", "-A"]);
    assert_eq!(selected(d.path(), &[]), set(&[A]));
    assert_eq!(selected(d.path(), &["--base", "HEAD"]), set(&[A]));
}

#[test]
fn new_settings_are_measured_again() {
    if !strace_works() {
        return;
    }
    let (d, _) = recorded("cat \"${MODE:-a}.txt\" gen/x", &[("a.txt", "a\n"), ("b.txt", "b\n"), ("gen/x", "x\n"), ("trimtest.toml", "ignore = [\"gen/**\"]\n")]);
    let d = d.path();
    assert!(!reacts(d, "b.txt", Some("other\n")));
    write(d, "trimtest.toml", "ignore = [\"gen/**\"]\n[runner]\nshell = \"env MODE=b\"\n");
    record(d);
    assert!(reacts(d, "b.txt", Some("other\n")));
    assert!(!reacts(d, "a.txt", Some("other\n")));
    write(d, "trimtest.toml", "[runner]\nshell = \"env MODE=b\"\n");
    record(d);
    assert!(reacts(d, "gen/x", Some("other\n")));
}

#[test]
fn a_path_that_the_test_makes_has_to_be_free() {
    if !strace_works() {
        return;
    }
    let (d, _) = recorded("mkdir work\necho one >> out.log\n[ \"$(wc -l < out.log)\" -eq 1 ]\nrm -r work out.log", &[]);
    assert!(reacts(d.path(), "out.log", Some("x\n")));
    write(d.path(), "work/keep", "x\n");
    assert!(selected(d.path(), &[]).contains(A));
}

#[test]
fn files_outside_the_root_and_copied_packages_count() {
    if !strace_works() {
        return;
    }
    let d = committed(&[
        ("shared/x", "x\n"),
        ("sub/tests/test-a.sh", "#!/bin/sh\ncat ../shared/x\n"),
        ("sub/tests/test-b.sh", "#!/bin/sh\ncat node_modules/p/index.js\n"),
        ("sub/node_modules/p/index.js", "1\n"),
        ("sub/package.json", "{\"dependencies\": {\"p\": \"file:./p\"}}\n"),
        (".gitignore", "node_modules/\n"),
    ]);
    let said = record(&d.path().join("sub"));
    assert!(said.contains("outside the folder") && said.contains("may be a copy"), "{said}");
}

#[test]
fn what_python_made_of_a_file_stands_for_the_file() {
    if !strace_works() || Command::new("python3").arg("--version").output().is_err() {
        return;
    }
    let files = [("lib/m.py", "X = 1\n"), ("run.py", "import sys\nsys.path.insert(0, 'lib')\nimport m\nassert m.X == 1\n"), (".gitignore", "__pycache__/\n")];
    let (d, _) = recorded("python3 run.py", &files);
    let d = d.path();
    assert!(trimtest(d, &["record", "--coverage", "--remeasure"]).status.success());
    assert!(!reacts(d, "unused.txt", Some("x\n")));
    assert!(reacts(d, "lib/m.py", Some("X = 2\n")));
}

#[test]
fn a_recording_from_a_changed_work_tree_does_not_hide_the_change() {
    if !strace_works() {
        return;
    }
    let d = committed(&[("which", "a\n"), ("a", "ok\n"), ("b", "ok\n"), (A, "#!/bin/sh\ngrep -q ok \"$(cat which)\"\n")]);
    write(d.path(), "which", "b\n");
    record(d.path());
    write(d.path(), "which", "a\n");
    write(d.path(), "a", "bad\n");
    assert!(selected(d.path(), &["--base", "HEAD"]).contains(A));
}

/// The same with a home folder of its own.
fn at_home(home: &Path, d: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).env("HOME", home).env_remove("XDG_CACHE_HOME").env("TMPDIR", home.join("tmp")).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{said}");
    said
}

/// A folder outside `/tmp`, where every file counts as one that an earlier run left.
fn home() -> TempDir {
    let d = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    std::fs::create_dir(d.path().join("tmp")).unwrap();
    d
}

#[test]
fn an_installed_copy_counts_as_the_file_it_was_made_from() {
    if !strace_works() {
        return;
    }
    let (home, d) = (home(), tempfile::tempdir().unwrap());
    let (home, d) = (home.path(), d.path());
    for (p, c) in [("bin/mytool", "#!/bin/sh\necho ok\n"), ("lib/f.sh", "F=1\n"), ("u.txt", "u\n"), (A, "#!/bin/sh\n. \"$HOME/lib/f.sh\"\n\"$HOME/bin/mytool\"\n")] {
        write(d, p, c);
    }
    write(home, "bin/mytool", "#!/bin/sh\necho ok\n");
    write(home, "lib/f.sh", "F=1\n");
    // Older than the recording.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let said = at_home(home, d, &["record", "--coverage"]);
    assert!(!said.contains("every change"), "{said}");
    assert!(reacts(d, "bin/mytool", Some("#!/bin/sh\necho no\n")));
    assert!(reacts(d, "lib/f.sh", Some("F=2\n")));
    assert!(!reacts(d, "u.txt", Some("x\n")));
    // Under another name, as `install` is often told.
    write(d, "src/other.sh", "#!/bin/sh\necho other\n");
    write(home, "bin/other", "#!/bin/sh\necho other\n");
    write(home, "site/m.py", "print('installed')\n");
    write(d, "src/m.py", "print('installed')\n");
    write(d, "tests/test-b.sh", "#!/bin/sh\n\"$HOME/bin/other\"\nPYTHONPATH=\"$HOME/site\" python3 -c 'import m' || true\n");
    let python = Command::new("python3").args(["-m", "compileall", "-q"]).arg(home.join("site")).status().is_ok_and(|s| s.success());
    let b = |rel: &str, content: &str| {
        let old = std::fs::read_to_string(d.join(rel)).unwrap();
        write(d, rel, content);
        let out = selected(d, &[]).contains("tests/test-b.sh");
        write(d, rel, &old);
        out
    };
    std::thread::sleep(std::time::Duration::from_millis(20));
    at_home(home, d, &["record", "--coverage"]);
    assert!(b("src/other.sh", "#!/bin/sh\necho changed\n"));
    assert!(!python || b("src/m.py", "print('changed')\n"));
    assert!(!b("u.txt", "x\n"));
    write(home, "bin/mytool", "#!/bin/sh\necho built from it\n");
    let said = at_home(home, d, &["record", "--coverage", "--remeasure"]);
    assert!(said.contains("may be made from bin/mytool"), "{said}");
}

#[test]
fn what_an_earlier_test_left_elsewhere_hides_nothing() {
    if !strace_works() {
        return;
    }
    let (home, d) = (home(), tempfile::tempdir().unwrap());
    let (home, d) = (home.path(), d.path());
    let test = "#!/bin/sh\n[ -f \"$HOME/state\" ] || cat conf.txt > \"$HOME/state\"\ncat \"$HOME/state\"\n";
    for (p, c) in [("conf.txt", "ok\n"), (A, test), ("tests/test-b.sh", test)] {
        write(d, p, c);
    }
    at_home(home, d, &["record", "--coverage"]);
    write(d, "conf.txt", "no\n");
    assert_eq!(selected(d, &[]), set(&[A, "tests/test-b.sh"]));
}

#[test]
fn a_tracked_file_that_the_test_rewrites_is_no_change() {
    if !strace_works() {
        return;
    }
    let d = committed(&[("golden.out", "old\n"), (A, "#!/bin/sh\ndate +%N > golden.out\n")]);
    record(d.path());
    assert!(selected(d.path(), &[]).is_empty());
    git(d.path(), &["checkout", "-q", "golden.out"]);
    assert!(selected(d.path(), &[]).is_empty());
}

#[test]
fn packages_that_are_not_installed_now_are_no_change() {
    if !strace_works() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [(".gitignore", "node_modules/\n"), ("package.json", "{}\n"), ("node_modules/p/cli", "#!/bin/sh\ntrue\n"), (A, "#!/bin/sh\nnode_modules/.bin/tool\n")] {
        write(d.path(), p, c);
    }
    std::fs::create_dir(d.path().join("node_modules/.bin")).unwrap();
    std::os::unix::fs::symlink("../p/cli", d.path().join("node_modules/.bin/tool")).unwrap();
    git(d.path(), &["init", "-q"]);
    record(d.path());
    std::fs::remove_dir_all(d.path().join("node_modules")).unwrap();
    assert!(selected(d.path(), &[]).is_empty());
    assert!(reacts(d.path(), "package.json", Some("{\"name\": \"x\"}\n")));
}
