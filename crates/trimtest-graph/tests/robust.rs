//! What a file holds must not stop trimtest: broken, cut, very deep and very long source has to come back as "cannot be
//! read" (callers then select more tests), in reasonable time and without a panic or a stack overflow.
use proptest::prelude::*;
use std::time::{Duration, Instant};
use trimtest_graph::*;

const LANGS: [Lang; 10] = [Lang::Python, Lang::JavaScript, Lang::TypeScript, Lang::Tsx, Lang::Java, Lang::Dart, Lang::Rust, Lang::Swift, Lang::Go, Lang::Kotlin];

/// Everything this crate can extract from a file of the language. Returns whether the file could be split into units.
fn extract(lang: Lang, src: &str) -> bool {
    let _ = token_stream(lang, src);
    match lang {
        Lang::Python => {
            let _ = (python_imports(src), python_without_prose(src));
            python_units(src).is_some()
        }
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
            let _ = (js_imports(lang, src), js_test_modules(lang, src), js_module_functions(lang, src), js_has_decorator(lang, src));
            let _ = (js_config(lang, src), js_dirname_consts(lang, src), js_test_includes(lang, src));
            js_units(lang, src).is_some()
        }
        Lang::Java => java_units(src).is_some(),
        Lang::Dart => dart_units(src).is_some(),
        Lang::Rust => rust_units(src).is_some(),
        Lang::Go => go_units(src).is_some(),
        Lang::Kotlin => kotlin_units(src).is_some(),
        Lang::Swift => {
            let _ = (swift_symbols(src), swift_suites(src), swift_xctest_names(src));
            swift_units(src).is_some()
        }
    }
}

