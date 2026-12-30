//! C and C++ projects built with CMake and tested with CTest.
//!
//! The tests that configure and build skip themselves when `cmake` is missing (`TRIMTEST_REQUIRE_TOOLS` in CI makes that
//! a failure). They need a C++ compiler and no test framework: a test here is a program that returns 0 or 1.
#![cfg(unix)]
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// Edit a file after a build. Make 3.81, the one macOS ships, compares whole seconds, so it takes a file written in
/// the same second as the last build for unchanged.
fn edit_after_build(dir: &Path, rel: &str, content: &str) {
    std::thread::sleep(std::time::Duration::from_millis(1100));
    write(dir, rel, content);
}

fn have_cmake() -> bool {
    let ok = |t: &str| Command::new(t).arg("--version").output().is_ok_and(|o| o.status.success());
    let have = ok("cmake") && ok("ctest") && ok("c++") && ok("make");
    if !have {
        eprintln!("skipped: needs cmake, ctest, make and a C++ compiler");
    }
    have
}

fn tm(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).env_remove("GITHUB_OUTPUT").arg("--root").arg(d).args(args).output().unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn sh(d: &Path, argv: &[&str]) {
    let o = Command::new(argv[0]).args(&argv[1..]).current_dir(d).output().unwrap();
    assert!(o.status.success(), "{argv:?}: {}", text(&o));
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn selected(d: &Path) -> BTreeSet<String> {
    let o = tm(d, &["select", "--paths"]);
    assert!(o.status.success(), "{}", text(&o));
    String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect()
}

/// Two libraries, a test program for each, one for a generated source, and one script test.
const CMAKE: &str = r#"
cmake_minimum_required(VERSION 3.14)
project(demo CXX)
enable_testing()
include_directories(include)
configure_file(config.h.in config.h)
add_library(add STATIC src/add.cpp)
add_library(mul STATIC src/mul.cpp)
add_custom_command(OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/table.cpp
  COMMAND ${CMAKE_COMMAND} -E copy ${CMAKE_CURRENT_SOURCE_DIR}/data/table.txt ${CMAKE_CURRENT_BINARY_DIR}/table.cpp
  DEPENDS data/table.txt)
add_library(table STATIC ${CMAKE_CURRENT_BINARY_DIR}/table.cpp)
function(program name)
  add_executable(${name} tests/${name}.cpp)
  target_link_libraries(${name} ${ARGN})
  add_test(NAME ${name}.run COMMAND ${name} ${CMAKE_CURRENT_SOURCE_DIR}/tests/${name}.golden)
endfunction()
program(add_test add)
program(mul_test mul)
program(table_test table)
"#;

fn project(extra: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "CMakeLists.txt", &format!("{CMAKE}{extra}"));
    write(p, "config.h.in", "#define VERSION 1\n");
    write(p, "include/add.h", "#pragma once\nint add(int a, int b);\n");
    write(p, "include/mul.h", "#pragma once\nint mul(int a, int b);\n");
    write(p, "src/add.cpp", "#include \"add.h\"\nint add(int a, int b) { return a + b; }\n");
    write(p, "src/mul.cpp", "#include <mul.h>\nint mul(int a, int b) { return a * b; }\n");
    write(p, "data/table.txt", "int table() { return 7; }\n");
    write(p, "tests/add_test.cpp", "#include \"add.h\"\nint main() { return add(2, 3) == 5 ? 0 : 1; }\n");
    write(p, "tests/mul_test.cpp", "#include \"mul.h\"\nint main() { return mul(2, 3) == 6 ? 0 : 1; }\n");
    write(p, "tests/table_test.cpp", "int table();\nint main() { return table() == 7 ? 0 : 1; }\n");
    write(p, "tests/add_test.golden", "5\n");
    write(p, ".gitignore", "/build\n/.trimtest\n");
    d
}

fn built(extra: &str) -> tempfile::TempDir {
    let d = project(extra);
    sh(d.path(), &["cmake", "-S", ".", "-B", "build", "-G", "Unix Makefiles"]);
    sh(d.path(), &["cmake", "--build", "build", "--parallel", "4"]);
    let o = tm(d.path(), &["record"]);
    assert!(o.status.success(), "{}", text(&o));
    d
}

#[test]
fn a_project_that_was_never_configured_runs_everything_and_says_why() {
    let d = project("");
    let o = tm(d.path(), &["select"]);
    assert!(o.status.success(), "{}", text(&o));
    let out = text(&o);
    assert!(out.contains("no configured CMake build directory was found") && out.contains("cmake -S . -B build"), "{out}");
    let o = tm(d.path(), &["run", "--dry-run", "--full"]);
    let out = text(&o);
    assert!(out.contains("cmake -S . -B build") && out.contains("ctest --test-dir build"), "{out}");
}

