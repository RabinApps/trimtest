//! A SwiftPM test that starts processes depends on every file a process can run. A test file or an executable
//! target is only run from build output, so a test that never looks for that output does not depend on them
//! through the processes it starts (issue #63). Static: no Swift toolchain needed.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

const PKG: &str = "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"p\", targets: [\n  .target(name: \"Lib\"),\n  .executableTarget(name: \"tool\", dependencies: [\"Lib\"]),\n  .target(name: \"Support\", dependencies: [\"Lib\"], path: \"Tests/Support\"),\n  .testTarget(name: \"LibTests\", dependencies: [\"Lib\", \"Support\"]),\n  .testTarget(name: \"ToolTests\", dependencies: [\"tool\"]),\n])\n";

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn case(import: &str, name: &str, body: &str) -> String {
    format!("import XCTest\n@testable import {import}\nfinal class {name}Tests: XCTestCase {{\n    func testIt() {{ {body} }}\n}}\n")
}

/// `ShellTests` reaches `Process()` through the library. `extra` files are written before the baseline.
fn project(extra: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "Package.swift", PKG);
    write(r, "Sources/Lib/Shell.swift", "import Foundation\npublic struct Shell { public func run() { _ = Process() } }\n");
    write(r, "Sources/Lib/Orphan.swift", "public struct Orphan { public func x() -> Int { 1 } }\n");
    write(r, "Sources/tool/Command.swift", "import Lib\nstruct Command { func name() -> Int { 1 } }\n");
    write(r, "Tests/Support/Support.swift", "public struct Fake {}\n");
    write(r, "Tests/LibTests/ShellTests.swift", &case("Lib", "Shell", "Shell().run()"));
    write(r, "Tests/LibTests/OtherTests.swift", &case("Lib", "Other", "XCTAssertTrue(true)"));
    write(r, "Tests/ToolTests/CommandTests.swift", &case("tool", "Command", "XCTAssertEqual(Command().name(), 1)"));
    for (p, s) in extra {
        write(r, p, s);
    }
    trimtest(r, &["record"]);
    d
}

fn trimtest(root: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).args(args).current_dir(root).output().unwrap();
    assert!(o.status.code() != Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn after(extra: &[(&str, &str)], rel: &str, text: &str) -> BTreeSet<String> {
    let d = project(extra);
    write(d.path(), rel, text);
    trimtest(d.path(), &["select", "--paths"]).lines().map(str::to_string).collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

const SHELL: &str = "Tests/LibTests/ShellTests.swift";
const OTHER: &str = "Tests/LibTests/OtherTests.swift";
const COMMAND: &str = "Tests/ToolTests/CommandTests.swift";
const COMMAND_SRC: (&str, &str) = ("Sources/tool/Command.swift", "import Lib\nstruct Command { func name() -> Int { 2 } }\n");

#[test]
fn a_test_file_edit_does_not_select_the_tests_that_start_processes() {
    assert_eq!(after(&[], OTHER, &case("Lib", "Other", "XCTAssertFalse(false)")), set(&[OTHER]));
}

#[test]
fn an_executable_edit_does_not_select_a_spawning_test_that_cannot_find_the_binary() {
    assert_eq!(after(&[], COMMAND_SRC.0, COMMAND_SRC.1), set(&[COMMAND]));
}

#[test]
fn a_library_edit_still_selects_the_tests_that_start_processes() {
    let got = after(&[], "Sources/Lib/Orphan.swift", "public struct Orphan { public func x() -> Int { 2 } }\n");
    assert!(got.contains(SHELL), "{got:?}");
}

#[test]
fn a_spawning_test_that_looks_for_the_binary_depends_on_the_executable() {
    for body in
        ["let s = Shell(); _ = \".build/debug/tool\"; s.run()", "let s = Shell(); _ = Bundle(for: Self.self).bundleURL; s.run()", "let s = Shell(); _ = [\"swift\", \"run\", \"tool\"]; s.run()"]
    {
        let test = case("Lib", "Shell", body);
        assert_eq!(after(&[(SHELL, &test)], COMMAND_SRC.0, COMMAND_SRC.1), set(&[SHELL, COMMAND]), "{body}");
    }
}

/// A resource bundle's own location and a made-up path in test data do not lead to what was built here.
#[test]
fn a_path_that_is_only_test_data_does_not_find_the_binary() {
    let test = case("Lib", "Shell", "let s = Shell(); _ = \"/src/p/.build/debug/tool\"; _ = found.bundleURL; s.run()");
    assert_eq!(after(&[(SHELL, &test)], COMMAND_SRC.0, COMMAND_SRC.1), set(&[COMMAND]));
}

#[test]
fn a_test_support_helper_that_looks_for_the_binary_counts() {
    let support = "import Foundation\npublic struct Fake { public func binary() -> String { \".build/debug/tool\" } }\n";
    let test = "import XCTest\nimport Support\n@testable import Lib\nfinal class ShellTests: XCTestCase {\n    func testIt() { _ = Fake().binary(); Shell().run() }\n}\n";
    let got = after(&[("Tests/Support/Support.swift", support), (SHELL, test)], COMMAND_SRC.0, COMMAND_SRC.1);
    assert_eq!(got, set(&[SHELL, COMMAND]));
}

#[test]
fn a_spawning_test_that_runs_a_script_which_runs_the_binary_depends_on_the_executable() {
    let test = case("Lib", "Shell", "let s = Shell(); _ = \"scripts/e2e.sh\"; s.run()");
    let got = after(&[("scripts/e2e.sh", "#!/bin/sh\nswift run tool\n"), (SHELL, &test)], COMMAND_SRC.0, COMMAND_SRC.1);
    assert_eq!(got, set(&[SHELL, COMMAND]));
}
