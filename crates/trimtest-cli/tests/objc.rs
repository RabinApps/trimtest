//! Objective-C beside Swift in a SwiftPM package: build a tiny package, record, edit, and assert exactly which tests
//! are selected. Static tier only: no Swift toolchain is needed. The ObjC targets follow SwiftPM's layout
//! (`Sources/<T>/*.m` with public headers in `include/`), and the tests are XCTest classes written in Objective-C.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    d
}

fn selected(d: &TempDir) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--paths"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const PACKAGE: &str = r#"// swift-tools-version:5.9
import PackageDescription
let package = Package(name: "mixed", targets: [
    .target(name: "Core"),
    .target(name: "Feature", dependencies: ["Core"]),
    .target(name: "Lone"),
    .target(name: "SwiftApp", dependencies: ["Core"]),
    .testTarget(name: "FeatureTests", dependencies: ["Feature"]),
    .testTarget(name: "LoneTests", dependencies: ["Lone"]),
    .testTarget(name: "SwiftAppTests", dependencies: ["SwiftApp"]),
])
"#;

const CORE_M: &str = "#import \"Core.h\"\n\nint core(void) { return 1; }\n";
const CORE_H: &str = "#ifndef CORE_H\n#define CORE_H\nint core(void);\n#endif\n";
const FEATURE_M: &str = "#import <Core/Core.h>\n#import \"Feature.h\"\n\nint feature(void) { return core(); }\n";
const FEATURE_TESTS_M: &str = "#import <XCTest/XCTest.h>\n#import <Feature/Feature.h>\n\n@interface FeatureTests : XCTestCase\n@end\n\n@implementation FeatureTests\n- (void)testFeature {\n    XCTAssertEqual(feature(), 1);\n}\n@end\n";
const LONE_TESTS_M: &str =
    "#import <XCTest/XCTest.h>\n#import <Lone/Lone.h>\n\n@interface LoneTests : XCTestCase\n@end\n\n@implementation LoneTests\n- (void)testLone {\n    XCTAssertEqual(lone(), 7);\n}\n@end\n";
const APP_TESTS_SWIFT: &str = "import XCTest\n@testable import SwiftApp\n\nfinal class AppTests: XCTestCase {\n    func testApp() { XCTAssertEqual(app(), 1) }\n}\n";

fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Package.swift", PACKAGE),
        ("Sources/Core/Core.m", CORE_M),
        ("Sources/Core/include/Core.h", CORE_H),
        ("Sources/Feature/Feature.m", FEATURE_M),
        ("Sources/Feature/include/Feature.h", "int feature(void);\n"),
        ("Sources/Lone/Lone.m", "#import \"Lone.h\"\nint lone(void) { return 7; }\n"),
        ("Sources/Lone/include/Lone.h", "int lone(void);\n"),
        ("Sources/SwiftApp/App.swift", "import Core\npublic func app() -> Int { Int(core()) }\n"),
        ("Tests/FeatureTests/FeatureTests.m", FEATURE_TESTS_M),
        ("Tests/LoneTests/LoneTests.m", LONE_TESTS_M),
        ("Tests/SwiftAppTests/AppTests.swift", APP_TESTS_SWIFT),
    ]
}

fn mixed() -> TempDir {
    repo(&files())
}

const FEATURE_TESTS: &str = "Tests/FeatureTests/FeatureTests.m";
const LONE_TESTS: &str = "Tests/LoneTests/LoneTests.m";
const APP_TESTS: &str = "Tests/SwiftAppTests/AppTests.swift";

#[test]
fn objc_unchanged_tree_selects_nothing() {
    assert_eq!(selected(&mixed()), set(&[]));
}

#[test]
fn objc_angle_import_of_another_target_selects_its_dependents() {
    let d = mixed();
    // Feature.m does `#import <Core/Core.h>`; SwiftApp does `import Core`. Lone touches neither.
    write(d.path(), "Sources/Core/Core.m", "#import \"Core.h\"\n\nint core(void) { return 2; }\n");
    assert_eq!(selected(&d), set(&[FEATURE_TESTS, APP_TESTS]));
}

#[test]
fn objc_header_change_selects_dependents_across_languages() {
    let d = mixed();
    write(d.path(), "Sources/Core/include/Core.h", "#ifndef CORE_H\n#define CORE_H\nint core(void);\nint core2(void);\n#endif\n");
    assert_eq!(selected(&d), set(&[FEATURE_TESTS, APP_TESTS]));
}

