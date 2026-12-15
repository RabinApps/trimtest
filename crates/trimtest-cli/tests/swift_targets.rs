//! SwiftPM name edges follow `Package.swift`: a file only reaches its own target and the targets it depends on.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

const TARGETS: &str = r#"  .target(name: "Kit"),
  .executableTarget(name: "tool", dependencies: ["Kit"]),
  .executableTarget(name: "app", dependencies: ["Kit"]),
  .testTarget(name: "KitTests", dependencies: ["Kit"]),
  .testTarget(name: "toolTests", dependencies: ["tool"]),
  .testTarget(name: "appTests", dependencies: [.target(name: "app")]),
"#;

const FILES: &[(&str, &str)] = &[
    // `reload` is also the name of a command in `tool`, which `Kit` cannot see.
    ("Sources/Kit/Store.swift", "public struct Store {\n    public init() {}\n    public func get() -> Int { reload() }\n    func reload() -> Int { 1 }\n}\n"),
    ("Sources/tool/Reload.swift", "func reload() -> Int { 2 }\n"),
    ("Sources/app/Main.swift", "import Kit\nfunc appValue() -> Int { Store().get() }\n"),
    ("Tests/KitTests/StoreTests.swift", "import XCTest\n@testable import Kit\nfinal class StoreTests: XCTestCase { func testIt() { _ = Store().get() } }\n"),
    ("Tests/toolTests/ReloadTests.swift", "import XCTest\n@testable import tool\nfinal class ReloadTests: XCTestCase { func testIt() { _ = reload() } }\n"),
    ("Tests/appTests/AppTests.swift", "import XCTest\n@testable import app\nfinal class AppTests: XCTestCase { func testIt() { _ = appValue() } }\n"),
];

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn trimtest(root: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).args(args).current_dir(root).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Record the package (with `extra` files), make one edit, and return the selected test file names.
fn after(targets: &str, extra: &[(&str, &str)], rel: &str, text: &str) -> BTreeSet<String> {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "Package.swift", &format!("// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"p\", targets: [\n{targets}])\n"));
    for (p, s) in FILES.iter().chain(extra) {
        write(d.path(), p, s);
    }
    trimtest(d.path(), &["record"]);
    write(d.path(), rel, text);
    trimtest(d.path(), &["select", "--paths"]).lines().map(|l| l.rsplit('/').next().unwrap().trim_end_matches("Tests.swift").to_string()).collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_dependency_does_not_reach_the_targets_that_depend_on_it() {
    assert_eq!(after(TARGETS, &[], "Sources/tool/Reload.swift", "func reload() -> Int { 3 }\n"), set(&["Reload"]));
}

#[test]
fn a_dependency_change_still_reaches_its_dependents() {
    let edited = FILES[0].1.replace("{ 1 }", "{ 11 }");
    assert_eq!(after(TARGETS, &[], "Sources/Kit/Store.swift", &edited), set(&["Store", "App"]));
}

#[test]
fn dependencies_that_cannot_be_read_restrict_nothing() {
    // `Kit` may depend on anything here, so its use of `reload` may be the one in `tool`.
    let computed = TARGETS.replace(".target(name: \"Kit\")", ".target(name: \"Kit\", dependencies: shared)");
    assert_eq!(after(&computed, &[], "Sources/tool/Reload.swift", "func reload() -> Int { 3 }\n"), set(&["Reload", "Store", "App"]));
}

#[test]
fn a_file_private_declaration_is_not_reachable_by_name() {
    // `ProbeTests` reaches the file by its type, so no module-level fallback hides what `get` links.
    let extra = [
        ("Sources/Kit/Probe.swift", "public struct Probe { public init() {} }\nfileprivate func get() -> Int { 1 }\n"),
        ("Tests/KitTests/ProbeTests.swift", "import XCTest\n@testable import Kit\nfinal class ProbeTests: XCTestCase { func testIt() { _ = Probe() } }\n"),
    ];
    let selected = after(TARGETS, &extra, "Sources/Kit/Probe.swift", "public struct Probe { public init() {} }\nfileprivate func get() -> Int { 2 }\n");
    // Nothing in the file calls it, so no test runs it. `Store` calls a `get` of its own; the file-private one must not
    // link it (the change is still observed: `ProbeTests` names the file).
    assert!(selected.is_empty(), "{selected:?}");
}

