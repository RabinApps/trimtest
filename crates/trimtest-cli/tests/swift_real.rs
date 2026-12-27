//! SwiftPM through the real `swift test` with code coverage. Skips when `swift` is missing: put it on PATH or set
//! `TRIMTEST_SWIFT_BIN=/path/to/swift/usr/bin`.
mod common;
#[path = "common/swift_fixture.rs"]
mod swift_fixture;

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// Write `content`, then give the file the next whole second of `clock`. SwiftPM's build keys a source on its
/// whole-second mtime, so a mutant and the original written back within one second look the same to it, and the
/// original would still build as the mutant.
fn stamp(dir: &Path, rel: &str, content: &str, clock: &mut std::time::SystemTime) {
    write(dir, rel, content);
    *clock += std::time::Duration::from_secs(1);
    std::fs::File::options().write(true).open(dir.join(rel)).unwrap().set_modified(*clock).unwrap();
}

fn path_env() -> std::ffi::OsString {
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("TRIMTEST_SWIFT_BIN").map(std::path::PathBuf::from).into_iter().collect();
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(dirs).unwrap()
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).env("PATH", path_env()).arg("--root").arg(d).args(args).output().unwrap()
}

fn selected(d: &Path) -> BTreeSet<String> {
    let o = tm(d, &["select", "--paths"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const A: &str = "public let limit = 5\n\npublic func used(_ x: Int) -> Int {\n    return x + limit\n}\n\npublic func unused(_ x: Int) -> Int {\n    return x * 2\n}\n";
const B: &str = "public func other() -> Int { 7 }\n";

fn xctest(class: &str, body: &str) -> String {
    format!("import XCTest\n@testable import Lib\n\nfinal class {class}: XCTestCase {{\n    func testIt() {{\n        {body}\n    }}\n}}\n")
}

#[test]
fn swift_recording_with_real_swift_test() {
    let have = Command::new("swift").arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false);
    if !have {
        common::skip_or_fail("swift", "swift not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    write(root, "Package.swift", "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(\n    name: \"sk\",\n    targets: [\n        .target(name: \"Lib\"),\n        .testTarget(name: \"LibTests\", dependencies: [\"Lib\"]),\n    ]\n)\n");
    write(root, "Sources/Lib/A.swift", A);
    write(root, "Sources/Lib/B.swift", B);
    write(root, "Tests/LibTests/ATests.swift", &xctest("ATests", "XCTAssertEqual(used(1), 6)"));
    write(root, "Tests/LibTests/BTests.swift", &xctest("BTests", "XCTAssertEqual(other(), 7)"));
    let o = tm(root, &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("2 measured"), "both test units must be measured:\n{text}");
    // Both tests import `Lib`, so the static graph selects both for any edit to it. Only BTests runs `other`.
    write(root, "Sources/Lib/B.swift", "public func other() -> Int { 8 }\n");
    assert_eq!(selected(root), set(&["Tests/LibTests/BTests.swift"]));
    write(root, "Sources/Lib/B.swift", B);
    write(root, "Sources/Lib/A.swift", &A.replace("x + limit", "x + limit + 0"));
    assert_eq!(selected(root), set(&["Tests/LibTests/ATests.swift"]));
    // Function level: `unused` sits in a file the test ran, but no test calls it.
    write(root, "Sources/Lib/A.swift", &A.replace("x * 2", "x * 3"));
    assert_eq!(selected(root), set(&[]), "an edit to a function no test executed");
    write(root, "Sources/Lib/A.swift", &A.replace("x + limit", "x + limit + 1"));
    assert_eq!(selected(root), set(&["Tests/LibTests/ATests.swift"]), "an edit to the executed function");
}

#[test]
fn swift_conditional_branches_are_function_level_with_real_coverage() {
    let have = Command::new("swift").arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false);
    if !have {
        common::skip_or_fail("swift", "swift not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    write(root, "Package.swift", "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(\n    name: \"sk\",\n    targets: [\n        .target(name: \"Lib\"),\n        .testTarget(name: \"LibTests\", dependencies: [\"Lib\"]),\n    ]\n)\n");
    let lib = "#if canImport(Darwin)\npublic func branchValue() -> Int { 1 }\n#else\npublic func branchValue() -> Int { 2 }\n#endif\npublic func plainValue() -> Int { 10 }\n";
    write(root, "Sources/Lib/Cond.swift", lib);
    write(
        root,
        "Tests/LibTests/BranchTests.swift",
        "import XCTest\n@testable import Lib\n\nfinal class BranchTests: XCTestCase {\n    func testIt() {\n#if canImport(Darwin)\n        XCTAssertEqual(branchValue(), 1)\n#else\n        XCTAssertEqual(branchValue(), 2)\n#endif\n    }\n}\n",
    );
    write(root, "Tests/LibTests/PlainTests.swift", &xctest("PlainTests", "XCTAssertEqual(plainValue(), 10)"));
    let o = tm(root, &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("2 measured"), "both tests must be measured:\n{text}");

    let (active_old, active_new, inactive_old, inactive_new) = if cfg!(target_os = "macos") { ("{ 1 }", "{ 1 + 0 }", "{ 2 }", "{ 2 + 0 }") } else { ("{ 2 }", "{ 2 + 0 }", "{ 1 }", "{ 1 + 0 }") };
    write(root, "Sources/Lib/Cond.swift", &lib.replacen(active_old, active_new, 1));
    assert_eq!(selected(root), set(&["Tests/LibTests/BranchTests.swift"]), "an edit to the active conditional function");
    write(root, "Sources/Lib/Cond.swift", &lib.replacen(inactive_old, inactive_new, 1));
    assert_eq!(selected(root), set(&[]), "an edit to the inactive branch");
    write(root, "Sources/Lib/Cond.swift", &lib.replace("#if canImport(Darwin)", "#if os(macOS)"));
    assert_eq!(selected(root), set(&["Tests/LibTests/BranchTests.swift", "Tests/LibTests/PlainTests.swift"]), "a condition edit selects every test that ran the file");
}

/// The precision fixture compiles, and breaking any of its behaviour fails only tests trimtest selects.
#[test]
fn swift_name_edges_miss_no_failing_test() {
    let have = Command::new("swift").arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false);
    if !have {
        common::skip_or_fail("swift", "swift not available");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Package.swift", swift_fixture::PKG);
    for (path, src) in swift_fixture::BASE {
        write(root, path, src);
    }
    for (name, body) in swift_fixture::TESTS {
        write(root, &format!("Tests/LibTests/{name}Tests.swift"), &swift_fixture::case(name, body));
    }
    // The test names whose suites `swift test` reports as failed.
    let failing = || -> std::collections::BTreeSet<String> {
        let o = Command::new("swift").arg("test").current_dir(root).env("PATH", path_env()).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let failed: std::collections::BTreeSet<String> = swift_fixture::TESTS
            .iter()
            .filter(|(n, _)| text.lines().any(|l| l.contains(&format!("{n}Tests")) && l.contains("error:")))
            .map(|(n, _)| format!("Tests/LibTests/{n}Tests.swift"))
            .collect();
        assert!(o.status.success() == failed.is_empty(), "{text}");
        failed
    };
    assert!(failing().is_empty(), "the fixture is green");
    assert!(tm(root, &["record"]).status.success());
    let mutations = [
        ("Sources/Lib/Placement.swift", "{ 2 }\n}", "{ 22 }\n}"),
        ("Sources/Lib/Shared.swift", "public let cents: Int", "public var cents: Int { 9 }"),
        ("Sources/Lib/String+Slug.swift", "lowercased()", "uppercased()"),
        ("Sources/Lib/Int+Describable.swift", "\"n\"", "\"m\""),
        ("Sources/Lib/Operators.swift", "a + b", "a - b"),
    ];
    let mut clock = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    for (path, from, to) in mutations {
        let original = swift_fixture::BASE.iter().find(|(p, _)| *p == path).unwrap().1;
        // `cents` becomes computed, so the memberwise initializer `Cart` uses goes away with it.
        let mut mutated = original.replace(from, to);
        if path.ends_with("Shared.swift") {
            mutated = "public struct Money { public var cents: Int { 9 }\n    public init(cents: Int) {} }\n".to_string();
        }
        stamp(root, path, &mutated, &mut clock);
        let selected = selected(root);
        let failed = failing();
        assert!(!failed.is_empty(), "{path}: the mutation must be observable");
        assert!(failed.is_subset(&selected), "{path}: failed {failed:?} but selected {selected:?}");
        assert!(selected.len() < swift_fixture::TESTS.len(), "{path}: {selected:?}");
        stamp(root, path, original, &mut clock);
    }
}

/// XCTest files are measured by running the built bundle, not by one `swift test` each; Swift Testing files and a
/// bundle that cannot be launched directly still go through `swift test`, and the recordings select the same tests.
#[cfg(target_os = "macos")]
#[test]
fn swift_coverage_launches_the_built_bundle() {
    use std::os::unix::fs::PermissionsExt;
    let real = |tool: &str| std::env::split_paths(&path_env()).map(|d| d.join(tool)).find(|p| p.is_file());
    let (Some(swift), Some(xcrun)) = (real("swift"), real("xcrun")) else {
        common::skip_or_fail("swift", "swift not available");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().join("p");
    write(root, "Package.swift", "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(\n    name: \"sk\",\n    targets: [\n        .target(name: \"Lib\"),\n        .testTarget(name: \"LibTests\", dependencies: [\"Lib\"]),\n    ]\n)\n");
    write(root, "Sources/Lib/A.swift", A);
    write(root, "Sources/Lib/B.swift", B);
    write(root, "Sources/Lib/C.swift", "public func third() -> Int { 3 }\n");
    write(root, "Tests/LibTests/ATests.swift", &xctest("ATests", "XCTAssertEqual(used(1), 6)"));
    write(root, "Tests/LibTests/BTests.swift", &xctest("BTests", "XCTAssertEqual(other(), 7)"));
    write(root, "Tests/LibTests/CTests.swift", "import Testing\n@testable import Lib\n\n@Suite struct CTests {\n    @Test func three() { #expect(third() == 3) }\n}\n");

    // Shims that log each `swift test`, and can break direct launches.
    let bin = tmp.path().join("bin");
    let log = tmp.path().join("log");
    let shim = |name: &str, body: String| {
        write(&bin, name, &format!("#!/bin/sh\n{body}"));
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    shim("swift", format!("[ \"$1\" = test ] && echo \"$@\" >> '{}'\nexec '{}' \"$@\"\n", log.display(), swift.display()));
    shim("xcrun", format!("[ \"$1\" = xctest ] && [ -n \"$BREAK_XCTEST\" ] && exit 1\nexec '{}' \"$@\"\n", xcrun.display()));
    let mut path = vec![bin.clone()];
    path.extend(std::env::split_paths(&path_env()));
    let path = std::env::join_paths(path).unwrap();

    for broken in ["", "1"] {
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(root.join(".trimtest"));
        let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).env("PATH", &path).env("BREAK_XCTEST", broken).arg("--root").arg(root).args(["record", "--coverage"]).output().unwrap();
        assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(String::from_utf8_lossy(&o.stdout).contains("3 measured"), "{}", String::from_utf8_lossy(&o.stdout));
        let launches = std::fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(launches.lines().count(), if broken.is_empty() { 1 } else { 3 }, "{launches}");
        for (file, changed, test) in [
            ("Sources/Lib/A.swift", A.replace("x + limit", "x + limit + 0"), "ATests"),
            ("Sources/Lib/B.swift", "public func other() -> Int { 8 }\n".into(), "BTests"),
            ("Sources/Lib/C.swift", "public func third() -> Int { 4 }\n".into(), "CTests"),
        ] {
            let before = std::fs::read_to_string(root.join(file)).unwrap();
            write(root, file, &changed);
            assert_eq!(selected(root), set(&[&format!("Tests/LibTests/{test}.swift")]), "{file}");
            write(root, file, &before);
        }
    }
}

/// With several test targets, `swift test`'s own report can describe only one bundle. Every executed file must still
/// be recorded, whether the file is measured directly (XCTest) or through `swift test` (Swift Testing).
#[test]
fn swift_coverage_sees_every_test_target() {
    let have = Command::new("swift").arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false);
    if !have {
        common::skip_or_fail("swift", "swift not available");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "Package.swift", "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"two\", targets: [\n .target(name: \"Core\"), .target(name: \"A\", dependencies: [\"Core\"]), .target(name: \"B\", dependencies: [\"Core\"]), .target(name: \"C\", dependencies: [\"Core\"]),\n .testTarget(name: \"ATests\", dependencies: [\"A\"]), .testTarget(name: \"BTests\", dependencies: [\"B\"]), .testTarget(name: \"CTests\", dependencies: [\"C\"]),\n])\n");
    write(root, "Sources/Core/Core.swift", "public func one() -> Int { 1 }\n");
    for m in ["A", "B", "C"] {
        write(root, &format!("Sources/{m}/{m}.swift"), &format!("import Core\npublic func f{m}() -> Int {{ one() }}\n"));
    }
    write(root, "Tests/ATests/ATests.swift", "import XCTest\n@testable import A\nfinal class ATests: XCTestCase { func testIt() { XCTAssertEqual(fA(), 1) } }\n");
    write(root, "Tests/BTests/BTests.swift", "import XCTest\n@testable import B\nfinal class BTests: XCTestCase { func testIt() { XCTAssertEqual(fB(), 1) } }\n");
    write(root, "Tests/CTests/CTests.swift", "import Testing\n@testable import C\n@Suite struct CTests { @Test func it() { #expect(fC() == 1) } }\n");
    let o = tm(root, &["record", "--coverage"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stdout).contains("3 measured"), "{}", String::from_utf8_lossy(&o.stdout));
    for m in ["A", "B", "C"] {
        let file = format!("Sources/{m}/{m}.swift");
        write(root, &file, &format!("import Core\npublic func f{m}() -> Int {{ one() + 1 }}\n"));
        assert_eq!(selected(root), set(&[&format!("Tests/{m}Tests/{m}Tests.swift")]), "{file}");
        write(root, &file, &format!("import Core\npublic func f{m}() -> Int {{ one() }}\n"));
    }
}

/// Recording a test that starts processes does not tie it to another test file, which only a build can run.
#[test]
fn a_recorded_spawning_test_does_not_depend_on_other_test_files() {
    let have = Command::new("swift").arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false);
    if !have {
        common::skip_or_fail("swift", "swift not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    write(
        root,
        "Package.swift",
        "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"sk\", targets: [.target(name: \"Lib\"), .testTarget(name: \"LibTests\", dependencies: [\"Lib\"])])\n",
    );
    write(root, "Sources/Lib/A.swift", "import Foundation\n\npublic func spawner() -> Int {\n    let p = Process()\n    return p.arguments?.count ?? 0\n}\n");
    write(root, "Sources/Lib/B.swift", B);
    write(root, "Tests/LibTests/ATests.swift", &xctest("ATests", "XCTAssertEqual(spawner(), 0)"));
    write(root, "Tests/LibTests/BTests.swift", &xctest("BTests", "XCTAssertEqual(other(), 7)"));
    let o = tm(root, &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("2 measured"), "both test units must be measured:\n{text}");
    let map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join(".trimtest/map.json")).unwrap()).unwrap();
    assert_eq!(map["rec"]["swiftpm"]["Tests/LibTests/ATests.swift"]["unbuilt"], true, "{map}");
    write(root, "Tests/LibTests/BTests.swift", &xctest("BTests", "XCTAssertEqual(other(), 7)\n        XCTAssertTrue(true)"));
    assert_eq!(selected(root), set(&["Tests/LibTests/BTests.swift"]));
    write(root, "Tests/LibTests/BTests.swift", &xctest("BTests", "XCTAssertEqual(other(), 7)"));
    // Library code is not covered by a spawning test just because it spawns: only the tests that use it run.
    write(root, "Sources/Lib/B.swift", "public func other() -> Int { 8 }\n");
    assert_eq!(selected(root), set(&["Tests/LibTests/BTests.swift"]));
}

/// #139: a program a test starts with an empty environment has no `LLVM_PROFILE_FILE`, so it writes
/// `default.profraw` into the package. The recording removes it.
#[test]
fn swift_recording_leaves_no_profile_behind() {
    let have = Command::new("swift").arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false);
    if !have {
        common::skip_or_fail("swift", "swift not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    write(root, "Package.swift", "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(\n    name: \"sp\",\n    targets: [\n        .executableTarget(name: \"tool\"),\n        .testTarget(name: \"LibTests\", dependencies: [\"tool\"]),\n    ]\n)\n");
    write(root, "Sources/tool/main.swift", "print(42)\n");
    write(
        root,
        "Tests/LibTests/SpawnTests.swift",
        r#"import Foundation
import XCTest

final class SpawnTests: XCTestCase {
    func testTool() throws {
        #if os(macOS)
        let dir = Bundle(for: SpawnTests.self).bundleURL.deletingLastPathComponent()
        #else
        let dir = URL(fileURLWithPath: ProcessInfo.processInfo.arguments[0]).deletingLastPathComponent()
        #endif
        let p = Process()
        p.executableURL = dir.appendingPathComponent("tool")
        p.environment = [:]
        try p.run()
        p.waitUntilExit()
        XCTAssertEqual(p.terminationStatus, 0)
    }
}
"#,
    );
    let o = tm(root, &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("1 measured"), "{text}");
    assert!(!root.join("default.profraw").exists(), "left in the package root:\n{text}");
}