#[test]
fn objc_at_import_module_is_an_edge() {
    let mut f = files();
    f.retain(|(p, _)| *p != "Sources/Feature/Feature.m");
    f.push(("Sources/Feature/Feature.m", "@import Core;\n#import \"Feature.h\"\n\nint feature(void) { return core(); }\n"));
    let d = repo(&f);
    write(d.path(), "Sources/Core/Core.m", "#import \"Core.h\"\n\nint core(void) { return 3; }\n");
    assert_eq!(selected(&d), set(&[FEATURE_TESTS, APP_TESTS]));
}

#[test]
fn objc_quoted_bare_header_of_a_dependency_is_an_edge() {
    // SwiftPM puts a dependency's public headers on the include path, so `#import "Core.h"` reaches another target.
    let mut f = files();
    f.retain(|(p, _)| *p != "Sources/Feature/Feature.m");
    f.push(("Sources/Feature/Feature.m", "#import \"Core.h\"\n#import \"Feature.h\"\n\nint feature(void) { return core(); }\n"));
    let d = repo(&f);
    write(d.path(), "Sources/Core/include/Core.h", "#ifndef CORE_H\n#define CORE_H\nint core(void);\nint extra(void);\n#endif\n");
    assert_eq!(selected(&d), set(&[FEATURE_TESTS, APP_TESTS]));
}

#[test]
fn objc_an_unrelated_target_stays_unselected() {
    let d = mixed();
    write(d.path(), "Sources/Lone/Lone.m", "#import \"Lone.h\"\nint lone(void) { return 8; }\n");
    assert_eq!(selected(&d), set(&[LONE_TESTS]));
}

#[test]
fn objc_comment_and_format_edits_select_nothing() {
    let d = mixed();
    write(d.path(), "Sources/Core/Core.m", "// The core.\n#import \"Core.h\"\n\n/* block\n   comment */\nint core(void)\n{\n    return 1;   // one\n}\n");
    assert_eq!(selected(&d), set(&[]));
}

#[test]
fn objc_string_and_preprocessor_content_is_not_a_comment() {
    let d = repo(&[
        ("Package.swift", PACKAGE),
        ("Sources/Lone/Lone.m", "#import \"Lone.h\"\nNSString *url(void) { return @\"http://a//b\"; }\n"),
        ("Sources/Lone/include/Lone.h", "int lone(void);\n"),
        ("Tests/LoneTests/LoneTests.m", LONE_TESTS_M),
    ]);
    // `//` inside an @"" literal is data: changing what follows it is a behaviour change.
    write(d.path(), "Sources/Lone/Lone.m", "#import \"Lone.h\"\nNSString *url(void) { return @\"http://a//c\"; }\n");
    assert_eq!(selected(&d), set(&[LONE_TESTS]));
    let d2 = repo(&[
        ("Package.swift", PACKAGE),
        ("Sources/Lone/Lone.m", "#import \"Lone.h\"\n#define LIMIT 5\nint lone(void) { return LIMIT; }\n"),
        ("Sources/Lone/include/Lone.h", "int lone(void);\n"),
        ("Tests/LoneTests/LoneTests.m", LONE_TESTS_M),
    ]);
    write(d2.path(), "Sources/Lone/Lone.m", "#import \"Lone.h\"\n#define LIMIT 6\nint lone(void) { return LIMIT; }\n");
    assert_eq!(selected(&d2), set(&[LONE_TESTS]));
}

#[test]
fn objc_test_file_is_recognised_and_selected_when_it_changes() {
    let d = mixed();
    write(d.path(), FEATURE_TESTS, &FEATURE_TESTS_M.replace("feature(), 1", "feature(), 2"));
    assert_eq!(selected(&d), set(&[FEATURE_TESTS]));
}

#[test]
fn objc_new_test_file_is_selected() {
    let d = mixed();
    write(d.path(), "Tests/LoneTests/MoreTests.m", "#import <XCTest/XCTest.h>\n@interface MoreTests : XCTestCase\n@end\n@implementation MoreTests\n- (void)testMore { XCTAssertTrue(YES); }\n@end\n");
    // Files of one target see each other (as for Swift), so the sibling test comes along; other targets do not.
    assert_eq!(selected(&d), set(&["Tests/LoneTests/MoreTests.m", LONE_TESTS]));
}

