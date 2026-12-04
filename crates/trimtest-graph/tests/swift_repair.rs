//! A file the grammar cannot read inside a function body keeps the same declarations as one it can.

use trimtest_graph::swift_symbols;

fn declares(src: &str) -> Vec<String> {
    swift_symbols(src).declares.into_iter().collect()
}

#[test]
fn members_are_not_exposed_because_a_body_does_not_parse() {
    for body in ["if r > 0 { final[key] = r }", "do { try go() } catch Failure.a, Failure.b {\n retry()\n }", "box.withLock { $0 = $0 ?? .success(()) }"] {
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
    let src = "struct A {\n    let s = \"a \\(1) b\"\n    func f() {\n        do {} catch E.a, E.b {}\n    }\n}\n";
    assert_eq!(declares(src), ["n:A", "own:A", "type:A"]);
}

const UNREADABLE: &str = "func broken() {\n    do {} catch E.a, E.b {}\n}\n";

#[test]
fn a_contextual_keyword_in_a_repaired_body_is_still_a_use() {
    for name in ["open", "await"] {
        let s = swift_symbols(&format!("func f() {{\n    {name}()\n    do {{}} catch E.a, E.b {{}}\n}}\n"));
        assert!(s.references.contains(name), "{name}: {:?}", s.references);
    }
}

#[test]
fn an_escaped_func_is_not_a_function_header() {
    let s = swift_symbols(&format!("let `func` = 0\nextension Host {{\n    struct Token {{}}\n}}\n{UNREADABLE}"));
    assert!(s.declares.contains("n:Token"), "{:?}", s.declares);
}
