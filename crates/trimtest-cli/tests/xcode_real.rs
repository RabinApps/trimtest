//! Xcode projects through the real `xcodebuild test` with code coverage. Skips when `xcodebuild` or `xcodegen` (which
//! writes the project) is missing, so it runs on a Mac with Xcode only. A macOS app hosts the tests: no simulator needed.
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn ok(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd).args(args).output().map(|o| o.status.success()).unwrap_or(false)
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

fn selected(d: &Path) -> BTreeSet<String> {
    let o = tm(d, &["select", "--paths"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const SPEC: &str = r#"name: Demo
settings:
  base:
    SWIFT_VERSION: 5.0
    CODE_SIGNING_ALLOWED: NO
    MACOSX_DEPLOYMENT_TARGET: "13.0"
    GENERATE_INFOPLIST_FILE: YES
targets:
  Demo:
    type: application
    platform: macOS
    sources: [App]
    settings:
      base:
        PRODUCT_BUNDLE_IDENTIFIER: com.example.demo
  DemoTests:
    type: bundle.unit-test
    platform: macOS
    sources: [Tests]
    dependencies:
      - target: Demo
    settings:
      base:
        PRODUCT_BUNDLE_IDENTIFIER: com.example.demotests
        TEST_HOST: "$(BUILT_PRODUCTS_DIR)/Demo.app/Contents/MacOS/Demo"
        BUNDLE_LOADER: "$(TEST_HOST)"
schemes:
  Demo:
    build:
      targets:
        Demo: all
    test:
      targets: [DemoTests]
      gatherCoverageData: true
"#;

const MAIN: &str = "import AppKit\nlet app = NSApplication.shared\napp.setActivationPolicy(.prohibited)\napp.run()\n";
const CALC: &str = "public struct Calc {\n    public init() {}\n    public func add(_ a: Int, _ b: Int) -> Int { a + b }\n    public func unused(_ a: Int) -> Int { a * 2 }\n}\n";
const CALC_TESTS: &str = "import XCTest\n@testable import Demo\n\nfinal class CalcTests: XCTestCase {\n    func testAdd() { XCTAssertEqual(Calc().add(1, 2), 3) }\n}\n";
const MORE_TESTS: &str = "import XCTest\n\nfinal class MoreTests: XCTestCase {\n    func testNothing() { XCTAssertTrue(true) }\n}\n";

#[test]
fn xcode_recording_with_real_xcodebuild() {
    if !ok("xcodebuild", &["-version"]) || !ok("xcodegen", &["--version"]) {
        common::skip_or_fail("xcodebuild", "xcodebuild or xcodegen not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    write(root, "project.yml", SPEC);
    write(root, "App/main.swift", MAIN);
    write(root, "App/Calc.swift", CALC);
    write(root, "Tests/CalcTests.swift", CALC_TESTS);
    write(root, "Tests/MoreTests.swift", MORE_TESTS);
    let gen = Command::new("xcodegen").arg("generate").current_dir(root).output().unwrap();
    assert!(gen.status.success(), "{}", String::from_utf8_lossy(&gen.stderr));
    let o = tm(root, &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("2 measured"), "both test units must be measured:\n{text}");
    // Both test files are in the one bundle hosted by the app, but only CalcTests executes `Calc`.
    write(root, "App/Calc.swift", &CALC.replace("a + b", "a + b + 0"));
    assert_eq!(selected(root), set(&["Tests/CalcTests.swift"]));
    // Function level: `unused` sits in a file the test ran, but no test calls it.
    write(root, "App/Calc.swift", &CALC.replace("a * 2", "a * 3"));
    assert_eq!(selected(root), set(&[]), "an edit to a function no test executed");
    // The selected test runs through xcodebuild, filtered to its class.
    write(root, "App/Calc.swift", &CALC.replace("a + b", "a + b + 0"));
    let o = tm(root, &["run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("-only-testing:DemoTests/CalcTests") && text.contains("TEST SUCCEEDED"), "{text}");
    assert!(!text.contains("MoreTests testNothing"), "the other test class stays out of the run:\n{text}");
}
