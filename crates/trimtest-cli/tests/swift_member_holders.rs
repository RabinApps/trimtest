//! Issue 106: a Swift member is reached through values of its type, not by every mention of its name. One edit to a
//! method called `best` selected nearly every test of a real package, because locals, argument labels and unrelated
//! types share the name. Static: no Swift toolchain needed.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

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

const PKG: &str =
    "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"Lib\", targets: [.target(name: \"Lib\"), .testTarget(name: \"LibTests\", dependencies: [\"Lib\"])])\n";

/// `Label.best` and `Sub.step` are what the edits change; the rest is how tests get to them, or do not.
const SOURCES: &[(&str, &str)] = &[
    (
        "Label",
        "public struct Label: Codable {\n    public var rank = 0\n    public init() {}\n    public func best() -> Int { 1 }\n    public static func top() -> Int { 7 }\n    public struct Mark {\n        public init() {}\n        public func depth() -> Int { 1 }\n    }\n}\n",
    ),
    ("Other", "public struct Other {\n    public init() {}\n    public func best() -> Int { 2 }\n    public func depth() -> Int { 2 }\n    public static func top() -> Int { 8 }\n}\n"),
    ("Factory", "public func makeLabel() -> Label { Label() }\npublic func makeOther() -> Other { Other() }\n"),
    ("Stated", "public final class Stated {\n    public let label: Label\n    public init(label: Label) { self.label = label }\n}\n"),
    ("Inferred", "public final class Inferred {\n    public let label = Label()\n    public init() {}\n}\n"),
    ("Ranker", "public protocol Ranker { func best() -> Int }\npublic func rank<T: Ranker>(_ t: T) -> Int { t.best() }\npublic func boxed(_ r: any Ranker) -> Int { r.best() }\n"),
    ("Label+Ranker", "extension Label: Ranker {}\n"),
    ("Alias", "public typealias Tag = Label\n"),
    ("Free", "public func pick(best: Int) -> Int { best }\npublic func largest(_ v: [Int]) -> Int {\n    var best = 0\n    for x in v where x > best { best = x }\n    return best\n}\n"),
    ("Base", "open class Base {\n    public init() {}\n    public func go() -> Int { step() }\n    open func step() -> Int { 1 }\n}\n"),
    ("Sub", "public final class Sub: Base {\n    public override func step() -> Int { 2 }\n}\npublic func anyBase() -> Base { Sub() }\n"),
];

const TESTS: &[(&str, &str)] = &[
    ("Direct", "XCTAssertEqual(Label().best(), 1)"),
    ("Made", "XCTAssertEqual(makeLabel().best(), 1)"),
    ("Held", "XCTAssertEqual(Stated(label: .init()).label.best(), 1)"),
    ("HeldInferred", "XCTAssertEqual(Inferred().label.best(), 1)"),
    ("Implicit", "let l: Label = .init()\n        XCTAssertEqual(l.best(), 1)"),
    ("Generic", "XCTAssertEqual(rank(Label()), 1)"),
    ("Boxed", "XCTAssertEqual(boxed(makeLabel()), 1)"),
    ("Aliased", "XCTAssertEqual(Tag().best(), 1)"),
    ("Mapped", "XCTAssertEqual([Label()].map { $0.best() }, [1])"),
    ("Decoded", "XCTAssertEqual(try JSONDecoder().decode(Label.self, from: Data()).best(), 1)"),
    ("Shadowed", "let best = Label()\n        XCTAssertEqual(best.best(), 1)"),
    ("Static", "XCTAssertEqual(Label.top(), 7)"),
    ("Nested", "XCTAssertEqual(Label.Mark().depth(), 1)"),
    ("Dispatch", "XCTAssertEqual(anyBase().go(), 2)"),
    // The same words, on something else.
    ("OtherType", "XCTAssertEqual(Other().best(), 2)"),
    ("OtherMade", "XCTAssertEqual(makeOther().best(), 2)"),
    ("OtherStatic", "XCTAssertEqual(Other.top(), 8)"),
    ("OtherDepth", "XCTAssertEqual(Other().depth(), 2)"),
    ("LocalName", "let best = 3\n        XCTAssertEqual(best, 3)"),
    ("Argument", "XCTAssertEqual(pick(best: 1), 1)"),
    ("Closure", "XCTAssertEqual([1].map { best in best + 1 }, [2])"),
    ("Loop", "XCTAssertEqual(largest([1, 4]), 4)"),
    ("BaseOnly", "XCTAssertEqual(Base().step(), 1)"),
];