#[test]
fn a_member_of_an_extension_is_reached_through_its_own_type() {
    let extra = [
        ("Sources/Kit/Job.swift", "public struct Job { public init() {} }\n"),
        ("Sources/Kit/Job+Run.swift", "extension Job {\n    public func get() -> Int { 1 }\n}\n"),
        ("Tests/KitTests/JobTests.swift", "import XCTest\n@testable import Kit\nfinal class JobTests: XCTestCase { func testIt() { _ = Job().get() } }\n"),
    ];
    // `StoreTests` calls another `get` and never names `Job`.
    assert_eq!(after(TARGETS, &extra, "Sources/Kit/Job+Run.swift", "extension Job {\n    public func get() -> Int { 2 }\n}\n"), set(&["Job"]));
}

#[test]
fn a_literal_class_lookup_does_not_depend_on_everything() {
    let flag = "public let underTest = NSClassFromString(\"XCTestCase\") != nil\n";
    let extra = [("Sources/Kit/Flag.swift", flag), ("Tests/KitTests/FlagTests.swift", "import XCTest\n@testable import Kit\nfinal class FlagTests: XCTestCase { func testIt() { _ = underTest } }\n")];
    assert_eq!(after(TARGETS, &extra, "Sources/tool/Reload.swift", "func reload() -> Int { 3 }\n"), set(&["Reload"]));
}

#[test]
fn a_literal_class_lookup_reaches_that_class_in_any_target() {
    let extra = [
        ("Sources/Kit/Flag.swift", "public let found = NSClassFromString(\"tool.Worker\") != nil\n"),
        ("Sources/tool/Worker.swift", "class Worker {}\n"),
        ("Tests/KitTests/FlagTests.swift", "import XCTest\n@testable import Kit\nfinal class FlagTests: XCTestCase { func testIt() { _ = found } }\n"),
    ];
    assert_eq!(after(TARGETS, &extra, "Sources/tool/Worker.swift", "class Worker { func go() {} }\n"), set(&["Flag"]));
}

#[test]
fn a_script_outside_every_target_links_nothing() {
    // `tool` is not in the script's reach, nor the script in anyone's: it is compiled into no target.
    let extra = [("scripts/icons.swift", "func reload() -> Int { 9 }\n")];
    assert_eq!(after(TARGETS, &extra, "Sources/tool/Reload.swift", "func reload() -> Int { 3 }\n"), set(&["Reload"]));
    assert_eq!(after(TARGETS, &extra, "scripts/icons.swift", "func reload() -> Int { 8 }\n"), set(&[]));
}

#[test]
fn a_script_outside_every_target_links_nothing_when_a_conditional_target_has_no_directory_here() {
    // Kinhin declares `CZlib` under `#if os(Linux)`, so on macOS its directory is absent.
    let targets = format!("{TARGETS}  .target(name: \"Elsewhere\", path: \"Sources/Elsewhere\"),\n");
    // The script calls `reload()` and a Kit test calls the script's `render()`: a bridge only if the script is linked.
    let extra = [
        ("scripts/icons.swift", "func render() -> Int { reload() }\n"),
        ("Tests/KitTests/RenderTests.swift", "import XCTest\n@testable import Kit\nfinal class RenderTests: XCTestCase { func testIt() { _ = render() } }\n"),
    ];
    assert_eq!(after(&targets, &extra, "Sources/tool/Reload.swift", "func reload() -> Int { 3 }\n"), set(&["Reload"]));
}

