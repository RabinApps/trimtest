//! Function locals are not declarations other files can reach.

#[test]
fn locals_are_not_declarations() {
    let s = trimtest_graph::swift_symbols("struct T {\n    func f() {\n        let first = 1\n        if let url = g() { var stacks = url }\n        func reload() {}\n    }\n}\n");
    assert_eq!(s.declares.iter().map(String::as_str).filter(|d| d.starts_with("n:")).collect::<Vec<_>>(), ["n:T"]);
}

#[test]
fn locals_are_not_declarations_in_a_file_that_does_not_parse() {
    let s = trimtest_graph::swift_symbols("struct T {\n    func f() {\n        let first = \"}\"\n    }\n}\n@@@\nfunc g() {\n    let url = 1\n}\nlet kept = 1\n");
    assert!(s.declares.contains("n:kept") && s.declares.contains("n:g"), "{:?}", s.declares);
    assert!(!s.declares.contains("n:url") && !s.declares.contains("n:first"), "{:?}", s.declares);
}

#[test]
fn file_private_declarations_are_not_reachable_by_name() {
    let s = trimtest_graph::swift_symbols(
        "fileprivate let probe = 1\nprivate func helper() {}\nprivate extension String { var hidden: Int { 1 } }\nextension Int { private func mine() {} }\npublic private(set) var shown = 1\n",
    );
    assert_eq!(s.declares.iter().map(String::as_str).filter(|d| d.starts_with("n:") || d.starts_with("member:")).collect::<Vec<_>>(), ["n:shown"]);
}
