//! SwiftPM selection follows declarations and references, not whole modules. Static: no Swift toolchain needed.

#[path = "common/swift_fixture.rs"]
mod swift_fixture;

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use swift_fixture::{case, BASE, PKG, TESTS};

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn trimtest(root: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).args(args).current_dir(root).output().unwrap();
    assert!(o.status.code() != Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn selected(root: &Path, extra: &[&str]) -> BTreeSet<String> {
    let mut args = vec!["select", "--paths"];
    args.extend(extra);
    trimtest(root, &args).lines().map(|l| l.trim_start_matches("Tests/LibTests/").trim_end_matches("Tests.swift").to_string()).collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn project() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "Package.swift", PKG);
    for (p, s) in BASE {
        write(d.path(), p, s);
    }
    for (n, body) in TESTS {
        write(d.path(), &format!("Tests/LibTests/{n}Tests.swift"), &case(n, body));
    }
    trimtest(d.path(), &["record"]);
    d
}

/// Apply one edit to a recorded project and return what is selected.
fn after(rel: &str, text: &str) -> BTreeSet<String> {
    let d = project();
    write(d.path(), rel, text);
    selected(d.path(), &[])
}

fn edited(rel: &str, from: &str, to: &str) -> BTreeSet<String> {
    let src = BASE.iter().find(|(p, _)| *p == rel).unwrap().1;
    assert!(src.contains(from));
    after(rel, &src.replace(from, to))
}

#[test]
fn a_type_change_selects_only_the_tests_that_reach_it() {
    assert_eq!(edited("Sources/Lib/Placement.swift", "{ 2 }\n}", "{ 22 }\n}"), set(&["Placement"]));
    assert_eq!(edited("Sources/Lib/Client.swift", "public func run", "public func extra() {}\n    public func run"), set(&["Client"]));
}

#[test]
fn a_hub_type_reaches_everything_built_on_it() {
    assert_eq!(edited("Sources/Lib/Shared.swift", "Int }", "Int; public var d: Int { 0 } }"), set(&["Cart"]));
    assert_eq!(edited("Sources/Lib/Scheduler.swift", "{ 1 }\n}", "{ 11 }\n}"), set(&["Scheduler"]));
}

#[test]
fn extensions_are_reached_by_the_type_the_member_or_the_protocol() {
    assert_eq!(edited("Sources/Lib/Scheduler+Extras.swift", "4", "5"), set(&["Scheduler"]));
    assert_eq!(edited("Sources/Lib/String+Slug.swift", "lowercased()", "uppercased()"), set(&["Slug"]));
    assert_eq!(edited("Sources/Lib/Int+Describable.swift", "\"n\"", "\"m\""), set(&["Describe"]));
    assert_eq!(edited("Sources/Lib/Operators.swift", "a + b", "a - b"), set(&["Operator"]));
}

#[test]
fn test_files_do_not_depend_on_each_other() {
    assert_eq!(after("Tests/LibTests/CartTests.swift", &case("Cart", "XCTAssertTrue(true)")), set(&["Cart"]));
    assert_eq!(after("Tests/LibTests/NewTests.swift", &case("New", "XCTAssertTrue(true)")), set(&["New"]));
}

