//! Import / unit extraction properties: never panic on garbage or truncated files, and every
//! generated import is found (a missed import is a missed test).
//!
//! The `ANY_SPEC` ("trimtest:any") wildcard is not produced by this crate: adapters add it (see
//! `trimtest-adapters`), so "parse error implies wildcard" cannot be asserted here.
use proptest::prelude::*;
use trimtest_graph::{dart_units, go_units, java_units, js_imports, js_units, kotlin_units, python_imports, python_units, rust_units, swift_units, Lang};

const JS_LANGS: [Lang; 3] = [Lang::JavaScript, Lang::TypeScript, Lang::Tsx];

fn all_extractors(src: &str) {
    let _ = python_imports(src);
    let _ = python_units(src);
    for l in JS_LANGS {
        let _ = js_imports(l, src);
        let _ = js_units(l, src);
    }
    let _ = java_units(src);
    let _ = kotlin_units(src);
    let _ = dart_units(src);
    let _ = swift_units(src);
    let _ = go_units(src);
    let _ = rust_units(src);
}

fn cut(s: &str, at: usize) -> &str {
    let mut i = at.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    &s[..i]
}

fn module() -> impl Strategy<Value = String> {
    proptest::collection::vec("[a-z][a-z0-9_]{0,4}", 1..4).prop_map(|v| v.join("."))
}

#[derive(Debug, Clone)]
enum PyImport {
    Plain(String),
    From(String, String),
    Rel(usize, String, String),
}

fn py_import() -> impl Strategy<Value = PyImport> {
    prop_oneof![module().prop_map(PyImport::Plain), (module(), "[a-z]{1,4}").prop_map(|(m, n)| PyImport::From(m, n)), (1usize..4, "[a-z]{1,4}", "[a-z]{1,4}").prop_map(|(d, m, n)| PyImport::Rel(d, m, n))]
}

fn py_src(v: &[PyImport]) -> (String, Vec<String>) {
    let (mut src, mut want) = (String::new(), vec![]);
    for i in v {
        match i {
            PyImport::Plain(m) => {
                src.push_str(&format!("import {m}\n"));
                want.push(format!("abs:{m}"));
            }
            PyImport::From(m, n) => {
                src.push_str(&format!("from {m} import {n} as zz\n"));
                want.push(format!("abs:{m}"));
                want.push(format!("abs:{m}.{n}"));
            }
            PyImport::Rel(d, m, n) => {
                src.push_str(&format!("from {}{m} import {n}\n", ".".repeat(*d)));
                want.push(format!("rel:{d}:{m}"));
                want.push(format!("rel:{d}:{m}.{n}"));
            }
        }
    }
    src.push_str("def f():\n    return 1\n");
    (src, want)
}

#[derive(Debug, Clone, Copy)]
enum JsForm {
    Default,
    SideEffect,
    ExportAll,
    ExportNamed,
    Require,
    Dynamic,
    Mock,
}

fn js_form() -> impl Strategy<Value = JsForm> {
    prop_oneof![Just(JsForm::Default), Just(JsForm::SideEffect), Just(JsForm::ExportAll), Just(JsForm::ExportNamed), Just(JsForm::Require), Just(JsForm::Dynamic), Just(JsForm::Mock)]
}

fn js_line(f: JsForm, p: &str) -> String {
    match f {
        JsForm::Default => format!("import x from '{p}';\n"),
        JsForm::SideEffect => format!("import \"{p}\";\n"),
        JsForm::ExportAll => format!("export * from '{p}';\n"),
        JsForm::ExportNamed => format!("export {{ a }} from '{p}';\n"),
        JsForm::Require => format!("const r = require('{p}');\n"),
        JsForm::Dynamic => format!("const d = import('{p}');\n"),
        JsForm::Mock => format!("jest.mock('{p}');\n"),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn arbitrary_text_never_panics(src in any::<String>()) {
        all_extractors(&src);
    }

    #[test]
    fn code_shaped_garbage_never_panics(src in "[a-z0-9 \\n\\t(){}\\[\\]'\"`:;,.=<>@#*/\\\\+-]{0,120}") {
        all_extractors(&src);
    }

    #[test]
    fn python_imports_are_all_found(v in proptest::collection::vec(py_import(), 0..6)) {
        let (src, want) = py_src(&v);
        let got = python_imports(&src);
        for w in &want {
            prop_assert!(got.contains(w), "missing {w} in {got:?} for\n{src}");
        }
        prop_assert!(python_units(&src).is_some(), "valid file must split into units:\n{}", src);
    }

    #[test]
    fn js_imports_are_all_found(forms in proptest::collection::vec((js_form(), "[a-z]{1,4}(/[a-z]{1,4}){0,2}"), 0..6), l in proptest::sample::select(&JS_LANGS[..])) {
        let src: String = forms.iter().map(|(f, p)| js_line(*f, p)).collect::<String>() + "export function f() { return 1; }\n";
        let got = js_imports(l, &src);
        for (_, p) in &forms {
            prop_assert!(got.contains(p), "missing {p} in {got:?} for\n{src}");
        }
        prop_assert!(js_units(l, &src).is_some(), "valid file must split into units:\n{}", src);
    }

    /// Cutting a valid file anywhere must not panic.
    #[test]
    fn truncated_valid_files_never_panic(v in proptest::collection::vec(py_import(), 0..5), forms in proptest::collection::vec((js_form(), "[a-z]{1,4}"), 0..5), at in 0usize..400) {
        let (py, _) = py_src(&v);
        all_extractors(cut(&py, at));
        let js: String = forms.iter().map(|(f, p)| js_line(*f, p)).collect();
        all_extractors(cut(&js, at));
    }

    /// Imports present in the intact prefix are still reported when the tail is cut off mid-token.
    #[test]
    fn complete_prefix_imports_survive_truncation(m in module(), tail in "[a-z ]{0,8}") {
        let src = format!("import {m}\nclass C:\n    def f(self):\n        return {tail}(");
        prop_assert!(python_imports(&src).contains(&format!("abs:{m}")), "import before a syntax error was lost");
    }
}
