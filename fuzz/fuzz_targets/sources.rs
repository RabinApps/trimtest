//! Source files read through a grammar. The first byte picks the language (see `lang`), the rest is the file.
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::hint::black_box;
use trimtest_graph::*;

fn lang(byte: u8) -> Option<Lang> {
    Some(match byte {
        b'p' => Lang::Python,
        b'j' => Lang::JavaScript,
        b't' => Lang::TypeScript,
        b'x' => Lang::Tsx,
        b'a' => Lang::Java,
        b'd' => Lang::Dart,
        b'r' => Lang::Rust,
        b's' => Lang::Swift,
        b'g' => Lang::Go,
        b'k' => Lang::Kotlin,
        _ => return None,
    })
}

fuzz_target!(|text: &str| {
    let Some(lang) = text.bytes().next().and_then(lang) else { return };
    let src = &text[1..];
    black_box(token_stream(lang, src));
    match lang {
        Lang::Python => {
            black_box((python_imports(src), python_units(src), python_without_prose(src)));
        }
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
            black_box((js_imports(lang, src), js_units(lang, src), js_test_modules(lang, src), js_has_decorator(lang, src)));
            black_box((js_config(lang, src), js_dirname_consts(lang, src), js_test_includes(lang, src)));
            black_box(js_module_functions(lang, src).is_some());
        }
        Lang::Java => drop(black_box(java_units(src))),
        Lang::Dart => drop(black_box(dart_units(src))),
        Lang::Rust => drop(black_box(rust_units(src))),
        Lang::Go => drop(black_box(go_units(src))),
        Lang::Kotlin => drop(black_box(kotlin_units(src))),
        Lang::Swift => {
            black_box((swift_units(src), swift_symbols(src), swift_suites(src), swift_xctest_names(src)));
        }
    }
});