#[test]
fn a_package_nested_in_the_repository_shares_no_names_with_the_root_package() {
    // `Tests/E2E` has its own `Package.swift` and no `.package(path:)` links it, so its `reload` is not ours.
    let extra = [
        ("Tests/E2E/Package.swift", "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"E2E\", targets: [.target(name: \"E2E\")])\n"),
        ("Tests/E2E/Sources/E2E/Reload.swift", "func reload() -> Int { 9 }\n"),
    ];
    assert_eq!(after(TARGETS, &extra, "Sources/tool/Reload.swift", "func reload() -> Int { 3 }\n"), set(&["Reload"]));
}

#[test]
fn a_nested_package_the_manifest_builds_from_a_path_is_not_set_apart() {
    let extra = [
        ("Tests/E2E/Package.swift", "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"E2E\", targets: [.target(name: \"E2E\")])\n"),
        ("Tests/E2E/Sources/E2E/Reload.swift", "func reload() -> Int { 9 }\n"),
    ];
    let d = tempfile::tempdir().unwrap();
    let manifest = format!("// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"p\", dependencies: [.package(path: \"Tests/E2E\")], targets: [\n{TARGETS}])\n");
    write(d.path(), "Package.swift", &manifest);
    for (p, s) in FILES.iter().chain(extra.iter()) {
        write(d.path(), p, s);
    }
    trimtest(d.path(), &["record"]);
    write(d.path(), "Tests/E2E/Sources/E2E/Reload.swift", "func reload() -> Int { 8 }\n");
    // A path dependency is compiled into this package: an edit inside it runs everything (a full-run trigger).
    assert!(trimtest(d.path(), &["select", "--paths"]).lines().count() > 1);
}

#[test]
fn a_literal_class_lookup_reaches_a_class_by_its_objc_name() {
    for decl in ["@objc(RuntimeWorker) class Worker: NSObject {}", "@objc(RuntimeWorker)\nprivate final class Worker: NSObject {}"] {
        let worker = format!("import Foundation\n{decl}\n");
        let extra = [
            ("Sources/Kit/Flag.swift", "public let found = NSClassFromString(\"RuntimeWorker\") != nil\n"),
            ("Sources/tool/Worker.swift", worker.as_str()),
            ("Tests/KitTests/FlagTests.swift", "import XCTest\n@testable import Kit\nfinal class FlagTests: XCTestCase { func testIt() { _ = found } }\n"),
        ];
        assert_eq!(after(TARGETS, &extra, "Sources/tool/Worker.swift", &format!("{worker}// edited\nlet more = 1\n")), set(&["Flag"]), "{decl}");
    }
}

#[test]
fn a_computed_target_path_restricts_nothing() {
    // `Extra` really lives in `Custom/Extra`; the default folder exists too.
    for path in ["extraPath", "\"Custom/\" + name", "\"\\(root)/Extra\""] {
        let targets = format!("{TARGETS}  .target(name: \"Extra\", path: {path}),\n  .testTarget(name: \"ExtraTests\", dependencies: [\"Extra\"]),\n");
        let extra = [
            ("Sources/Extra/Old.swift", "public let old = 0\n"),
            ("Custom/Extra/Value.swift", "public func extraValue() -> Int { 1 }\n"),
            ("Tests/ExtraTests/ValueTests.swift", "import XCTest\n@testable import Extra\nfinal class ValueTests: XCTestCase { func testIt() { _ = extraValue() } }\n"),
        ];
        let selected = after(&targets, &extra, "Custom/Extra/Value.swift", "public func extraValue() -> Int { 2 }\n");
        assert!(selected.contains("Value"), "{path}: {selected:?}");
    }
}

#[test]
fn a_target_at_the_package_root_is_not_cut_off() {
    for path in [".", "./", "Custom/../Flat"] {
        let (dir, file) = if path.ends_with("Flat") { (path, "Flat/Value.swift") } else { (path, "Value.swift") };
        let targets = format!("{TARGETS}  .target(name: \"Flat\", path: \"{dir}\", sources: [\"Value.swift\"]),\n  .testTarget(name: \"FlatTests\", dependencies: [\"Flat\"]),\n");
        let extra = [
            ("Custom/keep.txt", ""),
            (file, "public func flatValue() -> Int { 1 }\n"),
            ("Tests/FlatTests/ValueTests.swift", "import XCTest\n@testable import Flat\nfinal class ValueTests: XCTestCase { func testIt() { _ = flatValue() } }\n"),
        ];
        let selected = after(&targets, &extra, file, "public func flatValue() -> Int { 2 }\n");
        assert!(selected.contains("Value"), "{path}: {selected:?}");
    }
}

