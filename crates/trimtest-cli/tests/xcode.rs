//! Xcode projects: a generated `project.pbxproj` (apps, a framework and hosted unit-test bundles), recorded and edited, with
//! the selected tests asserted exactly. Static tier only, so no Xcode is needed. The real `xcodebuild` is in `xcode_real.rs`.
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

/// A target for the generator: (name, product type, sources, dependencies, test host).
struct T(&'static str, &'static str, Vec<&'static str>, Vec<&'static str>, Option<&'static str>);

/// A `project.pbxproj` in the shape Xcode writes: one file reference and build file per source, a sources phase and a
/// build configuration per target, and a `PBXTargetDependency` per declared dependency.
fn pbxproj(targets: &[T]) -> String {
    let mut objs = String::new();
    let mut children = String::new();
    let mut seen = BTreeSet::new();
    for (i, t) in targets.iter().enumerate() {
        let mut files = String::new();
        for f in &t.2 {
            let h = f.replace(['/', '.'], "_");
            if seen.insert(h.clone()) {
                objs += &format!("FR_{h} = {{isa = PBXFileReference; path = \"{f}\"; sourceTree = SOURCE_ROOT; }};\n");
                children += &format!("FR_{h}, ");
            }
            objs += &format!("BF_{i}_{h} = {{isa = PBXBuildFile; fileRef = FR_{h}; }};\n");
            files += &format!("BF_{i}_{h}, ");
        }
        let mut deps = String::new();
        for d in &t.3 {
            let j = targets.iter().position(|x| x.0 == *d).unwrap();
            objs += &format!("TD_{i}_{j} = {{isa = PBXTargetDependency; target = T_{j}; }};\n");
            deps += &format!("TD_{i}_{j}, ");
        }
        let host = t.4.map(|h| format!("TEST_HOST = \"$(BUILT_PRODUCTS_DIR)/{h}.app/Contents/MacOS/{h}\";")).unwrap_or_default();
        objs += &format!("CFG_{i} = {{isa = XCBuildConfiguration; name = Debug; buildSettings = {{ SDKROOT = macosx; PRODUCT_NAME = \"$(TARGET_NAME)\"; {host} }}; }};\n");
        objs += &format!("CL_{i} = {{isa = XCConfigurationList; buildConfigurations = (CFG_{i}); }};\n");
        objs += &format!("PH_{i} = {{isa = PBXSourcesBuildPhase; files = ({files}); }};\n");
        objs += &format!("T_{i} = {{isa = PBXNativeTarget; name = {}; productType = \"{}\"; buildConfigurationList = CL_{i}; buildPhases = (PH_{i}); dependencies = ({deps}); }};\n", t.0, t.1);
    }
    objs += &format!("MAIN = {{isa = PBXGroup; children = ({children}); sourceTree = \"<group>\"; }};\n");
    objs += &format!("PROJ = {{isa = PBXProject; mainGroup = MAIN; projectDirPath = \"\"; targets = ({}); }};\n", (0..targets.len()).map(|i| format!("T_{i}")).collect::<Vec<_>>().join(", "));
    format!("// !$*UTF8*$!\n{{\n\tarchiveVersion = 1;\n\tobjects = {{\n{objs}\t}};\n\trootObject = PROJ;\n}}\n")
}

const APP: &str = "com.apple.product-type.application";
const FW: &str = "com.apple.product-type.framework";
const UNIT: &str = "com.apple.product-type.bundle.unit-test";

const CORE: &str = "public func core() -> Int { 1 }\n";
const APP_SWIFT: &str = "import Core\npublic func app() -> Int { core() + 1 }\n";
const UTIL_M: &str = "#import \"Util.h\"\nint util(void) { return 3; }\n";
const APP_TESTS: &str = "import XCTest\n@testable import App\nfinal class AppTests: XCTestCase {\n    func testApp() { XCTAssertEqual(app(), 2) }\n}\n";
const CORE_TESTS: &str = "import XCTest\n@testable import Core\nfinal class CoreTests: XCTestCase {\n    func testCore() { XCTAssertEqual(core(), 1) }\n}\n";
const UTIL_TESTS: &str = "#import <XCTest/XCTest.h>\n#import \"Util.h\"\n@interface UtilTests : XCTestCase\n@end\n@implementation UtilTests\n- (void)testUtil { XCTAssertEqual(util(), 3); }\n@end\n";

fn project() -> TempDir {
    let d = tempfile::tempdir().unwrap();
    let targets = [
        T("Core", FW, vec!["Core/Core.swift"], vec![], None),
        T("App", APP, vec!["App/App.swift", "App/Util.m", "App/Util.h"], vec!["Core"], None),
        T("AppTests", UNIT, vec!["AppTests/AppTests.swift", "AppTests/UtilTests.m"], vec!["App"], Some("App")),
        T("CoreTests", UNIT, vec!["CoreTests/CoreTests.swift"], vec!["Core"], None),
    ];
    write(d.path(), "Demo.xcodeproj/project.pbxproj", &pbxproj(&targets));
    for (p, c) in [
        ("Core/Core.swift", CORE),
        ("App/App.swift", APP_SWIFT),
        ("App/Util.m", UTIL_M),
        ("App/Util.h", "int util(void);\n"),
        ("AppTests/AppTests.swift", APP_TESTS),
        ("AppTests/UtilTests.m", UTIL_TESTS),
        ("CoreTests/CoreTests.swift", CORE_TESTS),
        ("Unbuilt/Stale.swift", "public func stale() {}\n"),
        ("Demo.xcodeproj/xcshareddata/xcschemes/Demo.xcscheme", "<Scheme/>"),
        ("App/Info.plist", "<plist/>"),
    ] {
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

const ALL: [&str; 3] = ["AppTests/AppTests.swift", "AppTests/UtilTests.m", "CoreTests/CoreTests.swift"];

#[test]
fn the_project_is_detected_with_its_tests() {
    let d = project();
    let out = bin().arg("--root").arg(d.path()).arg("detect").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("xcode@Demo.xcodeproj") && text.contains("3 tests"), "{text}");
}

#[test]
fn an_edit_reaches_the_tests_of_every_target_that_builds_hosts_or_links_it() {
    let d = project();
    // Core is linked by App, which AppTests hosts: all three test files run against it.
    write(d.path(), "Core/Core.swift", "public func core() -> Int { 2 }\n");
    assert_eq!(selected(&d), set(&ALL));
    write(d.path(), "Core/Core.swift", CORE);
    // App is Core's client, not the other way round.
    write(d.path(), "App/App.swift", &APP_SWIFT.replace("+ 1", "+ 2"));
    assert_eq!(selected(&d), set(&["AppTests/AppTests.swift", "AppTests/UtilTests.m"]));
    write(d.path(), "App/App.swift", APP_SWIFT);
    // An Objective-C source and its header count the same.
    write(d.path(), "App/Util.h", "int util(void);\nint more(void);\n");
    assert_eq!(selected(&d), set(&["AppTests/AppTests.swift", "AppTests/UtilTests.m"]));
}

#[test]
fn edits_that_cannot_change_behaviour_select_nothing() {
    let d = project();
    write(d.path(), "Core/Core.swift", "// a note\npublic func core()  ->  Int {\n    1\n}\n");
    assert_eq!(selected(&d), set(&[]), "comments and formatting are not changes");
    write(d.path(), "Unbuilt/Stale.swift", "public func stale() { print(1) }\n");
    assert_eq!(selected(&d), set(&[]), "a source no target builds cannot reach a test");
}

#[test]
fn a_changed_test_selects_itself() {
    let d = project();
    write(d.path(), "CoreTests/CoreTests.swift", &CORE_TESTS.replace("1)", "1, \"msg\")"));
    assert_eq!(selected(&d), set(&["CoreTests/CoreTests.swift"]));
}

#[test]
fn build_configuration_changes_run_everything() {
    for f in ["Demo.xcodeproj/project.pbxproj", "App/Info.plist", "Demo.xcodeproj/xcshareddata/xcschemes/Demo.xcscheme", "Config/Debug.xcconfig"] {
        let d = project();
        let old = std::fs::read_to_string(d.path().join(f)).unwrap_or_default();
        write(d.path(), f, &format!("{old}\n// changed\n"));
        assert_eq!(selected(&d), set(&ALL), "{f}");
    }
}

#[test]
fn a_runner_prefix_for_xcodebuild_is_a_known_key() {
    let d = project();
    write(d.path(), "trimtest.toml", "[runner]\nxcode = \"arch -arm64\"\n");
    let out = bin().arg("--root").arg(d.path()).arg("check").output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && !err.contains("is not used"), "{err}");
}
