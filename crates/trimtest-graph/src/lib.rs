//! tree-sitter backed parsing helpers: semantic fingerprints and import extraction.

#![forbid(unsafe_code)]

use std::{cell::Cell, ops::ControlFlow};
use tree_sitter::{Language, Node, ParseOptions, ParseState, Parser, Point, Tree};

mod dart;
mod go;
mod java;
mod js;
mod jsliteral;
mod kotlin;
mod python;
mod rust;
mod swift;
mod swift_at;
mod swift_scope;
#[cfg(test)]
mod tests;

pub use dart::dart_units;
pub use go::go_units;
pub use java::java_units;
pub use js::{js_has_decorator, js_imports, js_module_functions, js_test_modules, js_units, ModuleFunctions};
pub use jsliteral::{js_config, js_config_with, js_dirname_consts, js_test_includes, merge_config, Lit};
pub use kotlin::kotlin_units;
pub use python::{python_imports, python_units};
pub use rust::rust_units;
pub use swift::{
    swift_suites, swift_symbols, swift_units, swift_xctest_names, SwiftSymbols, SWIFT_META_ASSOC, SWIFT_META_ATTR, SWIFT_META_EXT, SWIFT_META_HAS, SWIFT_META_IN, SWIFT_META_INH, SWIFT_META_INIT_OF,
    SWIFT_META_MACRO, SWIFT_META_MEM, SWIFT_META_PRIVATE, SWIFT_META_PROTOCOL, SWIFT_META_RISKY, SWIFT_META_SEALED, SWIFT_META_SIG, SWIFT_META_STATED, SWIFT_META_TYPE, SWIFT_META_WEAK,
};

pub use js::js_package_use;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Python,
    JavaScript,
    TypeScript,
    Tsx,
    Java,
    Dart,
    Rust,
    Swift,
    Go,
    Kotlin,
}

impl Lang {
    pub fn from_path(path: &str) -> Option<Lang> {
        let ext = path.rsplit('.').next()?;
        match ext {
            "py" | "pyi" => Some(Lang::Python),
            "js" | "jsx" | "mjs" | "cjs" => Some(Lang::JavaScript),
            "ts" | "mts" | "cts" => Some(Lang::TypeScript),
            "tsx" => Some(Lang::Tsx),
            "java" => Some(Lang::Java),
            "dart" => Some(Lang::Dart),
            "rs" => Some(Lang::Rust),
            "swift" => Some(Lang::Swift),
            "go" => Some(Lang::Go),
            "kt" | "kts" => Some(Lang::Kotlin),
            _ => None,
        }
    }

    fn language(self) -> Language {
        match self {
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Lang::Java => tree_sitter_java::LANGUAGE.into(),
            Lang::Dart => tree_sitter_dart::LANGUAGE.into(),
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
            Lang::Swift => tree_sitter_swift::LANGUAGE.into(),
            Lang::Go => tree_sitter_go::LANGUAGE.into(),
            Lang::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
        }
    }
}

/// Wildcard import: the file may reach any project file. Must equal `trimtest_core::adapter::ANY_SPEC`
/// (this crate does not depend on core). Emitted when the extraction cannot be trusted to be complete.
pub const ANY_SPEC: &str = "trimtest:any";

/// Python source with comments and docstrings (any string standing as a statement of its own) overwritten by
/// spaces, so line numbers stay. Returned unchanged when it cannot be parsed.
pub fn python_without_prose(src: &str) -> String {
    let Some(tree) = parse(Lang::Python, src) else { return src.to_string() };
    let mut bytes = src.as_bytes().to_vec();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        let string = |s: tree_sitter::Node| s.kind() == "string" && !(0..s.named_child_count()).any(|i| s.named_child(i as _).is_some_and(|c| c.kind() == "interpolation"));
        let prose = n.kind() == "comment"
            || string(n) && n.parent().is_some_and(|p| matches!(p.kind(), "block" | "module"))
            || n.kind() == "expression_statement" && n.named_child_count() == 1 && n.named_child(0).is_some_and(string);
        if prose {
            bytes[n.byte_range()].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
            continue;
        }
        let mut cursor = n.walk();
        stack.extend(n.children(&mut cursor));
    }
    String::from_utf8(bytes).unwrap_or_else(|_| src.to_string())
}