#[test]
fn a_conditional_target_layout_restricts_nothing() {
    // Only one branch is the real layout, and the manifest does not say which.
    let targets = format!("{TARGETS}#if os(macOS)\n  .target(name: \"Extra\", path: \"MacSources/Extra\"),\n#else\n  .target(name: \"Extra\"),\n#endif\n  .testTarget(name: \"ExtraTests\", dependencies: [\"Extra\"]),\n");
    let extra = [
        ("MacSources/Extra/Old.swift", "public let old = 0\n"),
        ("Sources/Extra/Value.swift", "public func extraValue() -> Int { 1 }\n"),
        ("Tests/ExtraTests/ValueTests.swift", "import XCTest\n@testable import Extra\nfinal class ValueTests: XCTestCase { func testIt() { _ = extraValue() } }\n"),
    ];
    let selected = after(&targets, &extra, "Sources/Extra/Value.swift", "public func extraValue() -> Int { 2 }\n");
    assert!(selected.contains("Value"), "{selected:?}");
}

#[test]
fn a_local_dependency_name_is_not_taken_for_the_target_name() {
    // `zedName` is computed, so the target is unknown; the first quoted `name:` is the dependency `Helper`.
    let targets =
        format!("{TARGETS}  .target(name: zedName, dependencies: [.target(name: \"Helper\")]),\n  .target(name: \"Helper\"),\n  .testTarget(name: \"ZedTests\", dependencies: [\"Helper\"]),\n");
    let extra = [
        ("Sources/Zed/Value.swift", "public func zedValue() -> Int { 1 }\n"),
        ("Sources/Helper/Help.swift", "public func help() -> Int { 1 }\n"),
        // A computed runtime lookup elsewhere reaches a test, which would disable the coarse fallback.
        ("Sources/Kit/Flag.swift", "public func find(_ n: String) -> AnyClass? { NSClassFromString(n) }\n"),
        ("Tests/KitTests/FindTests.swift", "import XCTest\n@testable import Kit\nfinal class FindTests: XCTestCase { func testIt() { _ = find(\"x\") } }\n"),
        ("Tests/ZedTests/ValueTests.swift", "import XCTest\n@testable import Zed\nfinal class ValueTests: XCTestCase { func testIt() { _ = zedValue() } }\n"),
    ];
    let selected = after(&targets, &extra, "Sources/Zed/Value.swift", "public func zedValue() -> Int { 2 }\n");
    assert!(selected.contains("Value"), "{selected:?}");
}

#[test]
fn a_literal_class_lookup_reaches_an_objective_c_class() {
    let targets = format!("{TARGETS}  .target(name: \"Legacy\"),\n");
    for imp in [
        "@implementation Worker\n@end\n",
        "@implementation Worker : NSObject\n@end\n",
        "@implementation Worker (More)\n@end\n",
        "__attribute__((objc_runtime_name(\"Worker\")))\n@interface Hidden : NSObject\n@end\n",
    ] {
        let src = format!("#import <Foundation/Foundation.h>\n{imp}");
        let extra = [
            ("Sources/Kit/Flag.swift", "public let found = NSClassFromString(\"Worker\") != nil\n"),
            ("Sources/Legacy/Worker.m", src.as_str()),
            ("Tests/KitTests/FlagTests.swift", "import XCTest\n@testable import Kit\nfinal class FlagTests: XCTestCase { func testIt() { _ = found } }\n"),
        ];
        let selected = after(&targets, &extra, "Sources/Legacy/Worker.m", &format!("{src}int more = 1;\n"));
        assert!(selected.contains("Flag"), "{imp}: {selected:?}");
    }
}

