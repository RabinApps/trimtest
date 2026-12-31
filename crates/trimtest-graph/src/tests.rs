use super::*;

const RUST: &str = "#![allow(dead_code)]
use std::fmt;
mod a;
pub const LIMIT: i32 = 5;

macro_rules! twice {
    ($e:expr) => { $e + $e };
}

#[derive(Debug)]
pub struct P { x: i32 }

/// Adds the limit.
#[inline]
pub fn used(x: i32) -> i32 {
    x + LIMIT
}

pub fn unused(x: i32) -> i32 { x * 2 }

pub fn generic<T: Into<i64>>(t: T) -> i64 { t.into() + 1 }

pub trait Sh {
    fn area(&self) -> i32;
    fn name(&self) -> i32 { 1 }
}

impl Sh for P {
    const N: i32 = 1;
    fn area(&self) -> i32 { self.x }
}

impl P {
    pub fn new() -> P { P { x: 1 } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn t() { used(1); }
}
";

#[test]
fn rust_unit_split() {
    let units = rust_units(RUST).unwrap();
    let keys: Vec<&str> = units.iter().map(|u| u.key.as_str()).collect();
    let get = |k: &str| units.iter().find(|u| u.key == k).unwrap_or_else(|| panic!("no unit {k} in {keys:?}"));
    for f in ["used", "unused", "generic", "pub trait Sh.name", "impl Sh for P.area", "impl P.new", "tests::t"] {
        assert_eq!(get(f).kind, RawKind::Func, "{f}");
        assert!(get(f).body.0 > 0 && get(f).body.1 >= get(f).body.0, "{f}");
    }
    // The range runs from the first attribute to the closing brace, so every executed line is inside it.
    let used = get("used");
    assert_eq!(RUST.lines().nth(used.body.0 as usize - 1).unwrap(), "#[inline]");
    assert_eq!(RUST.lines().nth(used.body.1 as usize - 1).unwrap(), "}");
    assert!(used.refs.contains(&"LIMIT".to_string()));
    // An impl, a trait and their non-function items stay in a header; bodyless trait methods too.
    for c in ["class:pub trait Sh", "class:impl Sh for P", "class:impl P"] {
        assert_eq!(get(c).kind, RawKind::Class, "{c}");
    }
    assert!(get("class:pub trait Sh").tokens.contains("area"));
    assert!(get("class:impl Sh for P").tokens.contains("const"));
    assert!(!get("class:impl Sh for P").tokens.contains("self"), "method bodies are not in the header");
    assert!(get("class:impl Sh for P").names.contains(&"P".to_string()) && get("class:impl Sh for P").names.contains(&"Sh".to_string()));
    // Named statements: the constant, the macro and the struct (with its derive).
    for n in ["n:LIMIT", "n:twice", "n:P"] {
        assert_eq!(get(n).kind, RawKind::Stmt, "{n}");
    }
    assert!(get("n:P").tokens.contains("derive"));
    // `use` (also the one inside `mod tests`), `mod a;`, the inner attribute and the `mod tests` header are
    // statements that always count, next to the three named ones.
    assert_eq!(units.iter().filter(|u| u.kind == RawKind::Stmt).count(), 8, "{keys:?}");
}

const SWIFT: &str = "import Foundation\n\nlet limit = 3, cap = 4\ntypealias Id = Int\n\n@inlinable\npublic func top(_ a: Int) -> Int { a + 1 }\n\npublic struct S: P {\n    var x: Int = 0\n    static let k = 5\n    init(x: Int) { self.x = x }\n    deinit { }\n    subscript(i: Int) -> Int { i }\n    var c: Int { x + 1 }\n    var obs: Int = 0 { didSet { print(1) } }\n    func m() -> Int { 1 }\n    func m(_ a: Int) -> Int { a }\n    static func == (l: S, r: S) -> Bool { true }\n    class Nested { func n() {} }\n}\nextension S { func e() {} }\nprotocol P { func req() }\nenum E: Int { case a = 1, b; func g() {} }\n";

#[test]
fn swift_units_split_functions_types_and_statements() {
    let units = swift_units(SWIFT).unwrap();
    let keys: Vec<(&str, RawKind)> = units.iter().map(|u| (u.key.as_str(), u.kind)).collect();
    let get = |k: &str| units.iter().find(|u| u.key == k).unwrap_or_else(|| panic!("{k} in {keys:?}"));
    for f in ["top", "S.init", "S.deinit", "S.subscript", "S.var:c", "S.m", "S.m#2", "S.==", "S.Nested.n", "ext S.e", "E.g"] {
        assert_eq!(get(f).kind, RawKind::Func, "{f}");
    }
    // The attribute on `top` is part of its range: line 6 is `@inlinable`.
    assert_eq!(get("top").body, (6, 7));
    assert_eq!(get("S.m").body, (17, 17));
    for h in ["class:S", "class:S.Nested", "class:ext S", "class:E", "class:P"] {
        assert_eq!(get(h).kind, RawKind::Class, "{h}");
    }
    // Stored properties, observers, enum cases and protocol requirements stay in the header.
    assert!(get("class:S").names.contains(&"x".to_string()) && get("class:S").names.contains(&"obs".to_string()));
    assert!(get("class:S").tokens.contains("didSet"));
    assert!(get("class:E").names.contains(&"b".to_string()));
    assert!(get("class:P").tokens.contains("req"));
    // Imports, top-level properties and type aliases are statements that always count.
    assert_eq!(get("n:cap,limit").kind, RawKind::Stmt);
    assert_eq!(get("n:Id").kind, RawKind::Stmt);
    assert!(units.iter().any(|u| u.kind == RawKind::Stmt && u.key.starts_with("x:#")));
}

#[test]
fn swift_units_ignore_comments_and_formatting_but_not_code() {
    let tokens = |s: &str| swift_units(s).unwrap().into_iter().map(|u| u.tokens).collect::<Vec<_>>();
    let a = tokens("func f() -> Int { 1 }\nstruct S { func g() -> Int { 2 } }\n");
    let b = tokens("// note\n/// docs\nfunc f() -> Int {\n    /* x */ 1 // y\n}\nstruct S {\n    func g() -> Int {\n        2\n    }\n}\n");
    assert_eq!(a, b);
    assert_ne!(a, tokens("func f() -> Int { 2 }\nstruct S { func g() -> Int { 2 } }\n"));
    assert_ne!(a, tokens("func f() -> Int { 1 }\nstruct S { func g() -> Int { 3 } }\n"));
}

#[test]
fn swift_adding_a_method_changes_the_type_header() {
    let header = |s: &str| swift_units(s).unwrap().into_iter().find(|u| u.key == "class:S").unwrap().tokens;
    assert_ne!(header("struct S { func f() {} }"), header("struct S { func f() {}\n func g() {} }"));
}

/// Issue #106: a local in a test method is no module-wide name, even in a file with multi-line or raw strings (which
/// the local tracking used to give up on, so `name`, `file`, `pid` linked every test that used those words). The
/// file does not parse (a broken declaration in the class), which sends it through the text scan.
#[test]
fn swift_locals_stay_local_in_files_with_multiline_and_raw_strings() {
    let src = "#if os(macOS)\nimport XCTest\nfinal class HostileTests: XCTestCase {\n    func testIt() {\n        let name = \"a.\\(UUID().uuidString)\"\n        let script = \"\"\"\n        echo \"{ not a block\"\n        \"\"\"\n        let raw = #\"{ \"quoted\" \"#\n        var pid = 1\n        /* { nested /* } */ { */\n        let globbed = \"rm -rf /tmp/*\"\n        let joined = \"count=\\(items.map(f).joined(separator: \" \")) x\"\n    }\n    func helper() {}\n    let = 5\n}\n";
    let out = swift_symbols(src);
    for local in ["name", "script", "raw", "pid", "joined", "globbed"] {
        assert!(!out.declares.contains(&format!("n:{local}")), "{local} is a local: {:?}", out.declares);
    }
    assert!(out.declares.contains("n:HostileTests") && !out.declares.contains("n:helper"), "{:?}", out.declares);
}

/// Issue #106: what a type holds is reached through the type's name, as in a file that parses. In one that does not,
/// the members of a class were declared as module-wide names (`bin`, `run`, every `test...`), so tests that used such
/// a word were linked to it. An extension's members and top-level declarations stay named.
#[test]
fn swift_members_of_an_own_type_are_not_module_names_in_an_unparsable_file() {
    let src = "#if os(macOS)\nfinal class T: XCTestCase {\n    var bin = 1\n    func run() {}\n    func testX() {}\n    class func make() {}\n    static let shared = 1\n    class var kind: Int { let inner = 1; return inner }\n    let = 5\n}\nextension T { func extra() {} }\nfunc freeFunction() {}\nlet topLevel = 1\nenum E { case a, b }\n";
    let out = swift_symbols(src);
    for hidden in ["bin", "run", "testX", "make", "shared", "kind", "inner", "a", "b"] {
        assert!(!out.declares.contains(&format!("n:{hidden}")), "{hidden} belongs to a type: {:?}", out.declares);
    }
    for named in ["T", "E", "extra", "freeFunction", "topLevel"] {
        assert!(out.declares.contains(&format!("n:{named}")), "{named} stays named: {:?}", out.declares);
    }
}

#[test]
fn swift_parse_errors_mean_file_level() {
    assert!(swift_units("func f( {").is_none());
    assert!(swift_units("#if os(Linux)\nfunc f() {}\n").is_none(), "an unmatched directive");
}

#[test]
fn swift_conditional_branches_have_units_with_line_ranges_and_distinct_keys() {
    let units = swift_units("#if os(Linux)\nfunc f() -> Int { 1 }\n#elseif os(macOS)\nfunc f() -> Int { 2 }\n#else\nfunc g() -> Int { 3 }\n#endif\nfunc h() -> Int { 4 }\n").unwrap();
    let funcs: Vec<(&str, (u32, u32))> = units.iter().filter(|u| u.kind == RawKind::Func).map(|u| (u.key.as_str(), u.body)).collect();
    assert_eq!(funcs, vec![("if#1.b0.f", (2, 2)), ("if#1.b1.f", (4, 4)), ("if#1.b2.g", (6, 6)), ("h", (8, 8))]);
    let skeleton = units.iter().find(|u| u.key == "if#1.skeleton").expect("a skeleton unit");
    assert_eq!(skeleton.kind, RawKind::Stmt);
    assert!(skeleton.names.is_empty() && skeleton.body == (0, 0));
    for token in ["#if", "os", "Linux", "#elseif", "macOS", "#else", "#endif"] {
        assert!(skeleton.tokens.contains(token), "{token} missing from {:?}", skeleton.tokens);
    }
    assert!(!skeleton.tokens.contains("func"));
}

#[test]
fn swift_a_body_change_leaves_the_conditional_skeleton_alone_but_a_condition_change_does_not() {
    let units = |src: &str| swift_units(src).unwrap();
    let find = |us: &[crate::RawUnit]| us.iter().find(|u| u.key == "if#1.b0.f").unwrap().tokens.clone();
    let skel = |us: &[crate::RawUnit]| us.iter().find(|u| u.key == "if#1.skeleton").unwrap().tokens.clone();
    let a = units("#if A\nfunc f() -> Int { 1 }\n#else\nfunc f() -> Int { 2 }\n#endif\n");
    let body = units("#if A\nfunc f() -> Int { 9 }\n#else\nfunc f() -> Int { 2 }\n#endif\n");
    assert_ne!(find(&a), find(&body));
    assert_eq!(skel(&a), skel(&body));
    let condition = units("#if B\nfunc f() -> Int { 1 }\n#else\nfunc f() -> Int { 2 }\n#endif\n");
    assert_eq!(find(&a), find(&condition));
    assert_ne!(skel(&a), skel(&condition));
    let other = units("#if A\nfunc f() -> Int { 1 }\n#elseif C\nfunc f() -> Int { 2 }\n#endif\n");
    assert_ne!(skel(&a), skel(&other));
}

#[test]
fn swift_conditionals_inside_a_type_keep_member_keys_in_its_header() {
    let units = swift_units("struct S {\n#if DEBUG\nfunc a() {}\n#else\nfunc b() {}\n#endif\n}\n").unwrap();
    let keys: Vec<&str> = units.iter().map(|u| u.key.as_str()).collect();
    assert!(keys.contains(&"class:S") && keys.contains(&"S.if#1.b0.a") && keys.contains(&"S.if#1.b1.b") && keys.contains(&"if#1.skeleton"), "{keys:?}");
    let header = &units.iter().find(|u| u.key == "class:S").unwrap().tokens;
    assert!(header.contains("S.if#1.b0.a") && header.contains("S.if#1.b1.b"), "{header:?}");
}

#[test]
fn swift_fallback_cases_stay_whole_file() {
    // A directive inside a function body is covered by the enclosing function unit.
    assert!(swift_units("func f() {\n#if DEBUG\nlet x = 1\n#endif\n}\n").is_some());
    assert!(swift_units("func f( {").is_none());
    assert!(swift_units("#if A\nfunc f() {}\n").is_none(), "unpaired #endif");
    assert!(swift_units("#endif\nfunc f() {}\n").is_none(), "unexpected #endif");
    assert!(swift_units("#if A\n#if B\nfunc f() {}\n#endif\n#endif\n").is_none(), "nested conditionals");
    assert!(swift_units("#if A\nfunc f() {}\n#else\n#else\n#endif\n").is_none(), "two #else branches");
    assert!(swift_units("#if A\nfunc f() {}\n#else\n#elseif B\nfunc g() {}\n#endif\n").is_none(), "#elseif after #else");
}

#[test]
fn swift_private_declarations_are_marked() {
    let units = swift_units("struct S {\n    private func p() {}\n    func q() {}\n}\n").unwrap();
    let marked = |n: &str| units.iter().find(|u| u.names.first().is_some_and(|x| x == n)).unwrap().names.iter().any(|x| x == SWIFT_META_PRIVATE);
    assert!(marked("p") && !marked("q"));
}

#[test]
fn swift_extensions_of_one_type_get_distinct_keys() {
    let units = swift_units("struct S {}\nextension S { func a() {} }\nextension S { func b() {} }\n").unwrap();
    let keys: Vec<&str> = units.iter().filter(|u| u.kind == RawKind::Class).map(|u| u.key.as_str()).collect();
    assert_eq!(keys, vec!["class:S", "class:ext S", "class:ext S#2"]);
}

#[test]
fn rust_units_ignore_comments_and_formatting_but_not_code() {
    let tokens = |s: &str| rust_units(s).unwrap().into_iter().map(|u| u.tokens).collect::<Vec<_>>();
    let a = tokens("fn f() -> i32 { 1 }\nstruct S;\nimpl S { fn g(&self) -> i32 { 2 } }\n");
    let b = tokens("// note\n/// docs\nfn f() -> i32 {\n    /* x */ 1 // y\n}\nstruct S;\nimpl S {\n    fn g(&self) -> i32 {\n        2\n    }\n}\n");
    assert_eq!(a, b);
    assert_ne!(a, tokens("fn f() -> i32 { 2 }\nstruct S;\nimpl S { fn g(&self) -> i32 { 2 } }\n"));
    assert_ne!(a, tokens("fn f() -> i32 { 1 }\nstruct S;\nimpl S { fn g(&self) -> i32 { 3 } }\n"));
}

#[test]
fn rust_adding_a_method_changes_the_impl_header() {
    let header = |s: &str| rust_units(s).unwrap().into_iter().find(|u| u.key == "class:impl S").unwrap().tokens;
    assert_ne!(header("struct S; impl S { fn f(&self) {} }"), header("struct S; impl S { fn f(&self) {} fn g(&self) {} }"));
}

#[test]
fn rust_cfg_alternatives_get_distinct_keys() {
    let units = rust_units("#[cfg(unix)]\nfn f() -> i32 { 1 }\n#[cfg(windows)]\nfn f() -> i32 { 2 }\n").unwrap();
    let keys: Vec<&str> = units.iter().map(|u| u.key.as_str()).collect();
    assert_eq!(keys, vec!["f", "f#2"]);
}

#[test]
fn rust_files_with_a_syntax_error_have_no_units() {
    assert!(rust_units("fn f( { }").is_none());
}

const DART: &str = "import 'b.dart';

const limit = 5;
int other() => 7;
Future<int> af(int x) async {
  return x;
}

class A extends B {
  final int n;
  A(this.n) : x = 1;
  A.named() : this(1);
  factory A.f() => A(1);
  int get g => 1;
  set g(int v) {
    n;
  }
  @override
  int m(int x) {
    return x + limit;
  }
  bool operator ==(Object o) => true;
  static int s() => 2;
  external int e();
  int abs();
}

mixin M { void z() {} }
enum E { a, b; int v() => 1; }
extension X on int { int dbl() => this * 2; }
";

#[test]
fn dart_unit_split() {
    let units = dart_units(DART).unwrap();
    let keys: Vec<&str> = units.iter().map(|u| u.key.as_str()).collect();
    let get = |k: &str| units.iter().find(|u| u.key == k).unwrap_or_else(|| panic!("no unit {k} in {keys:?}"));
    for f in ["other", "af", "A.f", "A.get:g", "A.set:g", "A.m", "A.operator ==", "A.s", "M.z", "E.v", "X.dbl"] {
        assert_eq!(get(f).kind, RawKind::Func, "{f}");
        assert!(get(f).body.0 > 0 && get(f).body.1 >= get(f).body.0, "{f}");
    }
    // Constructors without a body, fields and bodyless members stay in the class header.
    let a = get("class:A");
    assert_eq!(a.kind, RawKind::Class);
    for t in ["final", "named", "external", "abs"] {
        assert!(a.tokens.contains(t), "{t} in header");
    }
    assert!(!a.tokens.contains("limit"), "method bodies are not in the header");
    assert!(a.names.contains(&"A".to_string()) && a.names.contains(&"n".to_string()), "{:?}", a.names);
    for c in ["class:M", "class:E", "class:X"] {
        assert_eq!(get(c).kind, RawKind::Class, "{c}");
    }
    assert!(get("class:E").names.contains(&"a".to_string()), "enum constants are names");
    // The whole declaration is the range: an arrow function lives on its signature line.
    let other = get("other");
    assert_eq!(DART.lines().nth(other.body.0 as usize - 1).unwrap(), "int other() => 7;");
    assert_eq!(other.body.0, other.body.1);
    let m = get("A.m");
    assert_eq!(DART.lines().nth(m.body.0 as usize - 1).unwrap().trim(), "@override");
    assert_eq!(DART.lines().nth(m.body.1 as usize - 1).unwrap().trim(), "}");
    // Imports are statements, a top-level constant is a named statement.
    assert_eq!(get("n:limit").kind, RawKind::Stmt);
    assert!(get("n:limit").names.contains(&"limit".to_string()));
    assert_eq!(units.iter().filter(|u| u.kind == RawKind::Stmt).count(), 2, "{keys:?}");
    // References come from the function itself.
    assert!(get("A.m").refs.contains(&"limit".to_string()));
}

#[test]
fn dart_units_ignore_comments_and_formatting_but_not_code() {
    let tokens = |s: &str| dart_units(s).unwrap().into_iter().map(|u| u.tokens).collect::<Vec<_>>();
    let a = tokens("int f() { return 1; }\nclass A { int g() => 2; }\n");
    let b = tokens("// note\nint f() {\n  /* x */ return 1; // y\n}\n/// doc\nclass A {\n  int g() => 2;\n}\n");
    assert_eq!(a, b);
    assert_ne!(a, tokens("int f() { return 2; }\nclass A { int g() => 2; }\n"));
    assert_ne!(a, tokens("int f() { return 1; }\nclass A { int g() => 3; }\n"));
}

#[test]
fn dart_adding_a_member_changes_the_class_header() {
    let header = |s: &str| dart_units(s).unwrap().into_iter().find(|u| u.key == "class:A").unwrap().tokens;
    assert_ne!(header("class A { int f() => 1; }"), header("class A { int f() => 1; int g() => 2; }"));
}

#[test]
fn dart_files_the_grammar_cannot_split_have_no_units() {
    assert!(dart_units("int f( { }").is_none(), "syntax error");
    assert!(dart_units("part of 'x.dart';\nint f() => 1;\n").is_none(), "part files stay at file level");
    assert!(dart_units("part 'x.g.dart';\nint f() => 1;\n").is_none(), "so do files with parts");
}

const JAVA: &str = "package a.b;

import java.util.List;

public class Svc extends Base {
    static final int LIMIT = 5;
    private int n = compute();
    static { init(); }

