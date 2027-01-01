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
fn a_script_that_no_test_reaches_is_reported() {
    let d = repo(&[("tools/deploy.sh", "echo deploy\n"), ("pyproject.toml", "[project]\nname = \"p\"\n"), ("py/test_a.py", "def test_a():\n    pass\n")]);
    for (file, unobserved) in [("tools/deploy.sh", true), ("lib/add.sh", false)] {
        write(d.path(), file, "echo other\n");
        let out = trimtest(d.path(), &["select", "--json"]);
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["unobserved"].as_array().unwrap().iter().any(|f| f == file), unobserved, "{file}: {v}");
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
/// Paths with their text.
type Files<'a> = &'a [(&'a str, &'a str)];

/// Is the script `name`, with the text `body`, selected after a change to `change`?
fn reaches(name: &str, body: &str, files: Files, change: &str) -> bool {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "data/unused.txt", "x\n");
    write(d.path(), "tests/test-other.sh", "#!/bin/sh\ntrue\n");
    write(d.path(), change, "x\n");
    for (p, c) in files {
        write(d.path(), p, c);
    }
    write(d.path(), name, body);
    let out = trimtest(d.path(), &["record"]);
    assert!(out.status.success(), "{body}: {}", String::from_utf8_lossy(&out.stderr));
    let old = std::fs::read_to_string(d.path().join(change)).unwrap();
    write(d.path(), change, &format!("{old}# changed\n"));
    selected(&d).contains(name)
}

/// The first line of a test that knows the folder of the repository.
const ROOT: &str = "ROOT=$(cd \"$(dirname \"$0\")/..\" && pwd)\n";
const TMP: &str = "cd \"$(mktemp -d)\"\n";