#[test]
fn a_cmake_project_without_tests_is_not_a_project() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "CMakeLists.txt", "project(x)\n# enable_testing()\nadd_executable(x x.cpp)\n");
    write(d.path(), "x.cpp", "int main() {}\n");
    write(d.path(), "third_party/gtest/CMakeLists.txt", "project(gtest)\nenable_testing()\n");
    let o = tm(d.path(), &["detect"]);
    assert!(!text(&o).contains("ctest"), "{}", text(&o));
}

#[test]
fn each_change_selects_the_programs_built_from_it() {
    if !have_cmake() {
        return;
    }
    let d = built("");
    let p = d.path();
    assert_eq!(selected(p), set(&[]));
    for (file, line, want) in [
        ("src/add.cpp", "int more;\n", &["tests/add_test.cpp"][..]),
        ("include/mul.h", "int more();\n", &["tests/mul_test.cpp"]),
        ("tests/mul_test.cpp", "int more;\n", &["tests/mul_test.cpp"]),
        // What a generated source is made from.
        ("data/table.txt", "int more;\n", &["tests/table_test.cpp"]),
        // A file the test is handed on its command line.
        ("tests/add_test.golden", "6\n", &["tests/add_test.cpp"]),
        ("src/add.cpp", "// only a comment\n", &[]),
        // CMake reads these two: anything may follow from them.
        ("config.h.in", "#define MORE\n", &["tests/add_test.cpp", "tests/mul_test.cpp", "tests/table_test.cpp"]),
        ("CMakeLists.txt", "set(MORE 1)\n", &["tests/add_test.cpp", "tests/mul_test.cpp", "tests/table_test.cpp"]),
    ] {
        let old = std::fs::read_to_string(p.join(file)).unwrap();
        write(p, file, &format!("{old}{line}"));
        assert_eq!(selected(p), set(want), "after changing {file}");
        write(p, file, &old);
    }
}

