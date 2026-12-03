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

#[test]
fn unparsable_and_conditional_files_are_still_reached_by_name() {
    let broken = "public struct Placement {\n    public func run() -> Int { 2 }\n    ((\n}\n";
    assert!(after("Sources/Lib/Placement.swift", broken).contains("Placement"));
    let conditional = "#if DEBUG\npublic struct Placement {\n    public func run() -> Int { 2 }\n}\n#endif\n";
    assert_eq!(after("Sources/Lib/Placement.swift", conditional), set(&["Placement"]));
}

#[test]
fn a_removed_declaration_keeps_its_users_against_a_git_base() {
    let d = project();
    let git = |a: &[&str]| assert!(Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(a).current_dir(d.path()).output().unwrap().status.success());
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
    assert!(chain.contains("Money") && chain.contains("Cart"), "{chain}");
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