/// A small valid file, and how to nest in the language: `(before, open, middle, close, after)`.
fn sample(lang: Lang) -> (&'static str, Vec<[&'static str; 5]>) {
    let sum = |before, after| [before, "1+", "1", "", after];
    match lang {
        Lang::Python => (
            "import os.path\nfrom . import a as b\n\n@deco(1)\nclass C(b.D):\n    \"\"\"Doc.\"\"\"\n    x: int = 1\n\n    def f(self, *a, **k):\n        return f\"{self.x!r} {a}\"\n",
            vec![sum("x = ", "\n"), ["x = ", "(", "1", ")", "\n"], ["x = ", "[", "", "]", "\n"], ["x = ", "f\"{", "1", "}\"", "\n"]],
        ),
        Lang::JavaScript => (
            "import a, { b as c } from './a.js';\nexport default class D extends a.B {\n  #p = `x${c(1)}`;\n  get q() { return this.#p?.r ?? /[/]x/g; }\n}\nconst { m, ...n } = require('m');\n",
            vec![sum("x = ", ";"), ["x = ", "[", "", "]", ";"], ["", "{", "", "}", ""], ["x = ", "`${", "1", "}`", ";"], ["", "function f(){", "", "}", ""]],
        ),
        Lang::TypeScript => (
            "import type { A } from './a';\nexport interface I<in out T extends A = A> { x?: T[]; }\n@dec() export class C<T> implements I<T> { constructor(private x: T[]) {} }\nenum E { A = 1 }\n",
            vec![sum("let x: number = ", ";"), ["let x: ", "Array<", "A", ">", ";"], ["", "namespace a {", "", "}", ""]],
        ),
        Lang::Tsx => ("import { A } from './a';\nexport const V = ({ x }: { x: string }) => <A b={x} {...x}><>t {x}</></A>;\n", vec![sum("let x = ", ";"), ["let x = ", "<a>", "", "</a>", ";"]]),
        Lang::Java => (
            "package a.b;\nimport java.util.*;\n@Deprecated\npublic class C<T> extends D implements E {\n  int x = 1;\n  C() { this(1); }\n  <U> U f(T t) throws F { return t -> \"s\" + t; }\n}\n",
            vec![sum("class A { int x = ", "; }"), ["class A { int x = ", "(", "1", ")", "; }"], ["", "class A{", "", "}", ""]],
        ),
        Lang::Dart => (
            "import 'a.dart' as a;\npart 'b.dart';\nclass C<T> extends a.D with M {\n  final int x = 1;\n  C.named(this.y) : super();\n  int get z => x + 1;\n  Future<void> f({int? b}) async { await g('$b ${x + 1}'); }\n}\n",
            vec![sum("var x = ", ";"), ["var x = ", "[", "", "]", ";"], ["void f() ", "{", "", "}", ""]],
        ),
        Lang::Rust => (
            "use a::{b, c as d};\n#[cfg(test)]\nmod t {\n    impl<'a, T: Fn() -> u8> X for Y<'a, T> {\n        fn f(&self) -> u8 { m!(1, r#\"s\"#) }\n    }\n}\nconst Z: u8 = b'a';\n",
            vec![sum("const X: i32 = ", ";"), ["const X: i32 = ", "(", "1", ")", ";"], ["", "mod a{", "", "}", ""]],
        ),
        Lang::Swift => (
            "import A\n#if os(macOS)\n@objc final class C: D, E {\n    let x: Int = .init(1)\n    var y: Int { x + 1 }\n    init?(_ a: Int) { guard let b = a.c else { return nil } }\n    func f(by n: Int) -> String { \"\\(n) \\(y)\" }\n}\n#endif\nextension C.G where T == Int { static func == (a: G, b: G) -> Bool { true } }\n",
            vec![sum("let x = ", "\n"), ["let x = ", "(", "1", ")", "\n"], ["let x = ", "[", "", "]", "\n"], ["", "class A{", "", "}", ""]],
        ),
        Lang::Go => (
            "package a\n\nimport (\n\t\"fmt\"\n\tb \"c/d\"\n)\n\ntype T struct{ b.X }\n\nfunc (t *T) F(x ...int) (y int, err error) {\n\tfmt.Println(`r`, 'c', t)\n\treturn\n}\n",
            vec![sum("package a\nvar x = ", "\n"), ["package a\nvar x = ", "(", "1", ")", "\n"], ["package a\nfunc f() ", "{", "", "}", "\n"]],
        ),
        Lang::Kotlin => (
            "package a\nimport b.C as D\n@Test\nclass E(val x: Int = 1) : D(), F by g {\n    inline fun <reified T> f(a: T): String = \"$a ${x + 1}\"\n    companion object { const val Y = \"\"\"r\"\"\" }\n}\nfun String.h() = run { it }\n",
            vec![sum("val x = ", "\n"), ["val x = ", "(", "1", ")", "\n"], ["", "class A{\n", "", "}\n", ""]],
        ),
    }
}

/// Run on the 1 MB of stack the main thread has on Windows (a debug build needs more per call than a release).
fn on_a_small_stack(f: impl FnOnce() + Send + 'static) {
    let size = if cfg!(debug_assertions) { 8 << 20 } else { 1 << 20 };
    std::thread::Builder::new().stack_size(size).spawn(f).unwrap().join().unwrap();
}

#[test]
fn the_samples_are_valid() {
    for lang in LANGS {
        assert!(token_stream(lang, sample(lang).0).is_some(), "{lang:?}");
    }
}

/// 590 bytes that keep the Kotlin grammar's error recovery busy for minutes.
#[test]
fn error_recovery_without_end_is_stopped() {
    let src = include_str!("data/kotlin-endless-recovery.kt.txt");
    let start = Instant::now();
    assert!(!extract(Lang::Kotlin, src));
    assert!(start.elapsed() < Duration::from_secs(60), "took {:?}", start.elapsed());
}