#[test]
fn run_builds_and_runs_only_the_selected_programs_and_fails_with_them() {
    if !have_cmake() {
        return;
    }
    let d = built("");
    let p = d.path();
    edit_after_build(p, "src/add.cpp", "#include \"add.h\"\nint add(int a, int b) { return a - b; }\n");
    let o = tm(p, &["run"]);
    let out = text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(out.contains("--target add_test") && out.contains("add_test.run") && !out.contains("mul_test.run"), "{out}");
    edit_after_build(p, "src/add.cpp", "#include \"add.h\"\nint add(int a, int b) { return b + a; }\n");
    let o = tm(p, &["run"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
}

#[test]
fn a_build_that_fails_does_not_run_the_old_programs() {
    if !have_cmake() {
        return;
    }
    let d = built("");
    edit_after_build(d.path(), "src/add.cpp", "this is not C++\n");
    let o = tm(d.path(), &["run"]);
    let out = text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(!out.contains("ctest --test-dir"), "{out}");
}

#[test]
fn a_script_test_and_a_fixture_depend_on_what_they_use() {
    if !have_cmake() {
        return;
    }
    let extra = r#"
add_test(NAME script COMMAND sh ${CMAKE_CURRENT_SOURCE_DIR}/tests/check.sh)
set_tests_properties(add_test.run PROPERTIES FIXTURES_SETUP ready)
set_tests_properties(mul_test.run PROPERTIES FIXTURES_REQUIRED ready)
"#;
    let d = project(extra);
    write(d.path(), "tests/check.sh", "exit 0\n");
    sh(d.path(), &["cmake", "-S", ".", "-B", "build"]);
    // Until a generated source exists nobody knows what it includes, so its test counts for every change.
    sh(d.path(), &["cmake", "--build", "build", "--parallel", "4"]);
    let o = tm(d.path(), &["record"]);
    assert!(o.status.success(), "{}", text(&o));
    let old = std::fs::read_to_string(d.path().join("src/add.cpp")).unwrap();
    write(d.path(), "src/add.cpp", &format!("{old}int more;\n"));
    // The script may start any program, so it runs for every change. mul_test needs what add_test leaves behind.
    assert_eq!(selected(d.path()), set(&["CMakeLists.txt", "tests/add_test.cpp", "tests/mul_test.cpp"]));
    write(d.path(), "src/add.cpp", &old);
    write(d.path(), "tests/check.sh", "exit 0 # more\n");
    assert_eq!(selected(d.path()), set(&["CMakeLists.txt"]));
}

/// `gtest_discover_tests` and `catch_discover_tests` register a program's tests after it is linked. This does the same
/// without either framework.
#[test]
fn tests_registered_by_the_build_are_found_after_it() {
    if !have_cmake() {
        return;
    }
    let extra = r#"
add_executable(cases tests/cases.cpp)
target_link_libraries(cases add)
set(list ${CMAKE_CURRENT_BINARY_DIR}/cases[1])
file(WRITE ${list}_include.cmake "if(EXISTS \"${list}_tests.cmake\")\n include(\"${list}_tests.cmake\")\nelse()\n add_test(cases_NOT_BUILT cases_NOT_BUILT)\nendif()\n")
set_property(DIRECTORY APPEND PROPERTY TEST_INCLUDE_FILES ${list}_include.cmake)
add_custom_command(TARGET cases POST_BUILD COMMAND cases ${list}_tests.cmake $<TARGET_FILE:cases> VERBATIM)
"#;
    let d = project(extra);
    let p = d.path();
    let cases = |names: &str| {
        format!(
            "#include \"add.h\"\n#include <cstdio>\n#include <cstring>\nint main(int c, char** v) {{\n  const char* names[] = {{{names}}};\n  if (c == 3) {{\n    FILE* f = fopen(v[1], \"w\");\n    for (auto n : names) fprintf(f, \"add_test([=[%s]=] \\\"%s\\\" [==[%s]==])\\n\", n, v[2], n);\n    fclose(f);\n    return 0;\n  }}\n  return strcmp(v[1], \"Sum.bad\") == 0;\n}}\n"
        )
    };
    write(p, "tests/cases.cpp", &cases("\"Sum.small (1)\""));
    sh(p, &["cmake", "-S", ".", "-B", "build", "-G", "Unix Makefiles"]);
    sh(p, &["cmake", "--build", "build", "--parallel", "4"]);
    assert!(tm(p, &["record"]).status.success());
    // A test that no earlier build listed: it must run, and it fails.
    edit_after_build(p, "tests/cases.cpp", &cases("\"Sum.small (1)\", \"Sum.bad\""));
    assert_eq!(selected(p), set(&["tests/cases.cpp"]));
    let o = tm(p, &["run"]);
    let out = text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(out.contains("Sum.bad") && out.contains("Sum.small (1)") && !out.contains("mul_test.run"), "{out}");
}

#[test]
fn a_new_source_that_a_glob_takes_up_is_part_of_the_build() {
    if !have_cmake() {
        return;
    }
    let extra = "file(GLOB more src/more/*.cpp)\nadd_library(more STATIC src/add.cpp ${more})\nprogram(more_test more)\n";
    let d = project(extra);
    write(d.path(), "tests/more_test.cpp", "int main() { return 0; }\n");
    sh(d.path(), &["cmake", "-S", ".", "-B", "build"]);
    assert!(tm(d.path(), &["record"]).status.success());
    edit_after_build(d.path(), "src/more/new.cpp", "int fresh;\n");
    assert!(selected(d.path()).contains("tests/more_test.cpp"));
}

#[test]
fn a_named_build_directory_is_used_and_a_wrong_one_is_reported() {
    if !have_cmake() {
        return;
    }
    let d = project("");
    let p = d.path();
    let out = tempfile::tempdir().unwrap();
    sh(p, &["cmake", "-S", ".", "-B", out.path().to_str().unwrap()]);
    write(p, "trimtest.toml", &format!("[cmake]\nbuild_dir = \"{}\"\n", out.path().display()));
    let o = tm(p, &["run", "--full"]);
    assert!(o.status.success() && text(&o).contains("100% tests passed"), "{}", text(&o));
    assert!(tm(p, &["record"]).status.success());
    write(p, "src/mul.cpp", "#include <mul.h>\nint mul(int a, int b) { return b * a; }\n");
    assert_eq!(selected(p), set(&["tests/mul_test.cpp"]));
    write(p, "trimtest.toml", "[cmake]\nbuild_dir = \"elsewhere\"\n");
    assert!(text(&tm(p, &["select"])).contains("`elsewhere` ([cmake] build_dir) is not a configured build"));
}

#[test]
fn the_github_matrix_holds_build_and_test_as_one_job() {
    if !have_cmake() {
        return;
    }
    let d = built("");
    write(d.path(), "src/add.cpp", "#include \"add.h\"\nint add(int a, int b) { return b + a; }\n");
    let o = tm(d.path(), &["select", "--format", "github"]);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    let matrix: serde_json::Value = serde_json::from_str(out.lines().find_map(|l| l.strip_prefix("matrix=")).unwrap()).unwrap();
    let jobs = matrix["include"].as_array().unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    let c = jobs[0]["command"].as_str().unwrap();
    assert!(c.starts_with("cmake --build build") && c.contains(" --target add_test && ctest --test-dir build") && c.ends_with("-R '^(add_test\\.run)$'"), "{c}");
}