#[test]
fn every_path_of_a_conditional_target_is_searched() {
    // The path read first belongs to a branch that is not the one on disk here.
    let targets = format!("{TARGETS}#if os(macOS)\n  .target(name: \"Extra\", path: \"MacSources/Extra\"),\n  .testTarget(name: \"ExtraTests\", dependencies: [\"Extra\"], path: \"MacTests/Extra\"),\n#else\n  .target(name: \"Extra\", path: \"LinuxSources/Extra\"),\n  .testTarget(name: \"ExtraTests\", dependencies: [\"Extra\"], path: \"LinuxTests/Extra\"),\n#endif\n");
    // Nothing names what changes, so only the module links it to the test.
    let extra = [
        ("MacSources/Extra/Old.swift", "public let old = 0\n"),
        ("LinuxSources/Extra/Hidden.swift", "fileprivate let hidden = 1\n"),
        ("LinuxTests/Extra/ValueTests.swift", "import XCTest\n@testable import Extra\nfinal class ValueTests: XCTestCase { func testIt() {} }\n"),
    ];
    let selected = after(&targets, &extra, "LinuxSources/Extra/Hidden.swift", "fileprivate let hidden = 2\n");
    assert!(selected.contains("Value"), "{selected:?}");
}

/// A `Legacy` Objective-C target and a Swift test that reaches `Worker` only by its runtime name.
fn looked_up_worker(files: &[(&str, &str)], edited: &str) -> BTreeSet<String> {
    let targets = format!("{TARGETS}  .target(name: \"Legacy\"),\n");
    let mut extra = vec![
        ("Sources/Kit/Flag.swift", "public let found = NSClassFromString(\"Worker\") != nil\n"),
        ("Tests/KitTests/FlagTests.swift", "import XCTest\n@testable import Kit\nfinal class FlagTests: XCTestCase { func testIt() { _ = found } }\n"),
    ];
    extra.extend_from_slice(files);
    let src = files.iter().find(|f| f.0 == edited).unwrap().1;
    after(&targets, &extra, edited, &format!("{src}int more = 1;\n"))
}

#[test]
fn a_dotted_objc_runtime_name_is_found() {
    let src = "__attribute__((objc_runtime_name(\"Legacy.Worker\")))\n@interface Hidden : NSObject\n@end\n";
    let selected = looked_up_worker(&[("Sources/Legacy/Hidden.m", src)], "Sources/Legacy/Hidden.m");
    assert!(selected.contains("Flag"), "{selected:?}");
}

#[test]
fn a_class_named_by_a_macro_is_found() {
    let m = "Sources/Legacy/Worker.m";
    let cases: &[&[(&str, &str)]] = &[
        &[(m, "#define IMPL Worker\n@implementation IMPL\n@end\n")],
        &[("Sources/Legacy/Names.h", "#define ImplName Worker\n"), (m, "#import \"Names.h\"\n@implementation ImplName\n@end\n")],
        // Defined by a build setting, so nowhere in the sources.
        &[(m, "@implementation WORKER_CLASS\n@end\n")],
        &[("Sources/Legacy/Make.h", "#define MAKE(n) \\\n  @implementation n \\\n  @end\n"), (m, "#import \"Make.h\"\nMAKE(Worker)\n")],
        &[(m, "__attribute__((objc_runtime_name(ALIAS)))\n@interface Hidden : NSObject\n@end\n")],
    ];
    for files in cases {
        let selected = looked_up_worker(files, m);
        assert!(selected.contains("Flag"), "{files:?}: {selected:?}");
    }
}

#[test]
fn a_mixed_case_class_named_by_a_build_setting_is_found() {
    // `-DWorkerImpl=Worker` or an xcconfig makes this the class `Worker`; no source file says so.
    let m = "Sources/Legacy/Worker.m";
    for name in ["WorkerImpl", "Prefix_Worker", "Impl"] {
        let selected = looked_up_worker(&[(m, &format!("@implementation {name}\n@end\n"))], m);
        assert!(selected.contains("Flag"), "{name}: {selected:?}");
    }
}