    public Svc() { this.n = 1; }

    public int used(int x) {
        return x + LIMIT;
    }

    public int used(String s, int... rest) {
        Runnable r = () -> run();
        return s.length();
    }

    abstract void todo();

    static class Inner {
        void go() { }
    }

    enum Mode { A, B; int v() { return 1; } }
}

interface Shape { double area(); default int sides() { return 0; } }
";

#[test]
fn java_unit_split() {
    let units = java_units(JAVA).unwrap();
    let get = |k: &str| units.iter().find(|u| u.key == k).unwrap_or_else(|| panic!("no unit {k} in {:?}", units.iter().map(|u| &u.key).collect::<Vec<_>>()));
    for f in ["Svc.Svc()", "Svc.used(int)", "Svc.used(String,int...)", "Svc.Inner.go()", "Svc.Mode.v()", "Shape.sides()"] {
        assert_eq!(get(f).kind, RawKind::Func, "{f}");
        assert!(get(f).body.0 > 0);
    }
    let svc = get("class:Svc");
    assert_eq!(svc.kind, RawKind::Class);
    // Fields, initializers and bodyless methods stay in the header; method bodies do not.
    assert!(svc.tokens.contains("LIMIT") && svc.tokens.contains("compute") && svc.tokens.contains("init") && svc.tokens.contains("todo"));
    assert!(!svc.tokens.contains("length"));
    for n in ["Svc", "LIMIT", "n"] {
        assert!(svc.names.contains(&n.to_string()), "{n} in {:?}", svc.names);
    }
    // Lambdas stay inside their method.
    assert!(get("Svc.used(String,int...)").refs.contains(&"run".to_string()));
    assert!(units.iter().any(|u| u.key == "class:Svc.Inner") && units.iter().any(|u| u.key == "class:Svc.Mode") && units.iter().any(|u| u.key == "class:Shape"));
    // package and imports are statements: any change counts.
    assert_eq!(units.iter().filter(|u| u.kind == RawKind::Stmt).count(), 2);
    // The body range is the block.
    let m = get("Svc.used(int)");
    assert_eq!(JAVA.lines().nth(m.body.0 as usize - 1).unwrap().trim(), "public int used(int x) {");
    assert_eq!(JAVA.lines().nth(m.body.1 as usize - 1).unwrap().trim(), "}");
}

#[test]
fn java_units_ignore_comments_and_formatting_but_not_code() {
    let a = java_units("class A { int f() { return 1; } }").unwrap();
    let b = java_units("class A {\n  // note\n  int f() {\n    return 1; /* x */\n  }\n}").unwrap();
    let c = java_units("class A { int f() { return 2; } }").unwrap();
    let hash = |u: &[RawUnit]| u.iter().map(|x| x.tokens.clone()).collect::<Vec<_>>();
    assert_eq!(hash(&a), hash(&b));
    assert_ne!(hash(&a), hash(&c));
}

const KOTLIN: &str = "package a.b

import x.Y

const val K = 1
val top: Int = compute()
fun <T> List<T>.ext(a: Int = 3, vararg b: String): Int = 1
inline fun <reified T> inl(x: T) {
}
fun top(a: Map<String, List<Int>>, f: (Int) -> Unit) {
}

data class P(val a: Int, var b: String = \"x\") : Base() {
    val q = 1
    var z: Int = 0
        get() = field + 1
        set(v) {
            field = v
        }
    init {
        println()
    }
    constructor(x: Int) : this(x, \"s\") {
    }
    fun m(x: Int): Int {
        return x
    }
    inline fun im() = 1
    companion object {
        fun c() = 1
    }
    class Inner {
        fun i() {
        }
    }
    interface I {
        fun abs()
        fun def() {
        }
    }
    abstract fun todo()
}

object Obj : Foo() {
    fun o() = 1
}

enum class Color(val c: Int) {
    RED(1),
    GREEN(2) {
        override fun f() {
        }
    };

