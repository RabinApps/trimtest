//! A file the grammar cannot read inside a function body keeps the same declarations as one it can.

use trimtest_graph::{swift_symbols, swift_units, SWIFT_META_WEAK};

fn declares(src: &str) -> Vec<String> {
    swift_symbols(src).declares.into_iter().collect()
}

#[test]
fn members_are_not_exposed_because_a_body_does_not_parse() {
    for body in ["if r > 0 { final[key] = r }", "do { try go() } catch Failure.a, Failure.b {\n retry()\n }", "box.withLock { $0 = $0 ?? .success(()) }", UNREADABLE_BODY] {
        let src = format!("final class Store {{\n    private let url: URL\n    let lock = Mutex(())\n    func f() {{\n        {body}\n        helper(Widget.self) // {{\n        log(\"a }} \\(Gadget.name)\")\n    }}\n}}\n");
        assert_eq!(declares(&src), ["n:Store", "own:Store", "type:Store"], "{body}");
        let refs = swift_symbols(&src).references;
        for used in ["helper", "Widget", "Gadget", "Failure"].iter().filter(|u| src.contains(**u)) {
            assert!(refs.contains(*used), "{body}: {used} not in {refs:?}");
        }
        for word in ["final", "class", "func", "let", "private", "if", "do"] {
            assert!(!refs.contains(word) || word == "final" && body.contains("final["), "{body}: keyword {word}");
        }
    }
}

#[test]
fn a_file_broken_outside_bodies_is_still_read_word_by_word() {
    let s = swift_symbols("struct A {}\n@@@\nlet kept = Other()\n");
    assert!(s.declares.contains("n:kept") && s.references.contains("Other"), "{s:?}");
}

#[test]
fn an_interpolation_does_not_hide_later_bodies() {
    let src = "struct A {\n    let s = \"a \\(1) b\"\n    func f() {\n        a @ b\n    }\n}\n";
    assert_eq!(declares(src), ["n:A", "own:A", "type:A"]);
}

/// Not Swift, so that no later version of the grammar can read it.
const UNREADABLE_BODY: &str = "a @ b";
const UNREADABLE: &str = "func broken() {\n    a @ b\n}\n";

#[test]
fn a_renamed_class_publishes_its_swift_name_beside_its_runtime_name() {
    let s = swift_symbols("@objc(Worker) public class InternalWorker: NSObject {}\n");
    assert!(s.declares.contains("n:Worker"), "{:?}", s.declares);
    assert!(s.declares.contains("rtalias:Worker:InternalWorker"), "{:?}", s.declares);
}

#[test]
fn a_contextual_keyword_in_a_body_is_still_a_use() {
    // With the second line the file does not parse, and without it the grammar reads `await(..)` as an `await`.
    for rest in [UNREADABLE_BODY, ""] {
        for call in
            ["open()", "await()", "await(x)", "await { x }", "await().foo()", "await()!", "await(x).foo()", "await(x)[0]", "await(x) + 1", "await(x) { y }", "await(1)(2)", "await /* why */ (x)"]
        {
            let name = call.split(['(', ' ']).next().unwrap();
            let src = format!("func f() {{\n    {call}\n    {rest}\n}}\n");
            let s = swift_symbols(&src);
            assert!(s.references.contains(name), "{call} {rest}: {:?}", s.references);
            // Selection also follows what each function uses, where it must not look like a local name.
            let Some(units) = swift_units(&src) else { continue };
            let refs = &units[0].refs;
            let has = |r: &str| refs.iter().any(|x| x == r);
            assert!(has(name) && !has(&format!("{SWIFT_META_WEAK}{name}")), "{call}: {refs:?}");
        }
    }
    assert!(!swift_symbols("func f() async {\n    await g()\n}\n").references.contains("await"));
}

#[test]
fn an_escaped_func_is_not_a_function_header() {
    let s = swift_symbols(&format!("let `func` = 0\nextension Host {{\n    struct Token {{}}\n}}\n{UNREADABLE}"));
    assert!(s.declares.contains("n:Token"), "{:?}", s.declares);
}

#[test]
fn a_spaced_member_init_is_not_a_function_header() {
    for dot in [" . ", " .\n ", " . /* a */ "] {
        let s = swift_symbols(&format!("let make: () -> String = String{dot}init;\nextension String {{\n    func marker() {{}}\n}}\n{UNREADABLE}"));
        assert!(s.declares.contains("member:marker:String"), "{dot:?}: {:?}", s.declares);
    }
}

#[test]
fn an_escaped_keyword_in_a_repaired_body_is_still_a_use() {
    let s = swift_symbols("func f() {\n    `repeat`()\n    a @ b\n}\n");
    assert!(s.references.contains("repeat"), "{:?}", s.references);
}

#[test]
fn an_objc_name_in_a_comment_or_string_declares_nothing() {
    for src in ["// @objc(Worker)\nlet a = 1\n", "/* @objc(Worker) */\nlet a = 1\n", "let a = \"@objc(Worker)\"\n"] {
        assert!(!declares(src).contains(&"n:Worker".to_string()), "{src}");
    }
}

#[test]
fn an_objc_name_after_an_extended_regex_literal_is_still_declared() {
    for regex in ["#///#", "#/a\"b/#", "#//*/#", "##//##"] {
        let src = format!("let slash = {regex}; @objc(RuntimeWorker) class Worker: NSObject {{}}\n");
        assert!(declares(&src).contains(&"n:RuntimeWorker".to_string()), "{src}");
    }
}
