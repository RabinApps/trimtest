//! A cargo test that starts processes depends on every file a process can run. A test file (an integration test,
//! its helpers, an example) is only run from build output, so a test that never looks for that output does not
//! depend on it through the processes it starts. Before this, every spawning test in a crate was selected by an
//! edit to any single test file (87 of 99 tests in trimtest's own repository). Static: no cargo run needed.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

const CARGO_TOML: &str = "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const SHELL: &str = "tests/shell.rs";
const OTHER: &str = "tests/other.rs";

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// `shell.rs` starts a process; `other.rs` only uses the library. `shell` replaces the spawning test's body.
fn project(shell: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "Cargo.toml", CARGO_TOML);
    write(r, "src/lib.rs", "pub fn one() -> i32 {\n    1\n}\n");
    write(r, "src/bin/tool.rs", "fn main() {\n    println!(\"1\");\n}\n");
    write(r, SHELL, shell);
    write(r, OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n}\n");
    trimtest(r, &["record"]);
    d
}

const SPAWNS: &str = "#[test]\nfn shell() {\n    let _ = std::process::Command::new(\"true\").status();\n}\n";

fn trimtest(root: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).args(args).current_dir(root).output().unwrap();
    assert!(o.status.code() != Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn selected(root: &Path) -> BTreeSet<String> {
    trimtest(root, &["select", "--paths"]).lines().map(str::to_string).collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_test_file_edit_does_not_select_a_spawning_test_that_cannot_find_a_build_output() {
    let d = project(SPAWNS);
    write(d.path(), OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n    assert!(true);\n}\n");
    assert_eq!(selected(d.path()), set(&[OTHER]));
}

#[test]
fn a_library_edit_still_selects_the_spawning_test() {
    let d = project(SPAWNS);
    write(d.path(), "src/lib.rs", "pub fn one() -> i32 {\n    2\n}\n");
    assert!(selected(d.path()).contains(SHELL));
}

#[test]
fn an_executable_edit_still_selects_the_spawning_test() {
    let d = project(SPAWNS);
    write(d.path(), "src/bin/tool.rs", "fn main() {\n    println!(\"2\");\n}\n");
    assert!(selected(d.path()).contains(SHELL));
}

/// A test that runs `cargo` can run any test target, so a test edit reaches it.
#[test]
fn a_spawning_test_that_runs_cargo_depends_on_the_test_files() {
    let d = project("#[test]\nfn shell() {\n    let _ = std::process::Command::new(\"cargo\").args([\"test\"]).status();\n}\n");
    write(d.path(), OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n    assert!(true);\n}\n");
    assert_eq!(selected(d.path()), set(&[OTHER, SHELL]));
}

/// A test that runs the test binary itself, found through `current_exe`, depends on the test files too.
#[test]
fn a_spawning_test_that_finds_its_own_binary_depends_on_the_test_files() {
    let d = project("#[test]\nfn shell() {\n    let me = std::env::current_exe().unwrap();\n    let _ = std::process::Command::new(me).status();\n}\n");
    write(d.path(), OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n    assert!(true);\n}\n");
    assert_eq!(selected(d.path()), set(&[OTHER, SHELL]));
}