/// The syntax tree of `src`. `None` when it takes far more work than source code does, or nests deeper than the
/// recursive walks of this crate can follow. Callers treat that as they treat a file with a syntax error.
fn parse(lang: Lang, src: &str) -> Option<Tree> {
    remembered(lang, src, |last| &mut last.tree, || parse_anew(lang, src))
}

/// What was last read from a file on this thread.
#[derive(Default)]
struct LastFile {
    source: Option<(Lang, String)>,
    tree: Option<Option<Tree>>,
    tokens: Option<Option<String>>,
    js_imports: Option<Vec<String>>,
    js_units: Option<Option<Vec<RawUnit>>>,
}

/// The answer of `make` for this source, which must depend on nothing else. A file's fingerprint, imports and units are
/// asked for one after another, and again for every project that reads the file: over a hundred in a large workspace.
fn remembered<T: Clone>(lang: Lang, src: &str, slot: fn(&mut LastFile) -> &mut Option<T>, make: impl FnOnce() -> T) -> T {
    thread_local!(static LAST: std::cell::RefCell<LastFile> = std::cell::RefCell::default());
    let known = LAST.with_borrow_mut(|last| {
        if !last.source.as_ref().is_some_and(|(l, s)| *l == lang && s == src) {
            *last = LastFile { source: Some((lang, src.to_string())), ..Default::default() };
        }
        slot(last).clone()
    });
    known.unwrap_or_else(|| {
        // `make` may ask for the tree of this source, so nothing is borrowed here. It may also read another source.
        let made = make();
        LAST.with_borrow_mut(|last| {
            if last.source.as_ref().is_some_and(|(l, s)| *l == lang && s == src) {
                *slot(last) = Some(made.clone());
            }
        });
        made
    })
}

fn parse_anew(lang: Lang, src: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.language()).ok()?;
    let tree = parse_bounded(&mut parser, src)?;
    if matches!(lang, Lang::TypeScript | Lang::Tsx) && tree.root_node().has_error() {
        // Only a reading without any error replaces the first one: every other mistake must stay visible.
        let joined = join_variance(src);
        if let Some(t) = parse_bounded(&mut parser, &joined).filter(|t| !t.root_node().has_error()) {
            return Some(t);
        }
    }
    Some(tree)
}

/// The deepest tree that is read. Every walk here recurses once per level, and the main thread has 1 MB of stack on
/// Windows. The deepest of 15,000 real files was a generated Go table with 967 levels; hand-written code stays below 200.
const MAX_DEPTH: usize = 1000;

/// The parser gets its text in pieces of this many bytes.
const PIECE: usize = 4096;

/// How much work a parser may do on a file of `len` bytes: how often it reports progress (once per 100 steps), and how
/// many pieces of text it asks for. The second one catches scanners that read to the end of the file for every token,
/// which is one step to the parser. Counting work instead of time gives the same answer on every machine, so a
/// fingerprint does not depend on how busy the runner is. Of 15,000 real files none needed more than 27 reports or 33
/// pieces per 1000 bytes; error recovery in the Kotlin grammar can take millions on a few hundred bytes.
struct WorkLimit {
    reports: usize,
    pieces: usize,
}

impl WorkLimit {
    fn of(len: usize) -> WorkLimit {
        WorkLimit { reports: 1000 + len / 10, pieces: 1000 + len / 20 }
    }
}

