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
    project_in(PKG, extra)
}

fn project_in(pkg: &str, extra: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "Package.swift", pkg);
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

fn selected(root: &Path) -> BTreeSet<String> {
    trimtest(root, &["select", "--paths"]).lines().map(str::to_string).collect()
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

/// The running test binary's own path leads to the executables built next to it.
#[test]
fn a_spawning_test_that_reads_its_own_path_depends_on_the_executable() {
    for lookup in [
        "ProcessInfo.processInfo.arguments[0]",
        "ProcessInfo.processInfo.arguments.first!",
        "ProcessInfo().arguments[0]",
        "Array(CommandLine.arguments)[0]",
        "{ let args = ProcessInfo.processInfo.arguments\n return args[0] }()",
        "CommandLine.unsafeArgv[0]",
        "[[NSProcessInfo processInfo] arguments][0]",
        "\"/proc/self/exe\"",
        "_NSGetExecutablePath(&buffer, &size)",
    ] {
        let test = case("Lib", "Shell", &format!("let s = Shell(); _ = {lookup}; s.run()"));
        assert_eq!(after(&[(SHELL, &test)], COMMAND_SRC.0, COMMAND_SRC.1), set(&[SHELL, COMMAND]), "{lookup}");
    }
}

/// Reading a flag is not asking where the test binary is.
#[test]
fn a_test_that_only_reads_a_flag_does_not_find_the_binary() {
    let test = case("Lib", "Shell", "let s = Shell(); _ = ProcessInfo.processInfo.arguments.contains(\"--update\"); s.run()");
    assert_eq!(after(&[(SHELL, &test)], COMMAND_SRC.0, COMMAND_SRC.1), set(&[COMMAND]));
}

/// Issue #106: a skip message that tells the reader to run `swift build` runs nothing and finds no build output.
#[test]
fn advice_to_run_swift_build_in_a_message_does_not_find_the_binary() {
    let test = case("Lib", "Shell", "let s = Shell(); _ = \"the tool is not built (swift build)\"; _ = \"run (swift run) first\"; s.run()");
    assert_eq!(after(&[(SHELL, &test)], COMMAND_SRC.0, COMMAND_SRC.1), set(&[COMMAND]));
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

/// A helper that only another test helper uses is part of the tests too.
#[test]
fn a_helper_used_only_through_another_helper_counts() {
    let pkg =
        PKG.replace(".target(name: \"Support\", dependencies: [\"Lib\"],", ".target(name: \"Locator\", path: \"Tests/Locator\"),\n  .target(name: \"Support\", dependencies: [\"Lib\", \"Locator\"],");
    let locator = "public struct Locator { public func binary() -> String { \".build/debug/tool\" } }\n";
    let support = "import Locator\npublic struct Fake { public func binary() -> String { Locator().binary() } }\n";
    let test = "import XCTest\nimport Support\n@testable import Lib\nfinal class ShellTests: XCTestCase {\n    func testIt() { _ = Fake().binary(); Shell().run() }\n}\n";
    let d = project_in(&pkg, &[("Tests/Locator/Locator.swift", locator), ("Tests/Support/Support.swift", support), (SHELL, test)]);
    write(d.path(), COMMAND_SRC.0, COMMAND_SRC.1);
    assert_eq!(selected(d.path()), set(&[SHELL, COMMAND]));
}

/// `.target(name:)` inside a dependency list is a reference, not a second declaration of the executable.
#[test]
fn a_dependency_reference_does_not_make_an_executable_a_library() {
    let pkg =
        PKG.replace(".executableTarget(name: \"tool\", dependencies: [\"Lib\"])", ".executableTarget(name: \"tool\")").replace("dependencies: [\"tool\"]", "dependencies: [.target(name: \"tool\")]");
    assert!(pkg.contains("name: \"tool\"),"));
    let d = project_in(&pkg, &[]);
    write(d.path(), COMMAND_SRC.0, COMMAND_SRC.1);
    assert_eq!(selected(d.path()), set(&[COMMAND]));
}

/// A recording made while the test could not find the binary left the executable out. Once the test can find it (here
/// the script it names has come to run it), that recording no longer rules the test out.
#[test]
fn a_recording_without_built_files_is_dropped_once_the_test_finds_them() {
    for (script, expected) in [("echo hi", set(&[COMMAND])), ("swift run tool", set(&[SHELL, COMMAND]))] {
        let test = case("Lib", "Shell", "let s = Shell(); _ = \"scripts/e2e.sh\"; s.run()");
        let d = project(&[("scripts/e2e.sh", &format!("#!/bin/sh\n{script}\n")), (SHELL, &test)]);
        let p = d.path().join(".trimtest/map.json");
        let mut map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let fp = map["cache"]["swiftpm"][SHELL]["fp"].as_str().unwrap().to_string();
        map["rec"] = serde_json::json!({ "swiftpm": { SHELL: { "fp": fp, "files": [SHELL, "Sources/Lib/Shell.swift"], "spawn_checked": true, "unbuilt": true } } });
        std::fs::write(&p, map.to_string()).unwrap();
        write(d.path(), COMMAND_SRC.0, COMMAND_SRC.1);
        assert_eq!(selected(d.path()), expected, "{script}");
    }
}