fn project(sources: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "Package.swift", PKG);
    for (n, s) in sources {
        write(d.path(), &format!("Sources/Lib/{n}.swift"), s);
    }
    for (n, body) in TESTS {
        let src = format!("import XCTest\n@testable import Lib\n\nfinal class {n}Tests: XCTestCase {{\n    func test{n}() throws {{\n        {body}\n    }}\n}}\n");
        write(d.path(), &format!("Tests/LibTests/{n}Tests.swift"), &src);
    }
    trimtest(d.path(), &["record"]);
    d
}

fn edited(sources: &[(&str, &str)], file: &str, from: &str, to: &str) -> BTreeSet<String> {
    let d = project(sources);
    let src = sources.iter().find(|(n, _)| *n == file).unwrap().1;
    assert!(src.contains(from), "{from}");
    write(d.path(), &format!("Sources/Lib/{file}.swift"), &src.replacen(from, to, 1));
    trimtest(d.path(), &["select", "--paths"]).lines().map(|l| l.trim_start_matches("Tests/LibTests/").trim_end_matches("Tests.swift").to_string()).collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Every route by which a test can hold a `Label` and call `best` on it.
const BEST: &[&str] = &["Aliased", "Boxed", "Decoded", "Direct", "Generic", "Held", "HeldInferred", "Implicit", "Made", "Mapped", "Shadowed"];

#[test]
fn a_method_edit_reaches_every_holder_of_the_type_and_nothing_that_shares_the_name() {
    assert_eq!(edited(SOURCES, "Label", "best() -> Int { 1 }", "best() -> Int { 9 }"), set(BEST));
    assert_eq!(edited(SOURCES, "Other", "best() -> Int { 2 }", "best() -> Int { 9 }"), set(&["OtherMade", "OtherType"]));
}

#[test]
fn a_static_and_a_nested_member_are_reached_through_their_own_type() {
    assert_eq!(edited(SOURCES, "Label", "{ 7 }", "{ 9 }"), set(&["Static"]));
    assert_eq!(edited(SOURCES, "Label", "depth() -> Int { 1 }", "depth() -> Int { 9 }"), set(&["Nested"]));
}

#[test]
fn an_override_is_reached_through_the_superclass() {
    let got = edited(SOURCES, "Sub", "{ 2 }", "{ 9 }");
    assert!(got.contains("Dispatch"), "{got:?}");
    assert!(!got.contains("OtherType") && !got.contains("Direct"), "{got:?}");
}

/// The same rule one call further on. `run`, `state` and `init` are declared by many types of a real package, so
/// following them by name from here selected everything.
#[test]
fn the_callers_of_a_changed_method_are_followed_by_type_too() {
    let mut sources = SOURCES.to_vec();
    sources.extend([
        (
            "Engine",
            "public final class Engine {\n    public init() {}\n    public func run() -> Int { Label().best() }\n    public var state: Int { run() }\n    public var name: String { \"e\" }\n}\n",
        ),
        ("Client", "public final class Client {\n    public init() {}\n    public func run() -> Int { 5 }\n    public var state: Int { run() }\n}\n"),
        ("Started", "public final class Started {\n    public let at: Int\n    public init() { at = Label().best() }\n}\n"),
        ("Fleet", "public final class Fleet {\n    let engine = Engine()\n    public init() {}\n    public func tick() -> Int { engine.state }\n}\n"),
        ("Clock", "public final class Clock {\n    public init() {}\n    public func tick() -> Int { 6 }\n}\n"),
    ]);
    let d = project(&sources);
    for (n, body) in [
        ("EngineRun", "_ = Engine().run()"),
        ("EngineState", "let e = Engine()\n        _ = e.state"),
        ("StartedMade", "_ = Started().at"),
        ("FleetTick", "_ = Fleet().tick()"),
        ("EngineName", "_ = Engine().name"),
        ("ClientRun", "_ = Client().run()"),
        ("ClientState", "_ = Client().state"),
        ("ClockTick", "_ = Clock().tick()"),
        ("RunLocal", "let run = 1, state = 2\n        XCTAssertEqual(run + state, 3)"),
    ] {
        let src = format!("import XCTest\n@testable import Lib\nfinal class {n}Tests: XCTestCase {{\n    func test{n}() {{\n        {body}\n    }}\n}}\n");
        write(d.path(), &format!("Tests/LibTests/{n}Tests.swift"), &src);
    }
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Label.swift", &SOURCES[0].1.replacen("best() -> Int { 1 }", "best() -> Int { 9 }", 1));
    let got: BTreeSet<String> = trimtest(d.path(), &["select", "--paths"]).lines().map(|l| l.trim_start_matches("Tests/LibTests/").trim_end_matches("Tests.swift").to_string()).collect();
    let mut want = set(BEST);
    want.extend(set(&["EngineRun", "EngineState", "FleetTick", "StartedMade"]));
    assert_eq!(got, want);
}

/// `copy` and `default` are keywords in other places, and are spelled with and without backticks.
#[test]
fn a_member_named_like_a_keyword_is_followed() {
    let mut sources = SOURCES.to_vec();
    sources.push((
        "Copier",
        "public struct Copier {\n    public static let `default` = Copier()\n    let size: Int\n    public init() { size = 1 }\n    public func copy(from: Int) -> Int { from }\n}\npublic func copied() -> Int { Copier().copy(from: 1) }\npublic struct Plan {\n    public var copier: Copier = .default\n    public init() {}\n}\n",
    ));
    let d = project(&sources);
    for (n, body) in [("Copied", "XCTAssertEqual(copied(), 1)"), ("Planned", "_ = Plan()")] {
        write(d.path(), &format!("Tests/LibTests/{n}Tests.swift"), &format!("import XCTest\n@testable import Lib\nfinal class {n}Tests: XCTestCase {{ func testIt() {{ {body} }} }}\n"));
    }
    trimtest(d.path(), &["record"]);
    let src = sources.last().unwrap().1;
    for (from, to, test) in [("{ from }", "{ from + 1 }", "Copied"), ("size = 1", "size = 2", "Planned")] {
        write(d.path(), "Sources/Lib/Copier.swift", &src.replace(from, to));
        let got = trimtest(d.path(), &["select", "--paths"]);
        assert!(got.contains(&format!("{test}Tests")) && !got.contains("OtherTypeTests"), "{test}: {got}");
    }
}

/// A type that a library protocol can hand out (`any Error`, `Sequence`) is called where nothing names it.
#[test]
fn a_witness_of_a_library_protocol_reaches_whoever_the_library_calls_it_for() {
    let mut sources = SOURCES.to_vec();
    sources.push(("Text", "public struct Text: CustomStringConvertible {\n    public init() {}\n    public var description: String { \"t\" }\n}\npublic func anyText() -> Any { Text() }\n"));
    let d = project(&sources);
    write(d.path(), "Tests/LibTests/PrintedTests.swift", "import XCTest\n@testable import Lib\nfinal class PrintedTests: XCTestCase { func testP() { XCTAssertEqual(\"\\(anyText())\", \"t\") } }\n");
    trimtest(d.path(), &["record"]);
    write(d.path(), "Sources/Lib/Text.swift", &sources.last().unwrap().1.replace("\"t\"", "\"u\""));
    let got = trimtest(d.path(), &["select", "--paths"]);
    assert!(got.contains("PrintedTests") && !got.contains("OtherTypeTests"), "{got}");
}

/// One file that does not parse keeps the old, wider rule for itself and does not lose tests of the others.
#[test]
fn a_file_that_does_not_parse_still_reaches_the_holders() {
    let mut sources = SOURCES.to_vec();
    let broken = "public final class Inferred {\n    public let label = Label()\n    public init() {}\n    func odd() { let x = ) ( }\n}\n";
    sources.iter_mut().find(|(n, _)| *n == "Inferred").unwrap().1 = broken;
    let got = edited(&sources, "Label", "best() -> Int { 1 }", "best() -> Int { 9 }");
    assert!(set(BEST).is_subset(&got), "{got:?}");
}
