//! C projects built with Meson. Selection reads the build files, so only the last test needs Meson and a compiler;
//! it skips itself when they are missing.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const BUILD: &str = "project('demo', 'c')
inc = include_directories('include')
core = static_library('core', 'src/core.c', include_directories: inc)
foreach t : [['add', []], ['name', ['src/name.c']]]
  exe = executable('test_' + t[0], ['tests/test_' + t[0] + '.c'] + t[1], include_directories: inc, link_with: t[0] == 'add' ? core : [])
  test(t[0], exe)
endforeach
executable('app', 'src/app.c')
";

const FILES: &[(&str, &str)] = &[
    ("meson.build", BUILD),
    ("include/core.h", "#include \"detail/limits.h\"\nint add(int a, int b);\n"),
    ("include/detail/limits.h", "#define LIMIT 100\n"),
    ("include/name.h", "const char *name(void);\n"),
    ("src/core.c", "#include <core.h>\nint add(int a, int b) { return a + b > LIMIT ? LIMIT : a + b; }\n"),
    ("src/name.c", "#include \"name.h\"\nconst char *name(void) { return \"demo\"; }\n"),
    ("src/app.c", "int main(void) { return 0; }\n"),
    ("tests/test_add.c", "#include <core.h>\nint main(void) { return add(1, 2) != 3; }\n"),
    ("tests/test_name.c", "#include <string.h>\n#include \"name.h\"\nint main(void) { return strcmp(name(), \"demo\"); }\n"),
];

fn trimtest(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).env_remove("TRIMTEST_MESON_BUILD_DIR").arg("--root").arg(dir).args(args).output().unwrap()
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn repo() -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in FILES {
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

const ADD: &str = "tests/test_add.c";
const NAME: &str = "tests/test_name.c";

#[test]
fn a_change_selects_the_tests_linked_with_it() {
    for (file, text, expect) in [
        ("src/core.c", "#include <core.h>\nint add(int a, int b) { return a - b; }\n", &[ADD][..]),
        ("src/name.c", "#include \"name.h\"\nconst char *name(void) { return \"other\"; }\n", &[NAME]),
        ("include/detail/limits.h", "#define LIMIT 2\n", &[ADD]),
        ("tests/test_name.c", "int main(void) { return 1; }\n", &[NAME]),
        ("src/app.c", "int main(void) { return 1; }\n", &[]),
        ("src/core.c", "// a note\n#include <core.h>\nint add(int a, int b) { return a + b > LIMIT ? LIMIT : a + b; }\n", &[]),
        ("meson.build", "project('demo', 'c')\ntest('add', executable('a', 'tests/test_add.c'))\ntest('name', executable('n', 'tests/test_name.c'))\n", &[ADD, NAME]),
    ] {
        let d = repo();
        assert_eq!(selected(&d), set(&[]), "an unchanged tree selects nothing");
        write(d.path(), file, text);
        assert_eq!(selected(&d), set(expect), "{file}");
    }
}

#[test]
fn a_new_header_that_hides_another_is_followed() {
    let d = repo();
    write(d.path(), "tests/name.h", "#define name() \"x\"\n");
    assert_eq!(selected(&d), set(&[NAME]));
}

#[test]
fn the_lock_file_of_meson_setup_is_not_a_change() {
    let d = repo();
    write(d.path(), "subprojects/.wraplock", "");
    let out = trimtest(d.path(), &["select", "--strict", "--paths"]);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    write(d.path(), "subprojects/dep/a.c", "int a;\n");
    assert_eq!(selected(&d), set(&[ADD, NAME]), "a vendored dependency reaches every test");
}

#[test]
fn a_project_without_tests_is_not_claimed() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "meson.build", "project('demo', 'c')\nexecutable('a', 'a.c')\n");
    let out = trimtest(d.path(), &["detect"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("no supported test project found"));
    // Nor is a dependency copied into the repository, whose tests are its own project's.
    write(d.path(), "vendor/dep/meson.build", BUILD);
    let out = trimtest(d.path(), &["detect"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("no supported test project found"));
}

#[test]
fn run_builds_and_runs_only_the_selected_test_with_real_meson() {
    let works = |tool: &str| Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success());
    if !(works("meson") && works("ninja") && works("cc")) {
        eprintln!("skipped: needs meson, ninja and a C compiler");
        return;
    }
    let d = repo();
    write(d.path(), "src/core.c", "#include <core.h>\nint add(int a, int b) { return a - b; }\n");
    let out = trimtest(d.path(), &["run"]);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the broken test must fail: {text}");
    assert!(text.contains("demo:add") && !d.path().join("build/test_name").exists(), "{text}");
    write(d.path(), "src/core.c", "#include <core.h>\nint add(int a, int b) { return b + a; }\n");
    let out = trimtest(d.path(), &["run"]);
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let out = trimtest(d.path(), &["run", "--full"]);
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let log = std::fs::read_to_string(d.path().join("build/meson-logs/testlog.json")).unwrap();
    assert_eq!(log.lines().count(), 2, "{log}");
}

/// The same tests, declared for CMake too.
const CMAKE: &str = "cmake_minimum_required(VERSION 3.14)
project(demo C)
enable_testing()
include_directories(include)
add_library(core STATIC src/core.c)
add_executable(test_add tests/test_add.c)
target_link_libraries(test_add core)
add_executable(test_name tests/test_name.c src/name.c)
add_test(NAME add COMMAND test_add)
add_test(NAME name COMMAND test_name)
";

#[test]
fn a_project_with_cmake_too_runs_the_selected_test_of_both_without_sharing_a_build_directory() {
    let works = |tool: &str| Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success());
    if !["meson", "ninja", "cmake", "ctest", "make", "cc"].iter().all(|t| works(t)) {
        eprintln!("skipped: needs meson, ninja, cmake, make and a C compiler");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in FILES {
        write(d.path(), p, c);
    }
    write(d.path(), "CMakeLists.txt", CMAKE);
    let out = Command::new("cmake").args(["-S", ".", "-B", "build"]).current_dir(d.path()).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(trimtest(d.path(), &["record"]).status.success());

    write(d.path(), "src/core.c", "#include <core.h>\nint add(int a, int b) { return b + a; }\n");
    assert_eq!(selected(&d), set(&[ADD]));
    let out = trimtest(d.path(), &["run"]);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("demo:add") && text.contains("ctest"), "both runners run it: {text}");
    assert!(d.path().join("builddir/meson-private").exists());
    assert!(!d.path().join("build/meson-private").exists(), "Meson must not write into the CMake build directory: {text}");
}