fn parse_bounded(parser: &mut Parser, src: &str) -> Option<Tree> {
    let bytes = src.as_bytes();
    let limit = WorkLimit::of(bytes.len());
    let pieces = Cell::new(0);
    let mut reports = 0;
    let mut progress = |_: &ParseState| {
        reports += 1;
        if reports > limit.reports || pieces.get() > limit.pieces {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let mut read = |at: usize, _: Point| {
        pieces.set(pieces.get() + 1);
        // Past the limit the text ends here, which also stops a scanner in the middle of a token.
        let end = if pieces.get() > limit.pieces { at } else { bytes.len().min(at + PIECE) };
        bytes.get(at..end).unwrap_or_default()
    };
    let tree = parser.parse_with_options(&mut read, None, Some(ParseOptions::new().progress_callback(&mut progress)));
    if tree.is_none() {
        // A parser that was stopped would go on with this text at its next call.
        parser.reset();
    }
    // A tree of text that was cut off is not the tree of the file.
    tree.filter(|t| pieces.get() <= limit.pieces && !deeper_than(t, MAX_DEPTH))
}

fn deeper_than(tree: &Tree, max: usize) -> bool {
    let mut cursor = tree.walk();
    let mut depth = 0;
    loop {
        if cursor.goto_first_child() {
            depth += 1;
            if depth > max {
                return true;
            }
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return false;
            }
            depth -= 1;
        }
    }
}

/// The TypeScript grammar does not know the variance markers of type parameters (`<out T, in out U>`). Glue each to
/// its parameter with `_`, which makes `out_T` one identifier. No byte moves, so a caller that reads a node's text from
/// the original source still sees the marker, and adding or removing one still changes the fingerprint.
fn join_variance(src: &str) -> String {
    static MARKER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let marker = MARKER.get_or_init(|| regex::Regex::new(r"([<,]\s*(?:(?://[^\n]*\n|/\*(?s:.*?)\*/)\s*)*(?:const[ \t]+)?)(in[ \t]+out|in|out)([ \t]+)([A-Za-z_$][\w$]*)").unwrap());
    let glue = |s: &str| s.replace([' ', '\t'], "_");
    marker
        .replace_all(src, |c: &regex::Captures| {
            // `out` as a name of its own: `<out extends X>`, `[a, out in b]`, `f(a, out as T)`.
            if matches!(&c[4], "extends" | "in" | "as" | "of" | "instanceof" | "satisfies") {
                return c[0].to_string();
            }
            format!("{}{}{}{}", &c[1], glue(&c[2]), glue(&c[3]), &c[4])
        })
        .into_owned()
}

/// Comments that change behaviour and so belong in a fingerprint: Python coding cookies, JS/TS test
/// environment pragmas, JSX pragmas and TypeScript directives.
pub fn semantic_comment(text: &str) -> bool {
    ["coding:", "coding=", "@jest", "@vitest", "@jsx", "@ts-", "@flow", "@refresh"].iter().any(|k| text.contains(k))
}

fn is_ignorable_comment(node: Node, src: &[u8]) -> bool {
    matches!(node.kind(), "comment" | "line_comment" | "block_comment" | "multiline_comment") && !semantic_comment(node.utf8_text(src).unwrap_or(""))
}

fn leaves(node: Node, src: &[u8], out: &mut String) {
    if is_ignorable_comment(node, src) {
        return;
    }
    if node.child_count() == 0 {
        out.push_str(node.utf8_text(src).unwrap_or(""));
        out.push('\u{1}');
    } else {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            leaves(child, src, out);
        }
    }
}

/// Token stream with comments and whitespace removed, so formatting-only edits
/// do not change the fingerprint. `None` when the file does not parse cleanly
/// (the caller must fall back to a raw hash, never to "unchanged").
pub fn token_stream(lang: Lang, src: &str) -> Option<String> {
    remembered(lang, src, |last| &mut last.tokens, || read_tokens(lang, src))
}

