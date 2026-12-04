//! One library of unrelated types with one test file per type, shared by the static and real-toolchain tests.

pub const PKG: &str = "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"p\", targets: [\n  .target(name: \"Lib\"),\n  .testTarget(name: \"LibTests\", dependencies: [\"Lib\"]),\n])\n";

pub fn case(name: &str, body: &str) -> String {
    format!("import XCTest\n@testable import Lib\nfinal class {name}Tests: XCTestCase {{\n    func testIt() {{ {body} }}\n}}\n")
}

pub const BASE: &[(&str, &str)] = &[
    ("Sources/Lib/Scheduler.swift", "public struct Scheduler {\n    public var id: Int { 1 }\n    public func run() -> Int { 1 }\n}\n"),
    ("Sources/Lib/Placement.swift", "public struct Placement {\n    public var id: Int { 2 }\n    public func run() -> Int { 2 }\n}\n"),
    ("Sources/Lib/Client.swift", "public struct Client {\n    public var id: Int { 3 }\n    public func run() -> Int { 3 }\n}\n"),
    ("Sources/Lib/Shared.swift", "public struct Money { public let cents: Int }\n"),
    ("Sources/Lib/Cart.swift", "public struct Cart { public func total() -> Money { Money(cents: 1) } }\n"),
    ("Sources/Lib/Scheduler+Extras.swift", "extension Scheduler {\n    public func later() -> Int { 4 }\n}\n"),
    ("Sources/Lib/String+Slug.swift", "extension String {\n    public var slug: String { lowercased() }\n}\n"),
    ("Sources/Lib/Describable.swift", "public protocol Describable { var text: String { get } }\npublic func describe<T: Describable>(_ v: T) -> String { v.text }\n"),
    ("Sources/Lib/Int+Describable.swift", "extension Int: Describable { public var text: String { \"n\" } }\n"),
    ("Sources/Lib/Operators.swift", "infix operator <+>\npublic func <+> (a: Int, b: Int) -> Int { a + b }\n"),
    ("Sources/Lib/Orphan.swift", "public struct Orphan { public func x() -> Int { 1 } }\n"),
];

pub const TESTS: &[(&str, &str)] = &[
    ("Scheduler", "XCTAssertEqual(Scheduler().run(), 1)"),
    ("Placement", "XCTAssertEqual(Placement().run(), 2)"),
    ("Client", "XCTAssertEqual(Client().run(), 3)"),
    ("Cart", "XCTAssertEqual(Cart().total().cents, 1)"),
    ("Slug", "XCTAssertEqual(\"A\".slug, \"a\")"),
    ("Describe", "XCTAssertEqual(describe(5), \"n\")"),
    ("Operator", "XCTAssertEqual(1 <+> 2, 3)"),
];