#[test]
fn a_test_helper_reaches_only_its_users() {
    let d = project();
    write(d.path(), "Tests/LibTests/Helpers.swift", "import XCTest\nextension XCTestCase { func fixtureValue() -> Int { 1 } }\n");
    write(d.path(), "Tests/LibTests/CartTests.swift", &case("Cart", "XCTAssertEqual(fixtureValue(), 1)"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Tests/LibTests/Helpers.swift", "import XCTest\nextension XCTestCase { func fixtureValue() -> Int { 2 } }\n");
    assert_eq!(selected(d.path(), &[]), set(&["Cart", "Helpers.swift"]));
}

#[test]
fn a_test_target_that_depends_on_another_sees_its_helpers() {
    let d = project();
    write(d.path(), "Package.swift", &PKG.replace("\n])", "\n  .testTarget(name: \"MoreTests\", dependencies: [\"LibTests\"]),\n])"));
    write(d.path(), "Tests/LibTests/Support.swift", "public func sharedValue() -> Int { 1 }\n");
    write(d.path(), "Tests/MoreTests/UsesTests.swift", &case("Uses", "_ = sharedValue()"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Tests/LibTests/Support.swift", "public func sharedValue() -> Int { 2 }\n");
    assert!(trimtest(d.path(), &["select", "--paths"]).contains("Tests/MoreTests/UsesTests.swift"));
}

#[test]
fn a_source_no_test_names_falls_back_to_the_module() {
    let all: Vec<&str> = TESTS.iter().map(|(n, _)| *n).collect();
    assert_eq!(edited("Sources/Lib/Orphan.swift", "{ 1 }", "{ 2 }"), set(&all));
}

/// A spawning test is seeded into every changed file's walk. That is not a name reference, so it must not stop
/// the module fallback from selecting the tests that import the module.
#[test]
fn a_spawning_test_does_not_replace_the_module_fallback() {
    let got = with_extra(&[], ("Spawn", "_ = Process()"), ("Sources/Lib/Orphan.swift", "public struct Orphan { public func x() -> Int { 2 } }\n"));
    let mut all: BTreeSet<String> = TESTS.iter().map(|(n, _)| n.to_string()).collect();
    all.insert("Spawn".into());
    assert_eq!(got, all);
}

const ORPHAN_EDIT: (&str, &str) = ("Sources/Lib/Orphan.swift", "public struct Orphan { public func x() -> Int { 2 } }\n");
const DYNAMIC: (&str, &str) = ("Dyn", "let n = \"x\"; _ = NSClassFromString(n)");

/// A computed lookup links its test to every file. That is a guess, not a name reference.
#[test]
fn a_dynamic_lookup_does_not_replace_the_module_fallback() {
    let mut all: BTreeSet<String> = TESTS.iter().map(|(n, _)| n.to_string()).collect();
    all.insert("Dyn".into());
    assert_eq!(with_extra(&[], DYNAMIC, ORPHAN_EDIT), all);
}

/// A literal lookup may reach any Objective-C class (its name can come from a build setting). That is a guess too.
#[test]
fn a_literal_lookup_does_not_replace_the_module_fallback_for_objective_c() {
    let d = tempfile::tempdir().unwrap();
    let pkg = "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"p\", targets: [\n  .target(name: \"Objc\"),\n  .target(name: \"App\", dependencies: [\"Objc\"]),\n  .testTarget(name: \"AppTests\", dependencies: [\"App\"]),\n  .testTarget(name: \"OtherTests\"),\n])\n";
    let worker = "@implementation Worker\n- (int)run { return 1; }\n@end\n";
    write(d.path(), "Package.swift", pkg);
    write(d.path(), "Sources/Objc/Worker.m", worker);
    write(d.path(), "Sources/App/App.swift", "import Objc\npublic struct Screen {}\n");
    write(d.path(), "Tests/AppTests/AppTests.swift", "import XCTest\n@testable import App\nfinal class AppTests: XCTestCase { func testIt() {} }\n");
    write(d.path(), "Tests/OtherTests/LookupTests.swift", "import XCTest\nfinal class LookupTests: XCTestCase { func testIt() { _ = NSClassFromString(\"Elsewhere\") } }\n");
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Objc/Worker.m", &worker.replace("return 1", "return 2"));
    assert_eq!(selected(d.path(), &[]), set(&["Tests/AppTests/App", "Tests/OtherTests/Lookup"]));
}

/// The fallback adds tests; it must not turn a change that ran everything (recordings ruled out every linked
/// test, so it is unobserved) into one that runs only the module's tests.
#[test]
fn the_module_fallback_does_not_stop_a_strict_full_run() {
    let d = project();
    write(d.path(), "trimtest.toml", "on_unobserved = \"full\"\n");
    write(d.path(), "Package.swift", &PKG.replace("\n])", "\n  .testTarget(name: \"OtherTests\"),\n])"));
    write(d.path(), "Tests/LibTests/DynTests.swift", &case(DYNAMIC.0, DYNAMIC.1));
    write(d.path(), "Tests/OtherTests/ApartTests.swift", "import XCTest\nfinal class ApartTests: XCTestCase { func testIt() {} }\n");
    trimtest(d.path(), &["record"]);
    let p = d.path().join(".trimtest/map.json");
    let mut map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let test = "Tests/LibTests/DynTests.swift";
    let fp = map["cache"]["swiftpm"][test]["fp"].as_str().unwrap().to_string();
    map["rec"] = serde_json::json!({ "swiftpm": { test: { "fp": fp, "files": [test] } } });
    std::fs::write(&p, map.to_string()).unwrap();
    write(d.path(), ORPHAN_EDIT.0, ORPHAN_EDIT.1);
    assert!(selected(d.path(), &[]).contains("Tests/OtherTests/Apart"), "a test that names and imports nothing runs only in a full run");
}

#[test]
fn unparsable_and_conditional_files_are_still_reached_by_name() {
    let broken = "public struct Placement {\n    public func run() -> Int { 2 }\n    ((\n}\n";
    assert!(after("Sources/Lib/Placement.swift", broken).contains("Placement"));
    let conditional = "#if DEBUG\npublic struct Placement {\n    public func run() -> Int { 2 }\n}\n#endif\n";
    assert_eq!(after("Sources/Lib/Placement.swift", conditional), set(&["Placement"]));
}

const CONDITIONAL_LIB: &str = "#if DEBUG\npublic func active() -> Int { 1 }\n#else\npublic func active() -> Int { 2 }\n#endif\n";

fn conditional_project() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "Package.swift", PKG);
    write(d.path(), "Sources/Lib/Cond.swift", CONDITIONAL_LIB);
    write(d.path(), "Sources/Lib/Plain.swift", "public func plain() -> Int { 0 }\n");
    for (name, body) in [("Active", "_ = active()"), ("OtherActive", "_ = active()"), ("Plain", "_ = plain()")] {
        write(d.path(), &format!("Tests/LibTests/{name}Tests.swift"), &case(name, body));
    }
    trimtest(d.path(), &["record"]);
    d
}

/// Simulate the coverage data for a test: the files it ran and the function keys it executed in them.
fn inject_swift_condition_rec(d: &Path, test: &str, files: &[&str], exec: serde_json::Value) {
    let p = d.join(".trimtest/map.json");
    let mut map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let fp = map["cache"]["swiftpm"][test]["fp"].as_str().unwrap().to_string();
    let mut rec = map["rec"].as_object().cloned().unwrap_or_default();
    let mut by_adapter = rec.remove("swiftpm").and_then(|v| v.as_object().cloned()).unwrap_or_default();
    by_adapter.insert(test.to_string(), serde_json::json!({ "fp": fp, "files": files, "exec": exec }));
    rec.insert("swiftpm".into(), by_adapter.into());
    map["rec"] = rec.into();
    std::fs::write(&p, map.to_string()).unwrap();
}

#[test]
fn a_conditional_declaration_is_still_reached_by_name_without_a_recording() {
    let d = conditional_project();
    write(d.path(), "Sources/Lib/Cond.swift", &CONDITIONAL_LIB.replace("{ 1 }", "{ 9 }"));
    assert_eq!(selected(d.path(), &[]), set(&["Active", "OtherActive"]));
}

#[test]
fn a_recorded_edit_inside_a_conditional_selects_only_its_executed_branch() {
    let d = conditional_project();
    let lib = "Sources/Lib/Cond.swift";
    for name in ["Active", "OtherActive"] {
        let test = format!("Tests/LibTests/{name}Tests.swift");
        inject_swift_condition_rec(d.path(), &test, &[lib, &test], serde_json::json!({ lib: ["if#1.b0.active"] }));
    }
    inject_swift_condition_rec(
        d.path(),
        "Tests/LibTests/PlainTests.swift",
        &["Sources/Lib/Plain.swift", "Tests/LibTests/PlainTests.swift"],
        serde_json::json!({ "Sources/Lib/Plain.swift": ["plain"] }),
    );

    write(d.path(), lib, &CONDITIONAL_LIB.replace("{ 1 }", "{ 9 }"));
    assert_eq!(selected(d.path(), &[]), set(&["Active", "OtherActive"]), "active branch body");
    write(d.path(), lib, &CONDITIONAL_LIB.replace("{ 2 }", "{ 9 }"));
    assert_eq!(selected(d.path(), &[]), set(&[]), "inactive branch body");
    write(d.path(), lib, &CONDITIONAL_LIB.replace("#if DEBUG", "#if RELEASE"));
    assert_eq!(selected(d.path(), &[]), set(&["Active", "OtherActive"]), "condition change is whole-file");
    write(d.path(), lib, &CONDITIONAL_LIB.replace("#else", "#elseif OTHER"));
    assert_eq!(selected(d.path(), &[]), set(&["Active", "OtherActive"]), "branch structure change is whole-file");
}

#[test]
fn a_removed_declaration_keeps_its_users_against_a_git_base() {
    let d = project();
    let git =
        |a: &[&str]| assert!(Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(a).current_dir(d.path()).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A", "--", "Package.swift", "Sources", "Tests"]);
    git(&["commit", "-qm", "base"]);
    // The extension member disappears; nothing in the new tree declares `slug` any more.
    write(d.path(), "Sources/Lib/String+Slug.swift", "extension String {\n    public var other: String { self }\n}\n");
    assert_eq!(selected(d.path(), &["--base", "HEAD"]), set(&["Slug"]));
}

#[test]
fn run_filters_name_every_suite_in_a_file() {
    let d = project();
    write(d.path(), "Tests/LibTests/FreeTests.swift", "import Testing\nstruct Fake {}\n@Test func free() { _ = Scheduler() }\n");
    write(d.path(), "Tests/LibTests/EnumTests.swift", "import Testing\nstruct Fake2 {}\n@Suite enum EnumSuite { @Test static func a() { _ = Scheduler() } }\n");
    let out = trimtest(d.path(), &["run", "--dry-run"]);
    assert!(out.contains("--filter LibTests.EnumSuite"), "{out}");
    assert!(out.contains("--filter LibTests. ") || out.trim_end().ends_with("--filter LibTests.") || out.contains("--filter LibTests.\n"), "a top-level @Test needs the whole target: {out}");
}

#[test]
fn a_full_selection_runs_one_plain_command() {
    let d = project();
    for (n, _) in TESTS {
        write(d.path(), &format!("Tests/LibTests/{n}Tests.swift"), &case(n, "XCTAssertTrue(true)"));
    }
    let out = trimtest(d.path(), &["run", "--dry-run"]);
    assert!(out.contains("$ (cd .) swift test\n") && !out.contains("--filter"), "{out}");
}

#[test]
fn the_swift_runner_can_be_configured() {
    let d = project();
    write(d.path(), "trimtest.toml", "[runner]\nswift = \"swift test --build-system swiftbuild --parallel\"\n");
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Placement.swift", "public struct Placement { public func run() -> Int { 9 } }\n");
    let out = trimtest(d.path(), &["run", "--dry-run"]);
    assert!(out.contains("swift test --build-system swiftbuild --parallel --filter LibTests.PlacementTests"), "{out}");
}

#[test]
fn explain_hubs_ranks_changed_files_and_names_the_chain() {
    let d = project();
    write(d.path(), "Sources/Lib/Shared.swift", "public struct Money { public let cents: Int; public var z: Int { 0 } }\n");
    write(d.path(), "Sources/Lib/Orphan.swift", "public struct Orphan {}\n");
    trimtest(d.path(), &["select"]);
    let v: serde_json::Value = serde_json::from_str(&trimtest(d.path(), &["explain", "--hubs", "--json"])).unwrap();
    assert_eq!(v["hubs"][0]["file"], "Sources/Lib/Orphan.swift", "{v}");
    assert_eq!(v["hubs"][1]["file"], "Sources/Lib/Shared.swift", "{v}");
    let chain = v["hubs"][1]["chain"].to_string();
    // The test reads `cents`, which the changed type declares: that is the link, and the file that hands the value over is not needed.
    assert!(chain.contains("cents") && chain.contains("Cart"), "{chain}");
}

#[test]
fn init_suggests_ignoring_samples_without_doing_it() {
    let d = project();
    write(d.path(), "examples/demo/go.mod", "module demo\n");
    write(d.path(), "examples/demo/x_test.go", "package demo\n");
    let out = trimtest(d.path(), &["init"]);
    assert!(out.contains("examples/**"), "{out}");
    let cfg = std::fs::read_to_string(d.path().join("trimtest.toml")).unwrap();
    assert!(!cfg.lines().any(|l| l.starts_with("ignore")), "{cfg}");
}

/// Record the project plus `files` and one test, apply `edit`, and return what is selected.
fn with_extra(files: &[(&str, &str)], test: (&str, &str), edit: (&str, &str)) -> BTreeSet<String> {
    let d = project();
    for (p, s) in files {
        write(d.path(), p, s);
    }
    write(d.path(), &format!("Tests/LibTests/{}Tests.swift", test.0), &case(test.0, test.1));
    trimtest(d.path(), &["record"]);
    write(d.path(), edit.0, edit.1);
    selected(d.path(), &[])
}

#[test]
fn prefix_and_postfix_operator_uses_are_references() {
    let ops = "public prefix func - (v: Placement) -> Placement { v }\npublic postfix func ++ (v: Int) -> Int { v + 1 }\n";
    for (name, body) in [("Negate", "_ = -value"), ("Bump", "_ = 1++")] {
        let got = with_extra(&[("Sources/Lib/Unary.swift", ops)], (name, body), ("Sources/Lib/Unary.swift", &ops.replace("v + 1", "v + 2")));
        assert_eq!(got, set(&[name]));
    }
}

#[test]
fn an_unparsable_file_declares_its_operator_functions() {
    for gap in [" ", "\t", "\n    "] {
        unparsable_operator_is_reached(gap);
    }
}

fn unparsable_operator_is_reached(gap: &str) {
    // `Tagged` is named, so the file is reached and the module-level fallback does not hide a missing operator.
    let broken = &format!("public struct Tagged {{}}\npublic func{gap}<~> (a: Int, b: Int) -> Int {{ a }}\n((\n");
    let d = project();
    write(d.path(), "Sources/Lib/Broken.swift", broken);
    write(d.path(), "Tests/LibTests/TaggedTests.swift", &case("Tagged", "_ = Tagged()"));
    write(d.path(), "Tests/LibTests/TildeTests.swift", &case("Tilde", "_ = 1 <~> 2"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Broken.swift", &broken.replace("{ a }", "{ b }"));
    assert!(selected(d.path(), &[]).contains("Tilde"));
}

#[test]
fn a_removed_operator_keeps_its_users_against_a_git_base() {
    let d = project();
    write(d.path(), "Sources/Lib/Plus.swift", "infix operator +++\n");
    write(d.path(), "Sources/Lib/String+Plus.swift", "extension String {\n    public static func +++ (a: String, b: String) -> String { a }\n    public var other: String { self }\n}\n");
    write(d.path(), "Tests/LibTests/PlusTests.swift", &case("Plus", "_ = \"a\" +++ \"b\""));
    // Someone still names the file, so the module-level fallback does not come to the rescue.
    write(d.path(), "Tests/LibTests/OtherTests.swift", &case("Other", "_ = \"a\".other"));
    let git =
        |a: &[&str]| assert!(Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(a).current_dir(d.path()).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A", "--", "Package.swift", "Sources", "Tests"]);
    git(&["commit", "-qm", "base"]);
    write(d.path(), "Sources/Lib/String+Plus.swift", "extension String {\n    public var other: String { self }\n}\n");
    assert!(selected(d.path(), &["--base", "HEAD"]).contains("Plus"));
}

#[test]
fn init_extends_an_existing_ignore_list() {
    let d = project();
    write(d.path(), "trimtest.toml", "ignore = [\"vendor/**\"]\n");
    write(d.path(), "examples/demo/go.mod", "module demo\n");
    let out = trimtest(d.path(), &["init"]);
    assert!(out.contains("add \"examples/**\" to the `ignore` list") && !out.contains("ignore = ["), "{out}");

    // An empty list is still a key: a second assignment would be a duplicate.
    write(d.path(), "trimtest.toml", "ignore = []\n");
    let out = trimtest(d.path(), &["init"]);
    assert!(out.contains("add \"examples/**\" to the `ignore` list") && !out.contains("ignore = ["), "{out}");
}

#[test]
fn explain_hubs_names_the_file_that_was_read_not_its_reader() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "go.mod", "module demo\n\ngo 1.22\n");
    write(d.path(), "conf/load.go", "package conf\n\nimport _ \"embed\"\n\n//go:embed data.json\nvar Data string\n");
    write(d.path(), "conf/data.json", "{}\n");
    write(d.path(), "app/app_test.go", "package app\n\nimport (\n\t\"testing\"\n\t\"demo/conf\"\n)\n\nfunc TestA(t *testing.T) { _ = conf.Data }\n");
    trimtest(d.path(), &["record"]);
    write(d.path(), "conf/data.json", "{\"a\":1}\n");
    trimtest(d.path(), &["select"]);
    let v: serde_json::Value = serde_json::from_str(&trimtest(d.path(), &["explain", "--hubs", "--json"])).unwrap();
    assert_eq!(v["hubs"][0]["file"], "conf/data.json", "{v}");
    assert_eq!(v["hubs"][0]["chain"][0]["file"], "conf/data.json", "{v}");
}

// Declaration-level reach: an edit reaches the tests that use the changed declaration, through a chain of real uses,
// not every file that names a type of the same file (issue 106).

const MATCHER: &str = "public struct Matcher {\n    public init() {}\n    public func matches() -> Int { 1 }\n    public func other() -> Int { 2 }\n}\n";

fn matcher_project(edit: &str, to: &str) -> BTreeSet<String> {
    let extra = [
        ("Sources/Lib/Matcher.swift", MATCHER),
        ("Sources/Lib/Mid.swift", "public struct Mid { public init() {}\n    public func use() -> Int { Matcher().matches() }\n    public func unrelated() -> Int { 5 }\n}\n"),
    ];
    let d = project();
    for (p, s) in extra {
        write(d.path(), p, s);
    }
    write(d.path(), "Tests/LibTests/CallsMatchesTests.swift", &case("CallsMatches", "_ = Matcher().matches()"));
    write(d.path(), "Tests/LibTests/CallsOtherTests.swift", &case("CallsOther", "_ = Matcher().other()"));
    write(d.path(), "Tests/LibTests/ThroughMidTests.swift", &case("ThroughMid", "_ = Mid().use()"));
    write(d.path(), "Tests/LibTests/MidOnlyTests.swift", &case("MidOnly", "_ = Mid().unrelated()"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Matcher.swift", &MATCHER.replace(edit, to));
    selected(d.path(), &[])
}

#[test]
fn a_member_edit_selects_only_the_tests_that_use_that_member() {
    assert_eq!(matcher_project("{ 1 }", "{ 11 }"), set(&["CallsMatches", "ThroughMid"]));
    assert_eq!(matcher_project("{ 2 }", "{ 22 }"), set(&["CallsOther"]));
}

#[test]
fn an_unreferenced_new_private_declaration_selects_no_test_but_is_still_observed() {
    let probe = format!("{MATCHER}\nfileprivate let probe = 1\n");
    let d = project();
    write(d.path(), "trimtest.toml", "on_unobserved = \"full\"\n");
    write(d.path(), "Sources/Lib/Matcher.swift", MATCHER);
    write(d.path(), "Tests/LibTests/CallsMatchesTests.swift", &case("CallsMatches", "_ = Matcher().matches()"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Matcher.swift", &probe);
    assert_eq!(selected(d.path(), &[]), set(&[]), "a global nothing names cannot change a test");
}

#[test]
fn a_type_header_edit_reaches_whoever_names_the_type_and_its_members() {
    let edit = |to: &str| matcher_project("public init() {}", to);
    // A stored property with a default changes every value of the type.
    assert_eq!(edit("public init() {}\n    public var extra = 3"), set(&["CallsMatches", "CallsOther", "ThroughMid"]));
}

#[test]
fn a_witness_nothing_calls_by_name_reaches_every_user_of_the_type() {
    let d = project();
    write(d.path(), "Sources/Lib/Label.swift", "public struct Label: CustomStringConvertible {\n    public init() {}\n    public var description: String { \"a\" }\n}\n");
    write(d.path(), "Tests/LibTests/PrintsTests.swift", &case("Prints", "print(\"\\(Label())\")"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Label.swift", "public struct Label: CustomStringConvertible {\n    public init() {}\n    public var description: String { \"b\" }\n}\n");
    assert!(selected(d.path(), &[]).contains("Prints"));
}

#[test]
fn a_library_edit_is_not_pulled_into_every_test_that_reaches_a_process_spawning_file() {
    let d = project();
    write(d.path(), "Sources/Lib/Spawner.swift", "import Foundation\npublic func spawner() -> Int {\n    let p = Process()\n    return p.arguments?.count ?? 0\n}\n");
    write(d.path(), "Sources/Lib/Quiet.swift", "public func quiet() -> Int { 1 }\n");
    write(d.path(), "Tests/LibTests/SpawnsTests.swift", &case("Spawns", "_ = spawner()"));
    write(d.path(), "Tests/LibTests/QuietUserTests.swift", &case("QuietUser", "_ = quiet()"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Quiet.swift", "public func quiet() -> Int { 2 }\n");
    // The test that starts processes does not use `quiet`: a library edit reaches it only by name.
    assert_eq!(selected(d.path(), &[]), set(&["QuietUser"]));
}

#[test]
fn a_selection_made_of_name_links_alone_says_so_when_it_is_nearly_everything() {
    let d = project();
    write(d.path(), "Sources/Lib/Hub.swift", "public func hub() -> Int { 1 }\n");
    for i in 0..40 {
        write(d.path(), &format!("Tests/LibTests/Uses{i}Tests.swift"), &case(&format!("Uses{i}"), "_ = hub()"));
    }
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Hub.swift", "public func hub() -> Int { 2 }\n");
    let out = trimtest(d.path(), &["select"]);
    assert!(out.contains("by name links alone") && out.contains("record --coverage"), "{out}");
    // A small selection says nothing.
    write(d.path(), "Sources/Lib/Hub.swift", "public func hub() -> Int { 1 }\n");
    write(d.path(), "Sources/Lib/Placement.swift", &std::fs::read_to_string(d.path().join("Sources/Lib/Placement.swift")).unwrap().replace("{ 2 }", "{ 22 }"));
    assert!(!trimtest(d.path(), &["select"]).contains("by name links alone"));
}

#[test]
fn an_initializer_edit_reaches_whoever_constructs_the_type() {
    let d = project();
    write(d.path(), "Sources/Lib/Box.swift", "public struct Box {\n    public var n: Int\n    public init() { n = 1 }\n}\n");
    write(d.path(), "Tests/LibTests/BuildsTests.swift", &case("Builds", "_ = Box()"));
    write(d.path(), "Tests/LibTests/ReadsTests.swift", &case("Reads", "let b: Box? = nil; _ = b?.n"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Box.swift", "public struct Box {\n    public var n: Int\n    public init() { n = 2 }\n}\n");
    let got = selected(d.path(), &[]);
    assert!(got.contains("Builds"), "{got:?}");
}

#[test]
fn an_edit_in_a_conditional_file_still_reaches_its_users() {
    let d = project();
    write(d.path(), "Sources/Lib/Plat.swift", "#if os(macOS)\npublic func platform() -> Int { 1 }\n#else\npublic func platform() -> Int { 2 }\n#endif\n");
    write(d.path(), "Tests/LibTests/PlatTests.swift", &case("Plat", "_ = platform()"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Plat.swift", "#if os(macOS)\npublic func platform() -> Int { 3 }\n#else\npublic func platform() -> Int { 2 }\n#endif\n");
    assert!(selected(d.path(), &[]).contains("Plat"));
}

/// Two types with a member of the same name, a protocol, and tests that reach `run` in different ways. Returns what
/// is selected after `edit` is applied to `Sources/Lib/Runners.swift`.
fn runners(edit: (&str, &str)) -> BTreeSet<String> {
    let src = "public protocol Runner { func run() -> Int }\npublic struct Alpha: Runner {\n    public init() {}\n    public func run() -> Int { 1 }\n}\npublic struct Beta: Runner {\n    public init() {}\n    public func run() -> Int { 2 }\n}\npublic func drive<T: Runner>(_ r: T) -> Int { r.run() }\npublic func makeAlpha() -> Alpha { Alpha() }\npublic let registry: [Runner] = [Beta()]\n";
    let d = project();
    write(d.path(), "Sources/Lib/Runners.swift", src);
    for (n, body) in
        [("Direct", "_ = Alpha().run()"), ("Generic", "_ = drive(Alpha())"), ("GenericBeta", "_ = drive(Beta())"), ("Factory", "_ = makeAlpha().run()"), ("Registry", "_ = registry.map { $0.run() }")]
    {
        write(d.path(), &format!("Tests/LibTests/{n}Tests.swift"), &case(n, body));
    }
    trimtest(d.path(), &["record"]);
    assert!(src.contains(edit.0), "{}", edit.0);
    write(d.path(), "Sources/Lib/Runners.swift", &src.replace(edit.0, edit.1));
    selected(d.path(), &[])
}

#[test]
fn a_member_name_shared_by_types_still_reaches_what_holds_that_type_by_any_route() {
    let got = runners(("{ 1 }", "{ 11 }"));
    for test in ["Direct", "Generic", "Factory"] {
        assert!(got.contains(test), "{test} runs Alpha.run: {got:?}");
    }
    for test in ["GenericBeta", "Registry"] {
        assert!(!got.contains(test), "{test} only runs Beta.run: {got:?}");
    }
    let got = runners(("{ 2 }", "{ 22 }"));
    for test in ["GenericBeta", "Registry"] {
        assert!(got.contains(test), "{test} runs Beta.run: {got:?}");
    }
    assert!(!got.contains("Direct") && !got.contains("Factory"), "{got:?}");
}

#[test]
fn a_protocol_requirement_change_reaches_every_conformer_user() {
    let got = runners(("public protocol Runner { func run() -> Int }", "public protocol Runner { func run() -> Int; func stop() }"));
    for test in ["Direct", "Generic", "GenericBeta", "Factory", "Registry"] {
        assert!(got.contains(test), "{test}: {got:?}");
    }
}

#[test]
fn a_removed_member_reaches_its_callers() {
    let got = runners(("    public func run() -> Int { 1 }\n}\npublic struct Beta", "}\npublic struct Beta"));
    assert!(got.contains("Direct"), "{got:?}");
}

#[test]
fn a_subscript_nothing_names_reaches_every_user_of_its_type() {
    let d = project();
    write(d.path(), "Sources/Lib/Grid.swift", "public struct Grid {\n    public init() {}\n    public subscript(i: Int) -> Int { i }\n}\n");
    write(d.path(), "Tests/LibTests/IndexTests.swift", &case("Index", "let g = Grid(); _ = g[1]"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Grid.swift", "public struct Grid {\n    public init() {}\n    public subscript(i: Int) -> Int { i + 1 }\n}\n");
    assert!(selected(d.path(), &[]).contains("Index"));
}

#[test]
fn an_attribute_marked_member_nothing_names_is_followed_by_file() {
    let d = project();
    write(d.path(), "Sources/Lib/Bridge.swift", "import Foundation\npublic final class Bridge: NSObject {\n    @objc public func ping() {}\n}\n");
    write(d.path(), "Tests/LibTests/PingTests.swift", &case("Ping", "_ = Bridge()"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Bridge.swift", "import Foundation\npublic final class Bridge: NSObject {\n    @objc public func ping() { _ = 1 }\n}\n");
    assert!(selected(d.path(), &[]).contains("Ping"));
}

#[test]
fn an_edit_inside_a_conditional_region_reaches_the_users_of_what_it_declares() {
    let d = project();
    let file = |n: i32| format!("#if os(macOS)\npublic func platform() -> Int {{ {n} }}\n#else\npublic func platform() -> Int {{ 0 }}\n#endif\npublic func other() -> Int {{ 9 }}\n");
    write(d.path(), "Sources/Lib/Plat.swift", &file(1));
    write(d.path(), "Tests/LibTests/PlatTests.swift", &case("Plat", "_ = platform()"));
    write(d.path(), "Tests/LibTests/OtherTests.swift", &case("Other", "_ = other()"));
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Plat.swift", &file(2));
    assert_eq!(selected(d.path(), &[]), set(&["Plat"]));
}

/// The grammar reads `await(5)` as the keyword, and the compiler may read it as a call.
#[test]
fn a_call_of_a_function_named_await_reaches_it() {
    for call in ["await()", "await(5)", "await(5) + 1", "await().magnitude"] {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "Package.swift", PKG);
        write(d.path(), "Sources/Lib/Await.swift", "public func await(_ x: Int = 0) -> Int { x }\n");
        write(d.path(), "Sources/Lib/Runner.swift", &format!("public struct Runner {{\n    public func run() -> Int {{\n        return {call}\n    }}\n}}\n"));
        write(d.path(), "Tests/LibTests/RunTests.swift", &case("Run", "_ = Runner().run()"));
        write(d.path(), "Tests/LibTests/DirectTests.swift", &case("Direct", &format!("_ = {call}")));
        trimtest(d.path(), &["record"]);
        write(d.path(), "Sources/Lib/Await.swift", "public func await(_ x: Int = 0) -> Int { x + 1 }\n");
        let got = selected(d.path(), &[]);
        assert!(got.contains("Run") && got.contains("Direct"), "{call}: {got:?}");
    }
}