    fun f() {
    }
}
";

#[test]
fn kotlin_unit_split() {
    let units = kotlin_units(KOTLIN).unwrap();
    let keys: Vec<(&str, RawKind)> = units.iter().map(|u| (u.key.as_str(), u.kind)).collect();
    let get = |k: &str| units.iter().find(|u| u.key == k).unwrap_or_else(|| panic!("no unit {k} in {keys:?}"));
    for f in [
        "<List<T>>.ext(Int,String...)",
        "top(Map<String,List<Int>>,(Int)->Unit)",
        "P.<init>(Int)",
        "P.z:get",
        "P.z:set",
        "P.m(Int)",
        "P.Companion.c()",
        "P.Inner.i()",
        "P.I.def()",
        "Obj.o()",
        "Color.f()",
    ] {
        assert_eq!(get(f).kind, RawKind::Func, "{f}");
        assert!(get(f).body.0 > 0, "{f}");
    }
    for h in ["class:P", "class:P.Companion", "class:P.Inner", "class:P.I", "class:Obj", "class:Color"] {
        assert_eq!(get(h).kind, RawKind::Class, "{h}");
    }
    // Property initializers, init blocks, constructor parameters, supertypes, enum entries and bodyless
    // members stay in the header; function bodies do not.
    let p = get("class:P");
    assert!(p.tokens.contains("println") && p.tokens.contains("Base") && p.tokens.contains("todo") && p.tokens.contains("\u{1}x\u{1}"));
    assert!(!p.tokens.contains("return") && !p.tokens.contains("field"), "{:?}", p.tokens);
    for n in ["P", "a", "b", "q", "z"] {
        assert!(p.names.contains(&n.to_string()), "{n} in {:?}", p.names);
    }
    assert!(get("class:Color").tokens.contains("GREEN"));
    // An entry with a body overrides members unseen by name: that header always counts. A plain enum keeps its entries as names.
    assert!(get("class:Color").names.is_empty());
    assert!(kotlin_units("enum class E {\n    A,\n    B\n}\n").unwrap()[0].names.contains(&"B".to_string()));
    // The range is the whole declaration, expression bodies included.
    assert_eq!(get("<List<T>>.ext(Int,String...)").body, (7, 7));
    assert_eq!(get("P.m(Int)").body, (25, 27));
    // Top-level properties, imports and the package line always count; so does every inline function.
    for k in ["val:K", "val:top", "inline:inl(T)", "inline:P.im()", "x:#1", "x:#2"] {
        let u = get(k);
        assert_eq!(u.kind, RawKind::Stmt, "{k}");
        assert!(u.names.is_empty(), "{k} must have no names so any change counts");
    }
}

#[test]
fn kotlin_functions_cover_default_arguments_and_expression_bodies() {
    let src = "fun f(\n    a: Int = compute(),\n) = a + 1\n";
    let units = kotlin_units(src).unwrap();
    assert_eq!(units.len(), 1);
    assert_eq!((units[0].key.as_str(), units[0].body), ("f(Int)", (1, 3)));
    let other = kotlin_units(&src.replace("compute()", "other()")).unwrap();
    assert_ne!(units[0].tokens, other[0].tokens, "a default-argument change is a change of the function");
}

#[test]
fn kotlin_units_ignore_comments_and_formatting_but_not_code() {
    let tokens = |s: &str| kotlin_units(s).unwrap().into_iter().map(|u| u.tokens).collect::<Vec<_>>();
    let a = tokens("fun f(): Int = 1\nclass S {\n    fun g(): Int = 2\n}\n");
    let b = tokens("// note\n/** docs */\nfun f(): Int =\n    1 // y\n/* outer /* nested */ still a comment */\nclass S {\n    fun g(): Int {\n        return 2\n    }\n}\n");
    assert_eq!(a.len(), b.len());
    assert_eq!(a[0], b[0]);
    assert_ne!(a, tokens("fun f(): Int = 2\nclass S {\n    fun g(): Int = 2\n}\n"));
    // Code after a nested comment still counts.
    let nested = |n: &str| tokens(&format!("fun f(): Int = 1 /* a /* b */ c */\nfun g(): Int = {n}\n"));
    assert_ne!(nested("1"), nested("2"));
    // So does a comment-looking string.
    assert_ne!(tokens("val s = \"// a\"\n"), tokens("val s = \"// b\"\n"));
}

#[test]
fn kotlin_adding_an_overload_changes_the_type_header() {
    let header = |s: &str| kotlin_units(s).unwrap().into_iter().find(|u| u.key == "class:S").unwrap().tokens;
    assert_ne!(header("class S {\n    fun f() {\n    }\n}\n"), header("class S {\n    fun f() {\n    }\n    fun f(a: Int) {\n    }\n}\n"));
    // Changing only a body leaves the header alone; a getter body is not header either.
    assert_eq!(header("class S {\n    fun f() {\n    }\n    val v: Int\n        get() = 1\n}\n"), header("class S {\n    fun f() {\n        g()\n    }\n    val v: Int\n        get() = 2\n}\n"));
}

#[test]
fn kotlin_header_holds_initializers_init_blocks_and_supertypes() {
    let header = |s: &str| kotlin_units(s).unwrap().into_iter().find(|u| u.key == "class:S").unwrap().tokens;
    let base = "open class S(val a: Int = 1) : Base() {\n    val q = 1\n    init {\n        run()\n    }\n}\n";
    for changed in [base.replace("= 1)", "= 2)"), base.replace("Base()", "Other()"), base.replace("val q = 1", "val q = 2"), base.replace("run()", "stop()")] {
        assert_ne!(header(base), header(&changed), "{changed}");
    }
}

#[test]
fn kotlin_inline_functions_are_always_counting_statements() {
    let units = kotlin_units("inline fun a() = 1\nfun b() = 2\nclass S {\n    inline fun c() = 3\n    inline val d: Int get() = 4\n}\n").unwrap();
    let kinds: Vec<(&str, RawKind)> = units.iter().map(|u| (u.key.as_str(), u.kind)).collect();
    for k in ["inline:a()", "inline:S.c()", "inline:S.d"] {
        assert!(kinds.contains(&(k, RawKind::Stmt)), "{k} in {kinds:?}");
    }
    assert!(kinds.contains(&("b()", RawKind::Func)));
    assert!(units.iter().filter(|u| u.key.starts_with("inline:")).all(|u| u.names.is_empty()));
}

#[test]
fn kotlin_with_a_syntax_error_has_no_units() {
    assert!(kotlin_units("class A {\n    fun f( {\n}\n").is_none());
}

#[test]
fn java_with_a_syntax_error_has_no_units() {
    assert!(java_units("class A { int f( { }").is_none());
}

#[test]
fn python_import_forms() {
    let src = "import os.path\nimport a.b as c\nfrom x.y import z, w as q\nfrom . import sib\nfrom ..up import thing\n";
    let got = python_imports(src);
    for want in ["abs:os.path", "abs:a.b", "abs:x.y", "abs:x.y.z", "abs:x.y.w", "rel:1:", "rel:1:sib", "rel:2:up", "rel:2:up.thing"] {
        assert!(got.contains(&want.to_string()), "missing {want} in {got:?}");
    }
}

#[test]
fn js_import_forms() {
    let src = "import a from './a';\nexport * from \"./b\";\nconst c = require('./c');\nconst d = await import('./d');\nvi.mock('./e');\njest.mock('../f');\n";
    let got = js_imports(Lang::TypeScript, src);
    for want in ["./a", "./b", "./c", "./d", "./e", "../f"] {
        assert!(got.contains(&want.to_string()), "missing {want} in {got:?}");
    }
}

#[test]
fn fingerprint_ignores_comments_and_format() {
    let a = token_stream(Lang::Python, "def f(x):\n    return x+1  # hi\n").unwrap();
    let b = token_stream(Lang::Python, "def f(x):\n    # note\n    return x + 1\n").unwrap();
    let c = token_stream(Lang::Python, "def f(x):\n    return x+2\n").unwrap();
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn python_unit_split() {
    let src = "import os
LIMIT = 5

def f(x):
    return x + LIMIT

@deco
def g():
    return 1

class C(Base):
    attr = 1

    def m(self):
        return f(1)

    class Inner:
        def n(self): pass

if __name__ == \"__main__\":
    f(2)
";
    let units = python_units(src).unwrap();
    let keys: Vec<&str> = units.iter().map(|u| u.key.as_str()).collect();
    assert_eq!(keys, vec!["x:#1", "n:LIMIT", "f", "sig:g", "g", "class:C", "C.m", "class:C.Inner", "C.Inner.n"]);
    let f = units.iter().find(|u| u.key == "f").unwrap();
    assert!(f.refs.contains(&"LIMIT".to_string()));
    assert_eq!(f.kind, RawKind::Func);
    assert_eq!(f.body, (5, 5));
    let c = units.iter().find(|u| u.key == "class:C").unwrap();
    assert!(c.refs.contains(&"attr".to_string()) && !c.refs.contains(&"f".to_string()), "method bodies are not part of the header");
    let g = units.iter().find(|u| u.key == "g").unwrap();
    assert!(g.refs.contains(&"deco".to_string()), "decorators belong to the function unit");
}

#[test]
fn python_units_detect_edits_precisely() {
    let a = "def f():\n    return 1\n\ndef g():\n    return 2\n";
    let b = "def f():\n    return 1\n\ndef g():\n    return 3\n";
    let ua = python_units(a).unwrap();
    let ub = python_units(b).unwrap();
    assert_eq!(ua[0].tokens, ub[0].tokens);
    assert_ne!(ua[1].tokens, ub[1].tokens);
    assert!(python_units("def broken(:\n").is_none());
}

#[test]
fn js_unit_split() {
    let src = "import { a } from './a';\nexport const LIMIT = 5;\nexport function used(x: number): number { return x + LIMIT; }\nexport const arrow = (x: number) => x + 1;\nexport class Svc {\n  static L = 'a';\n  run() { return used(1); }\n  get v() { return 1; }\n}\nexport default function dflt() { return 3; }\nexport * from './b';\nexport interface Opts { a: string }\n";
    let units = js_units(Lang::TypeScript, src).unwrap();
    let keys: Vec<(&str, RawKind)> = units.iter().map(|u| (u.key.as_str(), u.kind)).collect();
    assert_eq!(
        keys,
        vec![
            ("x:#1", RawKind::Stmt),
            ("n:LIMIT", RawKind::Stmt),
            ("used", RawKind::Func),
            ("arrow", RawKind::Func),
            ("class:Svc", RawKind::Class),
            ("Svc.run", RawKind::Func),
            ("dflt", RawKind::Func),
            ("x:#2", RawKind::Stmt),
            ("type:Opts", RawKind::Type),
        ]
    );
    let star = units.iter().find(|u| u.key == "x:#2").unwrap();
    assert!(star.refs.contains(&"*".to_string()));
    let used = units.iter().find(|u| u.key == "used").unwrap();
    assert!(used.refs.contains(&"LIMIT".to_string()));
    let hdr = units.iter().find(|u| u.key == "class:Svc").unwrap();
    assert!(hdr.refs.contains(&"v".to_string()) && !hdr.refs.contains(&"used".to_string()), "getter stays in the header, method body does not");
}

#[test]
fn js_units_detect_edits_precisely() {
    let a = "export function f() { return 1; }\nexport function g() { return 2; } // note\n";
    let b = "export function f() { return 1; }\nexport function g() { return 3; }\n";
    let ua = js_units(Lang::JavaScript, a).unwrap();
    let ub = js_units(Lang::JavaScript, b).unwrap();
    assert_eq!(ua[0].tokens, ub[0].tokens);
    assert_ne!(ua[1].tokens, ub[1].tokens);
    assert!(js_units(Lang::JavaScript, "function (").is_none());
}

#[test]
fn python_dotted_strings_and_pytest_plugins() {
    let src = "import pytest\npytest_plugins = [\"tests.plugin\", \"plain\"]\nX = mock.patch(\"app.services.send\")\nY = \"not a path\"\nZ = \"v1.2\"\n";
    let got = python_imports(src);
    assert!(got.contains(&"abs:tests.plugin".to_string()) && got.contains(&"abs:plain".to_string()), "{got:?}");
    assert!(got.contains(&"str:app.services.send".to_string()), "{got:?}");
    assert!(!got.iter().any(|g| g.contains("not a path")));
}

#[test]
fn semantic_comments_stay_in_fingerprints() {
    let a = token_stream(Lang::JavaScript, "/** @jest-environment node */\nconst a = 1;\n").unwrap();
    let b = token_stream(Lang::JavaScript, "/** @jest-environment jsdom */\nconst a = 1;\n").unwrap();
    let c = token_stream(Lang::JavaScript, "/** just a note */\nconst a = 1;\n").unwrap();
    let d = token_stream(Lang::JavaScript, "const a = 1;\n").unwrap();
    assert_ne!(a, b);
    assert_eq!(c, d);
    let p1 = token_stream(Lang::Python, "# -*- coding: latin-1 -*-\nx = 1\n").unwrap();
    let p2 = token_stream(Lang::Python, "# -*- coding: utf-8 -*-\nx = 1\n").unwrap();
    assert_ne!(p1, p2);
}

#[test]
fn import_equals_require_and_mock_variants() {
    let got = js_imports(Lang::TypeScript, "import x = require('./a');\njest.unstable_mockModule('./b', () => ({}));\nvi.unmock('./c');\n");
    for want in ["./a", "./b", "./c"] {
        assert!(got.contains(&want.to_string()), "missing {want} in {got:?}");
    }
}

#[test]
fn python_default_arguments_and_decorators_are_import_time_units() {
    let a = python_units("def f(x=compute(1)):\n    return x\n").unwrap();
    let b = python_units("def f(x=compute(2)):\n    return x\n").unwrap();
    let sa = a.iter().find(|u| u.key == "sig:f").expect("defaults get a sig unit");
    let sb = b.iter().find(|u| u.key == "sig:f").unwrap();
    assert_ne!(sa.tokens, sb.tokens);
    assert!(python_units("def g(x):\n    return x\n").unwrap().iter().all(|u| u.key != "sig:g"));
}

const GO: &str = "package svc

import (
	\"fmt\"
)

const Limit = 5

// Svc runs things.
type Svc struct {
	Base
	n int
}

type Stack[T any] struct{ items []T }

// Used does work.
//go:noinline
func Used(x int) int {
	return x + Limit
}

func Empty() {}

func init() { fmt.Println(1) }

func (s *Svc) Run() int {
	return s.n
}

func (s Svc) Name() string { return \"n\" }

func (s *Stack[T]) Push(x T) {
	s.items = append(s.items, x)
}
";

#[test]
fn go_units_split_functions_methods_types_and_statements() {
    let units = go_units(GO).unwrap();
    let keys: Vec<(&str, RawKind)> = units.iter().map(|u| (u.key.as_str(), u.kind)).collect();
    let get = |k: &str| units.iter().find(|u| u.key == k).unwrap_or_else(|| panic!("{k} in {keys:?}"));
    for f in ["Used", "(*Svc).Run", "(Svc).Name", "(*Stack).Push"] {
        assert_eq!(get(f).kind, RawKind::Func, "{f}");
    }
    // The doc comment and directive are part of the range: lines 17 to 21.
    assert_eq!(get("Used").body, (17, 21));
    assert_eq!(GO.lines().nth(16).unwrap(), "// Used does work.");
    assert_eq!(get("(*Svc).Run").body, (27, 29));
    assert_eq!(get("(Svc).Name").body, (31, 31));
    assert!(get("Used").tokens.contains("//go:noinline"), "directives are code");
    assert!(get("Used").refs.contains(&"Limit".to_string()));
    // Types are headers: fields, embedded types and the declared method set.
    let svc = get("class:Svc");
    assert_eq!(svc.kind, RawKind::Class);
    for n in ["Svc", "Base", "n"] {
        assert!(svc.names.contains(&n.to_string()), "{n} in {:?}", svc.names);
    }
    assert!(svc.tokens.contains("(*Svc).Run") && svc.tokens.contains("(Svc).Name"));
    assert_eq!(get("class:Stack").kind, RawKind::Class);
    assert!(!svc.tokens.contains("return"), "bodies are not in the header");
    // Everything else always counts: imports, package, const, init, a function with no statements.
    let stmts: Vec<&RawUnit> = units.iter().filter(|u| u.kind == RawKind::Stmt).collect();
    assert!(stmts.iter().all(|u| u.names.is_empty()));
    for t in ["package", "fmt", "Limit", "Empty", "Println"] {
        assert!(stmts.iter().any(|u| u.tokens.contains(t)), "{t} in a statement unit");
    }
    assert!(units.iter().all(|u| u.key != "init" && u.key != "Empty"));
}

#[test]
fn go_units_ignore_comments_and_formatting_but_not_code() {
    let tokens = |s: &str| go_units(s).unwrap().into_iter().map(|u| u.tokens).collect::<Vec<_>>();
    let a = tokens("package p\nfunc f() int { return 1 }\ntype S struct{}\nfunc (S) g() int { return 2 }\n");
    let b = tokens("package p\n// note\n// docs\nfunc f() int {\n\t/* x */ return 1 // y\n}\ntype S struct{}\nfunc (S) g() int {\n\treturn 2\n}\n");
    assert_eq!(a, b);
    assert_ne!(a, tokens("package p\nfunc f() int { return 2 }\ntype S struct{}\nfunc (S) g() int { return 2 }\n"));
    assert_ne!(a, tokens("package p\nfunc f() int { return 1 }\ntype S struct{}\nfunc (S) g() int { return 3 }\n"));
    // A directive is code.
    assert_ne!(a, tokens("package p\n//go:noinline\nfunc f() int { return 1 }\ntype S struct{}\nfunc (S) g() int { return 2 }\n"));
}

#[test]
fn go_adding_a_method_changes_the_type_header() {
    let header = |s: &str| go_units(s).unwrap().into_iter().find(|u| u.key == "class:S").unwrap().tokens;
    assert_ne!(header("package p\ntype S struct{}\nfunc (S) f() { g() }\n"), header("package p\ntype S struct{}\nfunc (S) f() { g() }\nfunc (S) h() { g() }\n"));
    // A method declared in another file changes the method-set statement of that file.
    let sets = |s: &str| go_units(s).unwrap().into_iter().filter(|u| u.kind == RawKind::Stmt && u.tokens.starts_with("methods:")).map(|u| u.tokens).collect::<Vec<_>>();
    assert_ne!(sets("package p\nfunc (S) f() { g() }\n"), sets("package p\nfunc (S) f() { g() }\nfunc (S) h() { g() }\n"));
}

#[test]
fn go_files_the_grammar_cannot_split_have_no_units() {
    assert!(go_units("package p\nfunc f( {").is_none(), "syntax error");
    assert!(go_units("//go:build linux\n\npackage p\nfunc f() { g() }\n").is_none(), "build tag");
    assert!(go_units("// +build linux\n\npackage p\nfunc f() { g() }\n").is_none(), "old build tag");
    assert!(go_units("package p\nimport \"C\"\nfunc f() { g() }\n").is_none(), "cgo");
    assert!(go_units("package p\n//export F\nfunc F() { g() }\n").is_none(), "cgo export");
    assert!(go_units("package p\n//line foo.go:10\nfunc f() { g() }\n").is_none(), "line directive");
    assert!(go_units("package p\nfunc f() {\n\t/*line x.go:1*/ g()\n}\n").is_none(), "line directive in a body");
    assert!(go_units("package p\nfunc f() { g() }\n").is_some());
}

#[test]
fn go_duplicate_keys_and_statement_less_functions() {
    let units = go_units("package p\nfunc f() { a() }\nfunc f() { b() }\nfunc e() {\n\t// nothing\n}\nfunc d()\n").unwrap();
    let funcs: Vec<&str> = units.iter().filter(|u| u.kind == RawKind::Func).map(|u| u.key.as_str()).collect();
    assert_eq!(funcs, vec!["f", "f#2"], "functions with no statements are statements, never skippable");
}

#[test]
fn go_detached_directives_count() {
    let units = go_units("package p\n\n//go:linkname f runtime.f\n\nfunc g() { h() }\n").unwrap();
    assert!(units.iter().any(|u| u.kind == RawKind::Stmt && u.tokens.contains("linkname")));
}

const ANY: &str = "trimtest:any";

#[test]
fn broken_python_reaches_everything() {
    let imps = python_imports("import a\ndef f(:\n    pass\n");
    assert!(imps.contains(&ANY.to_string()), "{imps:?}");
    assert!(imps.contains(&"abs:a".to_string()));
}

#[test]
fn valid_python_has_no_wildcard() {
    assert!(!python_imports("import a\nfrom . import b\n").contains(&ANY.to_string()));
}

#[test]
fn broken_js_reaches_everything() {
    for lang in [Lang::JavaScript, Lang::TypeScript, Lang::Tsx] {
        let imps = js_imports(lang, "import a from './a';\nfunction f( {\n");
        assert!(imps.contains(&ANY.to_string()), "{lang:?} {imps:?}");
    }
}

#[test]
fn valid_js_has_no_wildcard() {
    assert!(!js_imports(Lang::TypeScript, "import a from './a';\nexport const x = 1;\n").contains(&ANY.to_string()));
}

#[test]
fn python_string_cap_reaches_everything() {
    let few: String = (0..400).map(|i| format!("x = 'a.m{i}'\n")).collect();
    assert!(!python_imports(&few).contains(&ANY.to_string()));
    let many: String = (0..401).map(|i| format!("x = 'a.m{i}'\n")).collect();
    assert!(python_imports(&many).contains(&ANY.to_string()));
}

/// The modules a file declares tests with: decides between two runners that both match its name.
#[test]
fn js_test_modules_names_what_declares_the_tests() {
    let of = |src: &str| js_test_modules(Lang::JavaScript, src).map(|m| m.into_iter().collect::<Vec<_>>().join(" "));
    let is = |src: &str, want: &str| assert_eq!(of(src).as_deref(), Some(want), "{src}");
    is("import test from 'node:test';\ntest('a', () => {});", "node:test");
    is("import { describe, it as spec } from 'node:test';\ndescribe('a', () => { spec('b', () => {}); });", "node:test");
    is("import * as t from 'node:test';\nt.test.only('a', () => {});", "node:test");
    is("const { test } = require('node:test');\ntest.skip('a', () => {});", "node:test");
    is("const { test: t } = await import('bun:test');\nt('a', () => {});", "bun:test");
    is("Deno.test('a', () => {});", "Deno");
    // Imported for something else, or not at all.
    is("import { mock } from 'node:test';\nmock.fn();", "");
    is("import t from 'node:test';\nt.mock.fn();", "");
    is("import { test } from 'node:test';\nexport { test };", "");
    is("// import test from 'node:test'\ntest('a', () => {});", "");
    // Another module's test functions are listed too, whatever it is called.
    is("import t from 'node:test';\nimport { test } from './fixtures';\nt.mock.fn(); test('a', () => {});", "./fixtures");
    is("import { it } from 'node:test';\nimport { test as base } from '@playwright/test';\nit('a', () => {}); base.extend({});", "@playwright/test node:test");
    is("import t from 'node:test';\nimport * as pw from '@playwright/test';\nt('a', () => {}); pw.test('b', () => {});", "@playwright/test node:test");
    is("import t from 'node:test';\nimport * as pw from '@playwright/test';\nt('a', () => pw.chromium.launch());", "node:test");
    assert_eq!(of("import t from 'node:test'; t('a', () => {"), None);
}

/// Found on zod, whose core files all use them: the grammar predates TypeScript's `in`/`out` markers on type
/// parameters, and a file that does not parse is assumed to import everything.
#[test]
fn variance_annotations_parse() {
    for src in [
        "import a from './a';\nexport interface Box<out T = unknown, in out U extends string = string> { v: T }\n",
        "import a from './a';\nexport interface Box<\n  // what comes out\n  out T,\n  /** both, in one */ in out U,\n> { v: T }\n",
        "import a from './a';\nexport type F<in T> = (x: T) => void;\nexport class C<const out T> { f() { return [1, out in a]; } }\n",
    ] {
        for lang in [Lang::TypeScript, Lang::Tsx] {
            assert_eq!(js_imports(lang, src), vec!["./a".to_string()], "{src}");
        }
        assert!(js_imports(Lang::JavaScript, src).contains(&ANY.to_string()), "not JavaScript: {src}");
    }
    // Any other mistake in the file still counts.
    let broken = "import a from './a';\nexport interface Box<out T> { v: T }\nfunction f( {\n";
    assert!(js_imports(Lang::TypeScript, broken).contains(&ANY.to_string()));
}

/// Adding or changing a marker can fail a type check, so it is a change of that unit and of no other.
#[test]
fn a_changed_variance_annotation_is_a_changed_unit() {
    let units = |marker: &str| js_units(Lang::TypeScript, &format!("export type F<{marker}T> = (x: T) => void;\nexport function g() {{ return 1; }}\n")).unwrap();
    let (plain, marked, other) = (units(""), units("in "), units("in out "));
    let differing = |a: &[RawUnit], b: &[RawUnit]| a.iter().zip(b).filter(|(x, y)| x.tokens != y.tokens).count();
    assert_eq!((plain.len(), marked.len()), (other.len(), other.len()));
    assert_eq!(differing(&plain, &marked), 1);
    assert_eq!(differing(&marked, &other), 1);
}

/// Found on zod: every schema is `export const $ZodX = $constructor("$ZodX", (inst, def) => { .. })`, so an edit inside
/// one looked like a change to code that every test runs on import.
#[test]
fn a_callback_of_a_top_level_call_is_a_unit_of_its_own() {
    let src =
        |body: &str, arg: &str| format!("export const T: Make = make({arg}, (inst) => {{\n  {body}\n}}, {{ on: 1 }});\nregister(function () {{\n  go();\n}});\nconst one = make((x) => x + 1);\n");
    let units = |body: &str, arg: &str| js_units(Lang::TypeScript, &src(body, arg)).unwrap();
    let base = units("inst.a = helper;", "'T'");
    let found: Vec<(&str, RawKind, (u32, u32))> = base.iter().map(|u| (u.key.as_str(), u.kind, u.body)).collect();
    assert_eq!(found, vec![("n:T", RawKind::Stmt, (0, 0)), ("n:T>1", RawKind::Func, (2, 2)), ("x:#1", RawKind::Stmt, (0, 0)), ("x:#1>1", RawKind::Func, (5, 5)), ("n:one", RawKind::Stmt, (0, 0))]);
    assert!(base[1].refs.contains(&"helper".to_string()) && !base[0].refs.contains(&"helper".to_string()));
    let changed = |other: Vec<RawUnit>| -> Vec<String> { base.iter().zip(other).filter(|(a, b)| a.tokens != b.tokens).map(|(a, _)| a.key.clone()).collect() };
    assert_eq!(changed(units("inst.a = other;", "'T'")), ["n:T>1"]);
    assert_eq!(changed(units("inst.a = helper;", "'U'")), ["n:T"]);
    // Adding or removing a callback changes the statement that holds it.
    let without = js_units(Lang::TypeScript, "export const T: Make = make('T', , { on: 1 });\n").map_or_else(String::new, |u| u[0].tokens.clone());
    assert_ne!(base[0].tokens, without);
}

#[test]
fn a_decorator_is_told_from_a_mention_of_one() {
    let has = |src| js_has_decorator(Lang::TypeScript, src);
    assert!(has("@Injectable()\nexport class A {}\n"));
    assert!(has("class A { constructor(@Inject() a: B) {} }\n"));
    assert!(has("class A { @Prop b: B; }\n"));
    assert!(!has("/**\n * @deprecated\n */\nexport const a = 'x@y';\n"));
    assert!(has("export const = ( @"), "a file that does not parse may hold one");
}

#[test]
fn types_are_units_that_never_run() {
    let before = js_units(Lang::TypeScript, "export const T = 1;\nenum E { A }\n").unwrap();
    let after =
        js_units(Lang::TypeScript, "import type { X } from './x';\nexport interface T { a: X }\nexport type U = T;\nexport type { V } from './v';\nexport const T = 1;\nenum E { A }\n").unwrap();
    let kinds: Vec<(&str, RawKind)> = after.iter().map(|u| (u.key.as_str(), u.kind)).collect();
    assert_eq!(kinds, vec![("type:#", RawKind::Type), ("type:T", RawKind::Type), ("type:U", RawKind::Type), ("type:##2", RawKind::Type), ("n:T", RawKind::Stmt), ("n:E", RawKind::Stmt)]);
    // The constant and the enum keep their keys and their content.
    for u in before {
        assert!(after.iter().any(|v| v.key == u.key && v.tokens == u.tokens), "{}", u.key);
    }
    // Neither do overloads, which come before the function they describe.
    let kinds = |src: &str| js_units(Lang::TypeScript, src).unwrap().iter().map(|u| (u.key.clone(), u.kind)).collect::<Vec<_>>();
    let f = |k: &str, kind| (k.to_string(), kind);
    assert_eq!(
        kinds("export function f(a: 1): 1;\nexport function f(a: 2): 2;\nexport function f(a: any) { return a; }\nrun();\n"),
        [f("type:f", RawKind::Type), f("type:f#2", RawKind::Type), f("f", RawKind::Func), f("x:#1", RawKind::Stmt)]
    );
    // A module that is only imported for its types is still loaded for the rest of the list.
    assert_eq!(js_units(Lang::TypeScript, "import { type X, y } from './x';\n").unwrap()[0].kind, RawKind::Stmt);
}

#[test]
fn module_functions_in_source_order() {
    let src = "import type { Q } from './q';\nexport * from './all';\nexport * as ns from './ns';\nexport { a, type B, c as d } from './abc';\nexport interface I { f(): void }\nexport function f() { return () => 1; }\nexport const T = make('T', (inst) => {\n  inst.f = () => 2;\n}), other = 3;\nconst o = { m() {}, p: () => 4 };\nlet g = async () => {};\n";
    let got = js_module_functions(Lang::TypeScript, src).unwrap();
    assert_eq!(got.exports, 1 + 2 + 1 + 2);
    let named = |n: &str| Some(n.to_string());
    assert_eq!(got.functions, vec![(named("f"), None), (named(""), named("n:T,other>1")), (None, None), (None, None), (named("g"), None)]);
    for hidden in ["class A {}", "enum E { A }", "namespace N { export const x = 1 }", "const C = class {}", "vi.mock('./a', () => ({}))"] {
        assert_eq!(js_module_functions(Lang::TypeScript, &format!("{src}{hidden}\n")), None, "{hidden}");
    }
}

#[test]
fn a_package_is_used_only_where_one_of_its_exports_is() {
    let used = |src: &str| js_package_use(src, &["esbuild", "vite"], &["transform", "defineConfig"]).map(|(at, name)| (src[..at].matches('\n').count() + 1, name));
    for (src, name) in [
        ("import { build } from 'esbuild';\nbuild({});", "build"),
        ("import { build as b } from 'esbuild';\nrun(b);", "b"),
        ("import esbuild from 'esbuild';\nesbuild.build({});", "esbuild"),
        ("import * as e from 'esbuild';\ne.context({});", "e"),
        ("import * as e from 'esbuild';\nconst { build } = e;", "e"),
        ("const { build } = require('esbuild');\nbuild({});", "build"),
        ("const { build: b } = await import('esbuild');\nb({});", "b"),
        ("const e = require('esbuild');\ne['build']({});", "e"),
        ("import { build } from 'esbuild';\nexport const View = () => <A b={build} />;", "build"),
    ] {
        assert_eq!(used(src), Some((2, name.to_string())), "{src}");
    }
    for src in ["require('esbuild').buildSync({});", "import('esbuild').then((e) => e.build({}));", "export { build } from 'esbuild';", "export * from 'esbuild';"] {
        assert!(used(src).is_some(), "{src}");
    }
    for src in [
        "import { build } from 'esbuild';",
        "import { build } from 'esbuild';\n// build it\nrun('build', { build: true });\ntype B = typeof build;",
        "import type { build } from 'esbuild';\nbuild();",
        "import { type BuildOptions, transform } from 'esbuild';\ntransform('a');",
        "import * as e from 'esbuild';\ne.transform('a');",
        "import { defineConfig } from 'vite';\nexport default defineConfig({ build: {} });",
        "require('esbuild').transform('a');",
        "import { build } from './esbuild';\nbuild();",
        "vi.mock('esbuild');",
        "export { transform } from 'esbuild';",
    ] {
        assert_eq!(used(src), None, "{src}");
    }
}

#[test]
fn a_remembered_answer_is_never_given_for_another_source_or_language() {
    let (a, b) = ("import x from './a';", "import y from './b';");
    for _ in 0..2 {
        assert_eq!(crate::js_imports(crate::Lang::JavaScript, a), ["./a"]);
        assert_eq!(crate::js_imports(crate::Lang::JavaScript, b), ["./b"]);
        assert_ne!(crate::token_stream(crate::Lang::JavaScript, a), crate::token_stream(crate::Lang::JavaScript, b));
    }
    let typed = "const x: number = 1;";
    assert_eq!(crate::token_stream(crate::Lang::JavaScript, typed), None);
    assert!(crate::token_stream(crate::Lang::TypeScript, typed).is_some());
    assert_eq!(crate::token_stream(crate::Lang::JavaScript, typed), None);
}