/// Nearly all of these were missed once.
#[test]
fn common_ways_to_name_a_file_are_followed() {
    let tool = "#!/bin/bash\n";
    let cases: &[(&str, Files, &str)] = &[
        // A program on the search path, though some script has a function of that name.
        ("PATH=\"$ROOT/bin:$PATH\"\ngreet", &[("bin/greet", "#!/bin/sh\ngreet() { echo hi; }\ngreet\n")], "bin/greet"),
        ("make", &[("lib/fake.sh", "make() { :; }\n")], "src/a.c"),
        // The name of the expected output comes from that of the input.
        ("for i in \"$ROOT\"/cases/*.in; do cmp \"$i\" \"${i%.in}.out\"; done", &[("cases/a.in", "x\n")], "cases/a.out"),
        ("for i in \"$ROOT\"/cases/*.in; do cmp \"$i\" \"${i/.in/.out}\"; done", &[("cases/a.in", "x\n")], "cases/a.out"),
        ("for i in cases/*/input.txt; do cmp \"$i\" \"${i/input/expected}\"; done", &[("cases/a/input.txt", "x\n")], "cases/a/expected.txt"),
        ("for i in \"$ROOT\"/cases/*/input; do cmp \"$i\" \"${i%/*}/expected\"; done", &[("cases/a/input", "x\n")], "cases/a/expected"),
        ("for i in cases/*.in; do cat \"${i//[ab]/c}\"; done", &[("cases/a.in", "x\n")], "cases/c.in"),
        // The folder it was started in, kept in a variable.
        ("top=$(pwd)\ncd \"$(mktemp -d)\"\ncp -r \"$top/.\" .\n./run", &[], "src/a.c"),
        ("top=$PWD\ncd \"$(mktemp -d)\"\nmake -C \"$top\"", &[], "src/a.c"),
        ("cd /tmp\ncd \"$OLDPWD\"\nmake", &[], "src/a.c"),
        // Functions that are called by a name put together.
        ("bin/tool build", &[("bin/tool", "#!/bin/bash\ncmd_build() { make; }\n\"cmd_$1\"\n")], "src/a.c"),
        ("it_builds() { make; }\nfor t in $(compgen -A function it_); do \"$t\"; done", &[], "src/a.c"),
        // Only one of two functions with the same name leaves the repository.
        (". ./tests/one.sh\nprepare\nmake", &[("tests/one.sh", "prepare() { :; }\n"), ("tests/two.sh", "prepare() { cd \"$(mktemp -d)\"; }\n")], "src/a.c"),
        // `cd` that may not happen.
        ("[ -n \"$CI\" ] && cd \"$(mktemp -d)\"\nmake", &[], "src/a.c"),
        ("[ -z \"$CI\" ] || cd \"$(mktemp -d)\"\nmake", &[], "src/a.c"),
        // Build tools, and what a build leaves behind.
        ("./gradlew test", &[("gradlew", tool)], "src/A.java"),
        ("java -cp build Main", &[], "src/Main.java"),
        ("dune build", &[], "src/a.ml"),
        ("./hello | grep -q hi", &[("build.sh", "#!/bin/sh\ncc -o hello hello.c\n")], "hello.c"),
        // Scripts that are not called like one.
        (". ./conf/a.cfg", &[("conf/a.cfg", "cat templates/hi.txt\n")], "templates/hi.txt"),
        ("cgi/hi.cgi", &[("cgi/hi.cgi", "#!/bin/bash\ncat templates/hi.txt\n")], "templates/hi.txt"),
        ("fpath=(\"$ROOT/functions\" $fpath)\nautoload -Uz greet\ngreet", &[("functions/greet", "cat \"$ROOT/templates/hi.txt\"\n")], "templates/hi.txt"),
        // Names with a range or a placeholder.
        ("cat data/file{1..3}.txt", &[], "data/file2.txt"),
        ("seq 3 | xargs -I{} cat data/case{}.txt", &[], "data/case2.txt"),
        ("seq 3 | xargs -I% cat data/case%.txt", &[], "data/case2.txt"),
        ("git hello", &[("bin/git-hello", tool)], "bin/git-hello"),
        ("git clone \"file://$ROOT\" \"$(mktemp -d)/x\"", &[], "src/a.c"),
        ("cp -rt \"$(mktemp -d)\" \"$ROOT\"", &[], "src/a.c"),
        ("find \"$ROOT\" -iname '*.json' -exec cat {} +", &[], "data/a.JSON"),
        ("grep -q foo install", &[], "install"),
        // A script that goes back to the repository and starts another one there.
        ("cd \"$(mktemp -d)\"\n\"$ROOT/bin/tool\"", &[("bin/tool", "#!/bin/sh\ncd \"$(dirname \"$0\")/..\"\n./build.sh\n"), ("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        ("cd \"$(mktemp -d)\"\n\"$ROOT/bin/tool\"", &[("bin/tool", "#!/bin/sh\ncd \"$(dirname \"$0\")/..\"\n. ./h.sh\nbuild_it\n"), ("h.sh", "build_it() { make; }\n")], "src/a.c"),
        ("cd \"$(mktemp -d)\"\n\"$ROOT/bin/tool\"", &[("bin/tool", "#!/bin/sh\ncd \"$(dirname \"$0\")/..\"\ncd /tmp\ncd -\nmake\n")], "src/a.c"),
        (". ./tests/h.sh\ncd \"$(mktemp -d)\"\ngo_root\nmake", &[("tests/h.sh", "go_root() { cd \"$(dirname \"${BASH_SOURCE[0]}\")/..\"; }\n")], "src/a.c"),
        (". ./tests/h.sh\ncd \"$(mktemp -d)\"\ninto \"$ROOT\"\nmake", &[("tests/h.sh", "into() { cd \"$1\"; }\n")], "src/a.c"),
        ("into() { cd \"$1\"; }\ncd \"$(mktemp -d)\"\ninto \"$ROOT\"\nmake", &[], "src/a.c"),
        ("cd \"$(mktemp -d)\"\nfor d in a b; do\n  make\n  cd \"$ROOT\"\ndone", &[], "src/a.c"),
        ("export SRC=$PWD\ncd \"$(mktemp -d)\"\n\"$SRC/bin/tool\"", &[("bin/tool", "#!/bin/sh\nmake -C \"$SRC\"\n")], "src/a.c"),
        ("cp -r \"$PWD\" /tmp/x", &[("lib/env.sh", "PWD=/tmp/other\n")], "src/a.c"),
        // A command that is given to a function.
        ("ok() { \"$@\" || { echo \"FAIL: $*\"; exit 1; }; }\nok ./build.sh", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        ("ok() { \"$@\" || { echo \"FAIL: $*\"; exit 1; }; }\nok sh build.sh", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        ("check() { local d=$1; shift; if \"$@\"; then echo ok; else exit 1; fi; }\ncheck \"it builds\" ./build.sh", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        (". ./tests/h.sh\nok ./build.sh", &[("build.sh", "#!/bin/sh\nmake\n"), ("tests/h.sh", "try() { \"$@\"; }\nok() { try \"$@\"; [ $? = 0 ]; }\n")], "src/a.c"),
        ("inside() { (cd \"$1\" && shift && \"$@\"); }\ncd \"$(mktemp -d)\"\ninside \"$ROOT\" ./build.sh", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        (". ./tests/h.sh\ncd \"$(mktemp -d)\"\nin_root npm test", &[("tests/h.sh", "in_root() { (cd \"$ROOT\" && \"$@\"); }\n")], "src/a.js"),
        ("\"${1}../bin/tool\"", &[("bin/tool", "#!/bin/sh\ntrue\n")], "bin/tool"),
        ("cd \"$(mktemp -d)\"\nuntil make; do cd \"$ROOT\"; done", &[], "src/a.c"),
        ("check_b() { make; }\n. ./tests/h.sh", &[("tests/h.sh", "for t in $(compgen -A function check_); do \"$t\"; done\n")], "src/a.c"),
        (". \"${0/tests\\/test-a/lib/a}\"", &[("lib/a.sh", "x=1\n")], "lib/a.sh"),
        (
            "run_test() {\n  local name=$1 cmd=$2\n  if eval \"$cmd\" >/dev/null; then echo \"ok $name\"; else exit 1; fi\n}\nrun_test \"it works\" \"./build.sh --fast\"",
            &[("build.sh", "#!/bin/sh\nmake\n")],
            "src/a.c",
        ),
        (
            "run_test() {\n  local name=$1 cmd=$2\n  if eval \"$cmd\" >/dev/null; then echo \"ok $name\"; else exit 1; fi\n}\nrun_test \"it works\" \"bash build.sh\"",
            &[("build.sh", "#!/bin/sh\nmake\n")],
            "src/a.c",
        ),
        (
            "run_test() {\n  local name=$1 cmd=$2\n  if eval \"$cmd\" >/dev/null; then echo \"ok $name\"; else exit 1; fi\n}\nrun_test \"it works\" \"make all\"",
            &[("build.sh", "#!/bin/sh\nmake\n")],
            "src/a.c",
        ),
        (
            "run_test() {\n  local name=$1 cmd=$2\n  if eval \"$cmd\" >/dev/null; then echo \"ok $name\"; else exit 1; fi\n}\nrun_test \"it works\" \"cd src && make\"",
            &[("build.sh", "#!/bin/sh\nmake\n")],
            "src/a.c",
        ),
        (
            "run_test() {\n  local name=$1 cmd=$2\n  if eval \"$cmd\" >/dev/null; then echo \"ok $name\"; else exit 1; fi\n}\nrun_test \"it works\" \"find . -type f\"",
            &[("build.sh", "#!/bin/sh\nmake\n")],
            "src/a.c",
        ),
        ("f0() { \"$@\" || exit 1; }\nf1() { f0 \"$@\"; }\nf2() { f1 \"$@\"; }\nf3() { f2 \"$@\"; }\nf4() { f3 \"$@\"; }\nf4 ./build.sh", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        ("check() { sh -c \"$1\" || exit 1; }\ncheck \"./build.sh --fast\"", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        ("check() { out=$(bash -c \"$2\" 2>&1) || exit 1; }\ncheck x \"./build.sh --fast | grep done\"", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        ("check() { eval \"$1\"; }\ncheck \"out=\\$(./build.sh)\"", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        ("bash -euo pipefail -c \"./build.sh\"", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        ("bash -euo pipefail build.sh", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        ("check() { command eval \"$1\"; }\ncheck \"./build.sh -x\"", &[("build.sh", "#!/bin/sh\nmake\n")], "src/a.c"),
        // Arguments with an ending.
        ("check() { cmp \"$1\" \"${1%.in}.out\"; }\nfor i in \"$ROOT\"/cases/*.in; do check \"$i\"; done", &[("cases/a.in", "x\n")], "cases/a.out"),
        ("check() { cmp \"$1.in\" \"$1.c\"; }\ncheck cases/a", &[("cases/a.in", "x\n")], "cases/a.c"),
        ("for i in $(ls cases/*.in); do cmp \"$i\" \"${i//in/out}\"; done", &[("cases/a.in", "x\n")], "cases/a.out"),
        // A folder that is left only now and then.
        ("t=$(mktemp -d)\n(( n > 0 )) && cd \"$t\"\nmake", &[], "src/a.c"),
        ("! true && cd \"$(mktemp -d)\"\nmake", &[], "src/a.c"),
        ("enter() {\n  [ -n \"$CI\" ] || return 0\n  cd \"$(mktemp -d)\"\n}\nenter\nmake", &[], "src/a.c"),
        // Functions found in a table, or by a helper that looks for them.
        ("build() { make; }\ndeclare -A m=([b]=build)\n\"${m[$1]}\"", &[], "src/a.c"),
        (". ./tests/h.sh\nit_builds() { make; }\nrun_all", &[("tests/h.sh", "run_all() { for f in $(compgen -A function it_); do \"$f\"; done; }\n")], "src/a.c"),
    ];
    let missed: Vec<&str> = cases.iter().filter(|(body, files, change)| !reaches("tests/test-a.sh", &format!("#!/bin/bash\n{ROOT}{body}\n"), files, change)).map(|c| c.0).collect();
    assert!(missed.is_empty(), "{missed:#?}");
}

/// The same forms, where the change has nothing to do with the test.
#[test]
fn following_names_does_not_select_everything() {
    let cases: &[(&str, Files)] = &[
        ("for i in \"$ROOT\"/cases/*.in; do cmp \"$i\" \"${i%.in}.out\"; done", &[("cases/a.in", "x\n"), ("cases/a.out", "x\n")]),
        ("for i in \"$ROOT\"/cases/*.in; do cmp \"$i\" \"${i/.in/.out}\"; done", &[("cases/a.in", "x\n"), ("cases/a.out", "x\n")]),
        (&format!("{TMP}here=$(pwd)\nmake -C \"$here\""), &[]),
        ("t=$(mktemp -d) && cd \"$t\" && make", &[]),
        ("mkdir -p /tmp/x && cd /tmp/x\nmake", &[]),
        ("run_test() {\n  local name=$1 cmd=$2\n  if eval \"$cmd\" >/dev/null; then echo \"ok $name\"; else exit 1; fi\n}\nrun_test \"it works\" \"grep -q x data/list.txt\"", &[]),
        ("ok() { \"$@\" || { echo \"FAIL: $*\"; exit 1; }; }\ncd \"$(mktemp -d)\"\nok \"$ROOT/build.sh\"", &[("build.sh", "#!/bin/sh\nmake\n")]),
        ("ok() { \"$@\" || { echo \"FAIL: $*\"; exit 1; }; }\nok grep -q x data/list.txt", &[]),
        ("into() { cd \"$1\"; }\ninto \"$(mktemp -d)\"\nmake", &[]),
        ("enter() {\n  t=$(mktemp -d) || return 1\n  cd \"$t\"\n}\nenter\nmake", &[]),
        ("cd \"$(mktemp -d)\"\n\"$ROOT/bin/tool\"", &[("bin/tool", "#!/bin/sh\n\"$(dirname \"$0\")/build.sh\"\n"), ("bin/build.sh", "#!/bin/sh\nmake\n")]),
        (". ./tests/two.sh\nprepare\nmake", &[("tests/one.sh", "prepare() { :; }\n"), ("tests/two.sh", "prepare() { cd \"$(mktemp -d)\"; }\n")]),
    ];
    for (body, files) in cases {
        assert!(!reaches("tests/test-a.sh", &format!("#!/bin/bash\n{ROOT}{body}\n"), files, "data/other.txt"), "{body}");
    }
}

#[test]
fn bats_files_load_libraries_and_their_own_setup() {
    let t = "@test \"a\" {\n  run make\n}\n";
    assert!(reaches("tests/a.bats", t, &[("tests/h.bash", "setup() { cd \"$BATS_TEST_TMPDIR\"; }\n")], "src/a.c"), "a setup that it does not load");
    assert!(!reaches("tests/a.bats", &format!("load h\n{t}"), &[("tests/h.bash", "setup() { cd \"$BATS_TEST_TMPDIR\"; }\n")], "src/a.c"));
    let t = "setup() {\n  export BATS_LIB_PATH=\"$BATS_TEST_DIRNAME/libs\"\n  bats_load_library greet\n}\n@test \"a\" {\n  greet\n}\n";
    assert!(reaches("tests/a.bats", t, &[], "tests/libs/greet/load.bash"));
}

/// A name that helpers often have does not hide a test.
#[test]
fn tests_are_found_by_what_they_are() {
    let t = "#!/bin/sh\ncat x.txt\n";
    assert!(reaches("tests/test_config.sh", t, &[("Makefile", "test:\n\tsh tests/test_config.sh\n"), ("tests/test-b.sh", "#!/bin/sh\n. tests/test_config.sh\n")], "x.txt"));
    assert!(reaches("tests/test_utils.sh", t, &[], "x.txt"), "nothing sources it");
    assert!(!reaches("tests/test_utils.sh", t, &[("tests/test-b.sh", "#!/bin/sh\n. tests/test_utils.sh\n")], "x.txt"));
    assert!(reaches("tests/test_init.sh", "#!/bin/sh\ntestA() { cat x.txt; }\n. shunit2\n", &[], "x.txt"));
    let run = "#!/bin/sh\nfor f in tests/test_*.sh; do . \"$f\"; done\n";
    assert!(reaches("tests/test_config.sh", t, &[("tests/run.sh", run)], "x.txt"), "a runner sources every test");
    assert!(reaches("lib/b.bats", "@test \"a\" {\n  cat x.txt\n}\n", &[], "x.txt"));

    // The only sign of a shell test is its first line.
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "checks/b", "#!/usr/bin/env bats\n@test \"a\" {\n  true\n}\n");
    let out = trimtest(d.path(), &["detect"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("shell"), "{}", String::from_utf8_lossy(&out.stderr));
}

/// Values that double with every variable neither fill the memory nor hide a file.
#[test]
fn a_script_that_is_too_much_to_follow_counts_as_using_any_file() {
    let chain: String = (0..60).map(|i| format!("v{i}=\"$v{} $v{}\"\n", i + 1, i + 1)).collect();
    assert!(reaches("tests/test-a.sh", &format!("#!/bin/sh\n{chain}v60=x.txt\ncat $v0\n"), &[], "src/a.c"));
    let calls: String = (0..1000).map(|i| format!("f{i}() {{ f{}; f{}; }}\n", i + 1, i * 7 % 1000)).collect();
    assert!(reaches("tests/test-a.sh", &format!("#!/bin/sh\n{calls}f0\ncat x.txt\n"), &[], "x.txt"));
}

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

#[test]
fn a_bashunit_test_that_fails_is_reported() {
    // As `lib/bashunit` does it: load the file, then call its functions.
    let bashunit = "#!/bin/bash\nfunction assert_same() {\n  [ \"$1\" = \"$2\" ] || exit 1\n}\nsource \"$1\"\nfor t in $(compgen -A function test_); do \"$t\"; done\n";
    let d = repo(&[("lib/bashunit", bashunit), ("tests/sum_test.sh", "#!/bin/bash\nsource lib/add.sh\nfunction test_sum() {\n  assert_same 3 \"$(add 1 2)\"\n}\n")]);
    let run = |d: &TempDir| trimtest(d.path(), &["run"]);
    write(d.path(), "lib/add.sh", "add() { echo $(($1 + $2 + 0)); }\n");
    assert!(selected(&d).contains("tests/sum_test.sh"));
    assert!(run(&d).status.success());
    write(d.path(), "lib/add.sh", "add() { echo 4; }\n");
    let out = run(&d);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stdout).contains("sum_test.sh"), "{}", String::from_utf8_lossy(&out.stdout));
}