fn read_tokens(lang: Lang, src: &str) -> Option<String> {
    let tree = parse(lang, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let mut out = String::new();
    leaves(tree.root_node(), src.as_bytes(), &mut out);
    Some(out)
}

fn text<'a>(node: Node, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

fn string_value(node: Node, src: &[u8]) -> Option<String> {
    let t = text(node, src);
    let first = t.chars().next()?;
    if matches!(first, '\'' | '"' | '`') && t.len() >= 2 {
        Some(t[1..t.len() - 1].to_string())
    } else {
        None
    }
}

/// Granularity of a unit of Python code, see `python_units`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawKind {
    /// A function or method (qualified name key). Only its body runs when called.
    Func,
    /// A class header: bases, decorators and class-level statements, without method bodies.
    Class,
    /// A module-level statement that runs at import.
    Stmt,
    /// A statement like `Stmt` that no other file can read and that does nothing but bind plain values.
    PrivateValue,
    /// A type that is removed before the file runs (TypeScript `interface`, `type`, `import type`).
    Type,
    /// A `Type` that no other file can name.
    PrivateType,
}

/// Starts the extra references of a function whose return type is written out: this alone, and before each name its
/// signature mentions. What only the body of such a function mentions cannot change its type for other files.
pub const SIGNATURE: &str = "->";

#[derive(Clone, Debug)]
pub struct RawUnit {
    pub key: String,
    pub kind: RawKind,
    /// Comment/whitespace-free token stream (hash it for a fingerprint).
    pub tokens: String,
    /// Names this unit binds at module/class level (assignment targets, class name).
    pub names: Vec<String>,
    /// Every identifier appearing in the unit; `*` marks a wildcard import.
    pub refs: Vec<String>,
    /// 1-based inclusive line range of a function body (0,0 for other kinds).
    pub body: (u32, u32),
}

const PY_REFS: &[&str] = &["identifier"];
const JS_REFS: &[&str] = &["identifier", "property_identifier", "shorthand_property_identifier", "shorthand_property_identifier_pattern", "type_identifier", "private_property_identifier"];

fn collect(node: Node, src: &[u8], skip: &dyn Fn(Node) -> bool, tokens: &mut String, refs: &mut std::collections::BTreeSet<String>) {
    collect_k(node, src, skip, tokens, refs, PY_REFS)
}

fn collect_k(node: Node, src: &[u8], skip: &dyn Fn(Node) -> bool, tokens: &mut String, refs: &mut std::collections::BTreeSet<String>, kinds: &[&str]) {
    if is_ignorable_comment(node, src) || skip(node) {
        return;
    }
    if node.kind() == "wildcard_import" {
        refs.insert("*".to_string());
    }
    if node.child_count() == 0 {
        let t = node.utf8_text(src).unwrap_or("");
        tokens.push_str(t);
        tokens.push('\u{1}');
        if kinds.contains(&node.kind()) {
            refs.insert(t.to_string());
        }
    } else {
        let mut c = node.walk();
        for ch in node.children(&mut c) {
            collect_k(ch, src, skip, tokens, refs, kinds);
        }
    }
}

fn unique_key(used: &mut std::collections::BTreeMap<String, usize>, base: String) -> String {
    let n = used.entry(base.clone()).or_insert(0);
    *n += 1;
    if *n == 1 {
        base
    } else {
        format!("{base}#{n}")
    }
}

fn walk(node: Node, f: &mut dyn FnMut(Node)) {
    f(node);
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk(child, f);
    }
}

#[cfg(test)]
mod prose_tests {
    use super::python_without_prose;

    #[test]
    fn comments_and_docstrings_are_blanked_and_code_is_kept() {
        let src = "\"\"\"subprocess\nmore\"\"\"\nclass A:\n    \"\"\"subprocess\"\"\"\n    def f(self):\n        \'subprocess\'\n        run(\"\"\"\nsubprocess\"\"\")  # subprocess\n";
        let out = python_without_prose(src);
        assert_eq!(out.lines().count(), src.lines().count());
        assert_eq!(out.matches("subprocess").count(), 1, "only the argument is code: {out}");
    }
}