#[test]
fn objc_test_with_a_custom_base_class_is_still_a_test() {
    // No `XCTestCase` in the file: it subclasses the project's own base class.
    let mut f = files();
    f.push(("Tests/LoneTests/PayTests.m", "#import \"BaseCase.h\"\n@interface PayTests : BaseCase\n@end\n@implementation PayTests\n- (void)testPay {\n    XCTAssertTrue(YES);\n}\n@end\n"));
    let d = repo(&f);
    write(d.path(), "Tests/LoneTests/PayTests.m", "#import \"BaseCase.h\"\n@interface PayTests : BaseCase\n@end\n@implementation PayTests\n- (void)testPay {\n    XCTAssertFalse(NO);\n}\n@end\n");
    assert_eq!(selected(&d), set(&["Tests/LoneTests/PayTests.m", LONE_TESTS]), "the target's other test comes along, as for Swift");
}

#[test]
fn objc_test_helper_is_not_a_test_but_selects_the_tests_of_its_target() {
    let mut f = files();
    f.push(("Tests/FeatureTests/Helpers.m", "#import <Foundation/Foundation.h>\n@interface Helpers : NSObject\n@end\n@implementation Helpers\n+ (int)seed { return 1; }\n@end\n"));
    let d = repo(&f);
    write(d.path(), "Tests/FeatureTests/Helpers.m", "#import <Foundation/Foundation.h>\n@interface Helpers : NSObject\n@end\n@implementation Helpers\n+ (int)seed { return 2; }\n@end\n");
    assert_eq!(selected(&d), set(&[FEATURE_TESTS]), "the helper is not run itself; the tests that share its target are");
}

#[test]
fn objc_modulemap_change_selects_the_module_users() {
    let mut f = files();
    f.push(("Sources/Core/include/module.modulemap", "module Core {\n  header \"Core.h\"\n  export *\n}\n"));
    let d = repo(&f);
    write(d.path(), "Sources/Core/include/module.modulemap", "module Core {\n  header \"Core.h\"\n  link \"m\"\n  export *\n}\n");
    assert_eq!(selected(&d), set(&[FEATURE_TESTS, APP_TESTS]));
}

#[test]
fn objc_dry_run_filters_by_objective_c_class() {
    let d = mixed();
    write(d.path(), "Sources/Core/Core.m", "#import \"Core.h\"\n\nint core(void) { return 2; }\n");
    let out = bin().arg("--root").arg(d.path()).args(["run", "--dry-run"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("swift test") && text.contains("--filter FeatureTests.FeatureTests"), "{text}");
    assert!(text.contains("--filter SwiftAppTests.AppTests"), "{text}");
    assert!(!text.contains("LoneTests"), "{text}");
}

#[test]
fn objc_unrelated_native_source_next_to_swift_stays_sound() {
    // A `.m` and a `.swift` in one SwiftPM target: either one changing selects the target's tests.
    let d = repo(&[
        (
            "Package.swift",
            "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"m\", targets: [.target(name: \"Mix\"), .testTarget(name: \"MixTests\", dependencies: [\"Mix\"])])\n",
        ),
        ("Sources/Mix/Mix.swift", "public func mix() -> Int { 1 }\n"),
        ("Sources/Mix/legacy.m", "int legacy(void) { return 1; }\n"),
        ("Tests/MixTests/MixTests.swift", "import XCTest\n@testable import Mix\nfinal class MixTests: XCTestCase { func testM() { _ = mix() } }\n"),
    ]);
    write(d.path(), "Sources/Mix/legacy.m", "int legacy(void) { return 2; }\n");
    assert_eq!(selected(&d), set(&["Tests/MixTests/MixTests.swift"]));
}

#[test]
fn objc_joining_a_line_onto_a_define_is_a_change() {
    // Same tokens, different program: the macro now swallows the function that followed it.
    let src = |body: &str| format!("#import \"Lone.h\"\n#define LIMIT 7\n{body}\n");
    let d = repo(&[
        ("Package.swift", PACKAGE),
        ("Sources/Lone/Lone.m", &src("int lone(void) { return LIMIT; }")),
        ("Sources/Lone/include/Lone.h", "int lone(void);\n"),
        ("Tests/LoneTests/LoneTests.m", LONE_TESTS_M),
    ]);
    write(d.path(), "Sources/Lone/Lone.m", "#import \"Lone.h\"\n#define LIMIT 7 int lone(void) { return LIMIT; }\n\n");
    assert_eq!(selected(&d), set(&[LONE_TESTS]));
}