#[test]
fn a_c_file_with_no_class_is_not_reached_by_a_runtime_name() {
    let selected = looked_up_worker(&[("Sources/Legacy/Util.c", "#define LIMIT 3\nint limit(void) { return LIMIT; }\n")], "Sources/Legacy/Util.c");
    assert!(!selected.contains("Flag"), "{selected:?}");
}

#[test]
fn an_objc_file_whose_class_no_scanner_can_read_is_still_found() {
    let m = "Sources/Legacy/Worker.m";
    let cases: &[(&str, &[(&str, &str)])] = &[
        // A C++ raw string hides the `@implementation` from a comment scanner.
        ("Sources/Legacy/Worker.mm", &[("Sources/Legacy/Worker.mm", "const char *s = R\"(\" /*)\";\n@implementation /* note */ Worker\n@end\n")]),
        // `IMPL` is written by a build setting as `@implementation Worker`.
        (m, &[(m, "IMPL\n- (void)run {}\n@end\n")]),
        // The macro lives in a header outside every target.
        (m, &[(m, "#import \"../../Make.h\"\nMAKE_WORKER\n")]),
    ];
    for (edited, files) in cases {
        let selected = looked_up_worker(files, edited);
        assert!(selected.contains("Flag"), "{files:?}: {selected:?}");
    }
}

#[test]
fn a_lookup_reaches_an_objc_extension_of_the_class() {
    let extra = [
        ("Sources/Kit/Worker.swift", "@objc(Worker) public class Worker: NSObject {}\n"),
        ("Sources/Kit/WorkerExt.swift", "public extension Worker { @objc func doWork() {} }\n"),
        ("Sources/Kit/Flag.swift", "public let found = NSClassFromString(\"Worker\") != nil\n"),
        ("Tests/KitTests/FlagTests.swift", "import XCTest\n@testable import Kit\nfinal class FlagTests: XCTestCase { func testIt() { _ = found } }\n"),
    ];
    let selected = after(TARGETS, &extra, "Sources/Kit/WorkerExt.swift", "public extension Worker { @objc func doWork() { _ = 1 } }\n");
    assert!(selected.contains("Flag"), "{selected:?}");
}

#[test]
fn a_target_with_a_leading_comment_keeps_its_test_files() {
    let targets = format!("{TARGETS}  .target(name: \"Extra\"),\n  .testTarget(/* tests */ name: \"ExtraTests\", dependencies: [\"Extra\"]),\n");
    let extra = [
        ("Sources/Extra/Value.swift", "public func extraValue() -> Int { 1 }\n"),
        ("Tests/ExtraTests/ValueTests.swift", "import XCTest\n@testable import Extra\nfinal class ValueTests: XCTestCase { func testIt() { _ = extraValue() } }\n"),
    ];
    let selected = after(&targets, &extra, "Sources/Extra/Value.swift", "public func extraValue() -> Int { 2 }\n");
    assert!(selected.contains("Value"), "{selected:?}");
}

#[test]
fn a_path_set_after_the_declaration_restricts_nothing() {
    let manifest = format!("{TARGETS}  .target(name: \"Extra\"),\n  .testTarget(name: \"ExtraTests\", dependencies: [\"Extra\"]),\n]\n)\nfor t in package.targets where t.name == \"Extra\" {{ t.path = \"Custom/Extra\" }}\nlet unused = [\n");
    let extra = [
        ("Sources/Extra/Old.swift", "public let old = 0\n"),
        ("Custom/Extra/Value.swift", "public func extraValue() -> Int { 1 }\n"),
        ("Tests/ExtraTests/ValueTests.swift", "import XCTest\n@testable import Extra\nfinal class ValueTests: XCTestCase { func testIt() { _ = extraValue() } }\n"),
    ];
    let selected = after(&manifest, &extra, "Custom/Extra/Value.swift", "public func extraValue() -> Int { 2 }\n");
    assert!(selected.contains("Value"), "{selected:?}");
}
