//! A runtime lookup by a literal class name reaches that name only; a computed one can reach anything.

use trimtest_graph::swift_symbols;

#[test]
fn a_literal_class_lookup_names_that_class() {
    let s = swift_symbols("let a = NSClassFromString(\"XCTestCase\") != nil\nlet b = objc_getClass(\"app.Worker\")\n");
    assert!(!s.dynamic);
    assert_eq!(s.looked_up.iter().map(String::as_str).collect::<Vec<_>>(), ["Worker", "XCTestCase"]);
}

#[test]
fn a_comment_is_not_a_lookup() {
    assert!(!swift_symbols("// NSClassFromString(name)\nlet a = 1\n").dynamic);
}

#[test]
fn anything_not_spelled_out_can_reach_anything() {
    for src in [
        "func f(n: String) { _ = NSClassFromString(n) }\n",
        "func f(n: String) { _ = NSClassFromString(\"app.\\(n)\") }\n",
        "func f(n: String) { _ = NSClassFromString(\"app.\" + n) }\n",
        "let f = NSClassFromString\n",
        "let a = NSClassFromString(\"_TtC3app6Worker\")\n",
        "let a = NSSelectorFromString(\"run\")\n",
        "func f(n: String) { _ = Foundation.NSClassFromString(n) }\n",
        "func f(n: String) { _ = NSClassFromString(n) }\n@@@\n",
    ] {
        assert!(swift_symbols(src).dynamic, "{src}");
    }
}