#[test]
fn nesting_of_any_depth_does_not_overflow_the_stack() {
    on_a_small_stack(|| {
        for lang in LANGS {
            for [before, open, middle, close, after] in sample(lang).1 {
                let nested = |n: usize| format!("{before}{}{middle}{}{after}", open.repeat(n), close.repeat(n));
                assert!(token_stream(lang, &nested(50)).is_some(), "{lang:?} {open}: 50 levels are read");
                for n in [200, 450, 900, 20_000] {
                    extract(lang, &nested(n));
                }
            }
        }
    });
}

/// Some scanners read to the end of the file for every `/*` or name that may start something, and the parser counts each
/// of those as one step.
#[test]
fn long_runs_of_one_token_are_not_quadratic() {
    on_a_small_stack(|| {
        for lang in LANGS {
            for token in ["/*", " K", "\"", "(", "<", "1= ", "#", "a\n"] {
                let start = Instant::now();
                token_stream(lang, &token.repeat(40_000 / token.len()));
                assert!(start.elapsed() < Duration::from_secs(20), "{lang:?} {token:?} took {:?}", start.elapsed());
            }
        }
    });
}

/// Looking up a parent or a sibling from the root for every name made this quadratic in the depth of the sum.
#[test]
fn long_swift_expressions_take_linear_time() {
    on_a_small_stack(|| {
        let line = format!("let x = a{}\n", " + a.b".repeat(900));
        let src = line.repeat(30);
        let start = Instant::now();
        assert!(extract(Lang::Swift, &src));
        assert!(start.elapsed() < Duration::from_secs(20), "took {:?}", start.elapsed());
    });
}

#[derive(Debug, Clone)]
enum Edit {
    Insert(prop::sample::Index, &'static str),
    Remove(prop::sample::Index, usize),
    Copy(prop::sample::Index, prop::sample::Index, usize),
    Cut(prop::sample::Index),
}

fn edit() -> impl Strategy<Value = Edit> {
    let at = any::<prop::sample::Index>;
    let token = prop::sample::select(vec![
        "{", "}", "(", ")", "[", "]", "<", ">", "\"", "'", "`", "\"\"\"", "/*", "*/", "//", "#", "\\", "\n", "\0", "é", "\u{2028}", "😀", "${", "\\(", "@", ".", ",", "=", ";", ":", "0",
    ]);
    prop_oneof![
        4 => (at(), token).prop_map(|(i, t)| Edit::Insert(i, t)),
        3 => (at(), 1usize..30).prop_map(|(i, n)| Edit::Remove(i, n)),
        2 => (at(), at(), 1usize..60).prop_map(|(i, j, n)| Edit::Copy(i, j, n)),
        1 => at().prop_map(Edit::Cut),
    ]
}

fn apply(src: &str, edits: &[Edit]) -> String {
    let mut s: Vec<char> = src.chars().collect();
    for e in edits {
        let place = |i: &prop::sample::Index| i.index(s.len() + 1);
        match e {
            Edit::Insert(i, t) => {
                let at = place(i);
                s.splice(at..at, t.chars());
            }
            Edit::Remove(i, n) => {
                let at = place(i);
                s.drain(at..(at + n).min(s.len()));
            }
            Edit::Copy(i, j, n) => {
                let (from, to) = (place(i), place(j));
                let part = s[from..(from + n).min(s.len())].to_vec();
                s.splice(to..to, part);
            }
            Edit::Cut(i) => s.truncate(place(i)),
        }
    }
    s.into_iter().collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, failure_persistence: None, max_shrink_iters: 200, ..ProptestConfig::default() })]

    /// A file someone is in the middle of editing.
    #[test]
    fn edited_files_never_panic_or_hang(lang in prop::sample::select(LANGS.to_vec()), edits in proptest::collection::vec(edit(), 1..8)) {
        let src = apply(sample(lang).0, &edits);
        let start = Instant::now();
        extract(lang, &src);
        prop_assert!(start.elapsed() < Duration::from_secs(60), "{:?} took {:?}:\n{}", lang, start.elapsed(), src);
    }
}
