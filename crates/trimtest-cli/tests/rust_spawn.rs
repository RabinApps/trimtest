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

/// Writes `files` (a manifest and sources) and records a baseline.
fn project_files(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (rel, text) in files {
        write(d.path(), rel, text);
    }
    trimtest(d.path(), &["record"]);
    d
}

/// An explicit `[[bin]]` whose source sits under `examples/`: a test starts it with `CARGO_BIN_EXE_tool`, and an
/// edit to the binary's source must select that test. The binary is not only run from build output.
#[test]
fn an_explicit_binary_under_examples_is_reached_by_the_test_that_starts_it() {
    let manifest = "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[bin]]\nname = \"tool\"\npath = \"examples/tool.rs\"\n";
    let shell = "#[test]\nfn shell() {\n    let _ = std::process::Command::new(env!(\"CARGO_BIN_EXE_tool\")).status();\n}\n";
    let d = project_files(&[
        ("Cargo.toml", manifest),
        ("src/lib.rs", "pub fn one() -> i32 {\n    1\n}\n"),
        ("examples/tool.rs", "fn main() {\n    println!(\"1\");\n}\n"),
        (SHELL, shell),
        (OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n}\n"),
    ]);
    write(d.path(), "examples/tool.rs", "fn main() {\n    println!(\"2\");\n}\n");
    assert!(selected(d.path()).contains(SHELL), "{:?}", selected(d.path()));
}

/// A unit test in `src/` that runs `cargo test --test other` runs an integration test's binary. An edit to that
/// test file must select the unit test, even though the source file is not itself a test file.
#[test]
fn a_unit_test_in_src_that_runs_cargo_depends_on_the_test_files() {
    let lib = "pub fn one() -> i32 {\n    1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn runs_other() {\n        let _ = std::process::Command::new(\"cargo\").args([\"test\", \"--test\", \"other\"]).status();\n    }\n}\n";
    let d = project_files(&[("Cargo.toml", CARGO_TOML), ("src/lib.rs", lib), (OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n}\n")]);
    write(d.path(), OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n    assert!(true);\n}\n");
    assert!(selected(d.path()).contains("src/lib.rs"), "{:?}", selected(d.path()));
}

/// A test reaches `cargo` through a library helper that has no inline tests. The helper runs `cargo test --test other`,
/// so an edit to that integration test must select the calling test, even though only the helper mentions `cargo`.
#[test]
fn a_test_that_calls_a_helper_which_runs_cargo_depends_on_the_test_files() {
    let lib = "pub fn one() -> i32 {\n    1\n}\n\npub fn run_other() {\n    let _ = std::process::Command::new(\"cargo\").args([\"test\", \"--test\", \"other\"]).status();\n}\n";
    let shell = "#[test]\nfn shell() {\n    p::run_other();\n}\n";
    let d = project_files(&[("Cargo.toml", CARGO_TOML), ("src/lib.rs", lib), (SHELL, shell), (OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n}\n")]);
    write(d.path(), OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n    assert!(true);\n}\n");
    assert!(selected(d.path()).contains(SHELL), "{:?}", selected(d.path()));
}

/// A test that launches a program named at runtime (here, from an environment variable) can launch any test binary,
/// including one built from another integration test. An edit to that test file must select the caller.
#[test]
fn a_test_that_launches_a_program_named_at_runtime_depends_on_the_test_files() {
    let shell = "#[test]\nfn shell() {\n    let _ = std::process::Command::new(std::env::var(\"TEST_HELPER\").unwrap()).status();\n}\n";
    let d = project(shell);
    write(d.path(), OTHER, "#[test]\nfn other() {\n    assert_eq!(p::one(), 1);\n    assert!(true);\n}\n");
    assert_eq!(selected(d.path()), set(&[OTHER, SHELL]));
}
