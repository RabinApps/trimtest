//! SwiftPM through the real `swift test` with code coverage. Skips when `swift` is missing: put it on PATH or set
//! `TRIMTEST_SWIFT_BIN=/path/to/swift/usr/bin`.
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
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
