//! tree-sitter backed parsing helpers: semantic fingerprints and import extraction.

#![forbid(unsafe_code)]

use tree_sitter::{Language, Node, Parser, Tree};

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

fn parse(lang: Lang, src: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.language()).ok()?;
    parser.parse(src, None)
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

/// Import specs for Python: `abs:a.b.c` or `rel:<dots>:<module>`.
pub fn python_imports(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(tree) = parse(Lang::Python, src) else { return vec![ANY_SPEC.to_string()] };
    if tree.root_node().has_error() {
        out.push(ANY_SPEC.to_string());
    }
    let bytes = src.as_bytes();
    static DOTTED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let dotted = DOTTED.get_or_init(|| regex::Regex::new(r"^[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)+$").unwrap());
    let mut strings = 0usize;
    let mut capped = false;
    walk(tree.root_node(), &mut |node| match node.kind() {
        // `mock.patch("app.services.send")`, `import_module("a.b")`, `INSTALLED_APPS = ["app.core"]`:
        // a string that is exactly a dotted path may name a module (over-approximation).
        "string" => {
            let mut c = node.walk();
            let content: Vec<Node> = node.children(&mut c).filter(|n| n.kind() == "string_content").collect();
            if let [only] = content.as_slice() {
                let t = text(*only, bytes);
                if t.len() < 200 && dotted.is_match(t) {
                    if strings < 400 {
                        strings += 1;
                        out.push(format!("str:{t}"));
                    } else if !capped {
                        // Past the cap later references would be dropped: reach everything instead.
                        capped = true;
                        out.push(ANY_SPEC.to_string());
                    }
                }
            }
        }
        // `pytest_plugins = ["pkg.plugin"]` loads modules by name.
        "assignment" => {
            if node.child_by_field_name("left").map(|l| text(l, bytes) == "pytest_plugins").unwrap_or(false) {
                if let Some(right) = node.child_by_field_name("right") {
                    walk(right, &mut |n| {
                        if n.kind() == "string_content" {
                            out.push(format!("abs:{}", text(n, bytes)));
                        }
                    });
                }
            }
        }
        "import_statement" => {
            let mut c = node.walk();
            for child in node.children_by_field_name("name", &mut c) {
                let name = if child.kind() == "aliased_import" {
                    child.child_by_field_name("name")
                } else {
                    Some(child)
                };
                if let Some(n) = name {
                    out.push(format!("abs:{}", text(n, bytes)));
                }
            }
        }
        "import_from_statement" => {
            let module = node
                .child_by_field_name("module_name")
                .map(|m| text(m, bytes).to_string())
                .unwrap_or_default();
            let dots = module.chars().take_while(|c| *c == '.').count();
            let rest = module[dots..].to_string();
            let mk = |m: &str| {
                if dots > 0 {
                    format!("rel:{}:{}", dots, m)
                } else {
                    format!("abs:{}", m)
                }
            };
            out.push(mk(&rest));
            let mut c = node.walk();
            for child in node.children_by_field_name("name", &mut c) {
                let name = if child.kind() == "aliased_import" {
                    child.child_by_field_name("name")
                } else {
                    Some(child)
                };
                if let Some(n) = name {
                    let nm = text(n, bytes);
                    let joined = if rest.is_empty() { nm.to_string() } else { format!("{rest}.{nm}") };
                    out.push(mk(&joined));
                }
            }
        }
        _ => {}
    });
    out
}

const JS_CALLS: &[&str] = &[
    "require",
    "import",
    "require.resolve",
    "jest.mock",
    "jest.doMock",
    "jest.requireActual",
    "jest.requireMock",
    "vi.mock",
    "vi.doMock",
    "vi.importActual",
    "vi.importMock",
    "vi.unmock",
    "vi.doUnmock",
    "jest.unmock",
    "jest.unstable_mockModule",
    "jest.setMock",
    "jest.createMockFromModule",
    "jest.genMockFromModule",
    "jest.requireMock",
    "require.resolve",
];

/// Module specifiers imported by a JS/TS file (static imports, re-exports,
/// `require`, dynamic `import()`, and `jest.mock`/`vi.mock` targets).
pub fn js_imports(lang: Lang, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(tree) = parse(lang, src) else { return vec![ANY_SPEC.to_string()] };
    if tree.root_node().has_error() {
        out.push(ANY_SPEC.to_string());
    }
    let bytes = src.as_bytes();
    walk(tree.root_node(), &mut |node| match node.kind() {
        "import_statement" | "export_statement" => {
            if let Some(s) = node.child_by_field_name("source") {
                if let Some(v) = string_value(s, bytes) {
                    out.push(v);
                }
            }
        }
        // TypeScript `import x = require("y")`
        "import_require_clause" => {
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                if child.kind() == "string" {
                    if let Some(v) = string_value(child, bytes) {
                        out.push(v);
                    }
                }
            }
        }
        "call_expression" => {
            if let Some(f) = node.child_by_field_name("function") {
                let name = text(f, bytes);
                if JS_CALLS.contains(&name) {
                    if let Some(args) = node.child_by_field_name("arguments") {
                        if let Some(first) = args.named_child(0) {
                            if let Some(v) = string_value(first, bytes) {
                                out.push(v);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    });
    out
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
}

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

fn is_main_guard(node: Node, src: &[u8]) -> bool {
    node.kind() == "if_statement"
        && node.child_by_field_name("condition").map(|c| {
            let t = text(c, src);
            t.contains("__name__") && t.contains("__main__")
        }).unwrap_or(false)
}

fn bound_names(node: Node, src: &[u8]) -> Vec<String> {
    let Some(first) = (node.kind() == "expression_statement").then(|| node.named_child(0)).flatten() else { return vec![] };
    if !matches!(first.kind(), "assignment" | "augmented_assignment") {
        return vec![];
    }
    let Some(left) = first.child_by_field_name("left") else { return vec![] };
    match left.kind() {
        "identifier" => vec![text(left, src).to_string()],
        "pattern_list" | "tuple_pattern" | "list_pattern" => {
            let mut c = left.walk();
            let v: Vec<String> = left.named_children(&mut c).filter(|n| n.kind() == "identifier").map(|n| text(n, src).to_string()).collect();
            v
        }
        _ => vec![],
    }
}

/// Split a Python file into units that can be fingerprinted and tracked independently:
/// functions/methods (`f`, `Cls.m`), class headers (`class:Cls`) and module-level statements
/// (`n:NAME` for simple assignments, `x:#i` for everything else, including imports).
/// `if __name__ == "__main__":` blocks never run on import and are omitted.
/// Returns `None` when the file does not parse cleanly (callers fall back to file level).
pub fn python_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Python, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut units: Vec<RawUnit> = Vec::new();
    let mut positional = 0usize;
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    let mut c = tree.root_node().walk();
    let children: Vec<Node> = tree.root_node().named_children(&mut c).collect();
    for child in children {
        match child.kind() {
            "comment" => {}
            "function_definition" | "class_definition" | "decorated_definition" => python_def(child, child, "", bytes, &mut units),
            _ if is_main_guard(child, bytes) => {}
            _ => {
                let mut tokens = String::new();
                let mut refs = Default::default();
                collect(child, bytes, &|_| false, &mut tokens, &mut refs);
                let names = bound_names(child, bytes);
                let key = if names.is_empty() {
                    positional += 1;
                    format!("x:#{positional}")
                } else {
                    let mut sorted = names.clone();
                    sorted.sort();
                    let base = format!("n:{}", sorted.join(","));
                    let n = used.entry(base.clone()).or_insert(0);
                    *n += 1;
                    if *n == 1 { base } else { format!("{base}#{n}") }
                };
                units.push(RawUnit { key, kind: RawKind::Stmt, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
            }
        }
    }
    Some(units)
}

fn python_def(node: Node, outer: Node, prefix: &str, src: &[u8], units: &mut Vec<RawUnit>) {
    // `outer` includes decorators; `node` is the def itself.
    let def = if node.kind() == "decorated_definition" { node.child_by_field_name("definition").unwrap_or(node) } else { node };
    let outer = if node.kind() == "decorated_definition" { node } else { outer };
    let name = def.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_default();
    let qual = if prefix.is_empty() { name.clone() } else { format!("{prefix}.{name}") };
    // Decorators, default values and annotations run at import time (route registration, caches,
    // `@dataclass`, `def f(x=compute())`), so a change there affects every importer even when the
    // function body never runs.
    let has_defaults = def.child_by_field_name("parameters").map(|p| {
        let mut c = p.walk();
        let r = p.children(&mut c).any(|x| matches!(x.kind(), "default_parameter" | "typed_default_parameter"));
        r
    });
    if def.kind() == "function_definition" && (node.kind() == "decorated_definition" || has_defaults == Some(true)) {
        let mut tokens = String::new();
        let mut refs: std::collections::BTreeSet<String> = Default::default();
        if node.kind() == "decorated_definition" {
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                if ch.kind() == "decorator" {
                    collect(ch, src, &|_| false, &mut tokens, &mut refs);
                }
            }
        }
        for f in ["parameters", "return_type"] {
            if let Some(h) = def.child_by_field_name(f) {
                collect(h, src, &|_| false, &mut tokens, &mut refs);
            }
        }
        units.push(RawUnit { key: format!("sig:{qual}"), kind: RawKind::Stmt, tokens, names: vec![], refs: refs.into_iter().collect(), body: (0, 0) });
    } else if node.kind() == "decorated_definition" {
        let mut tokens = String::new();
        let mut refs: std::collections::BTreeSet<String> = Default::default();
        let mut c = node.walk();
        for ch in node.children(&mut c) {
            if ch.kind() == "decorator" {
                collect(ch, src, &|_| false, &mut tokens, &mut refs);
            }
        }
        units.push(RawUnit { key: format!("sig:{qual}"), kind: RawKind::Stmt, tokens, names: vec![], refs: refs.into_iter().collect(), body: (0, 0) });
    }
    match def.kind() {
        "function_definition" => {
            let mut tokens = String::new();
            let mut refs = Default::default();
            collect(outer, src, &|_| false, &mut tokens, &mut refs);
            let body = def.child_by_field_name("body").map(|b| (b.start_position().row as u32 + 1, b.end_position().row as u32 + 1)).unwrap_or((0, 0));
            units.push(RawUnit { key: qual, kind: RawKind::Func, tokens, names: vec![], refs: refs.into_iter().collect(), body });
        }
        "class_definition" => {
            // Methods and nested classes become their own units; everything else is the header.
            let mut nested: Vec<(Node, Node)> = Vec::new();
            if let Some(body) = def.child_by_field_name("body") {
                let mut c = body.walk();
                for ch in body.named_children(&mut c) {
                    let inner = if ch.kind() == "decorated_definition" { ch.child_by_field_name("definition") } else { Some(ch) };
                    if matches!(inner.map(|n| n.kind()), Some("function_definition") | Some("class_definition")) {
                        nested.push((ch, ch));
                    }
                }
            }
            let skip_ids: Vec<usize> = nested.iter().map(|(n, _)| n.id()).collect();
            let mut tokens = String::new();
            let mut refs = Default::default();
            collect(outer, src, &|n| skip_ids.contains(&n.id()), &mut tokens, &mut refs);
            units.push(RawUnit { key: format!("class:{qual}"), kind: RawKind::Class, tokens, names: vec![name], refs: refs.into_iter().collect(), body: (0, 0) });
            for (n, o) in nested {
                python_def(n, o, &qual, src, units);
            }
        }
        _ => {}
    }
}

/// Split a JS/TS module into units, like `python_units`: top-level functions (declarations and
/// `const f = () => ..`), class methods (`Cls.m`), class headers (`class:Cls`) and everything else as
/// statements (`n:NAME` for simple declarations, `x:#i` otherwise, including imports and re-exports).
/// Default exports are anonymous to importers, so they carry no names (any change counts).
/// `None` when the file does not parse cleanly.
pub fn js_units(lang: Lang, src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(lang, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut units: Vec<RawUnit> = Vec::new();
    let mut positional = 0usize;
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    let mut c = tree.root_node().walk();
    let children: Vec<Node> = tree.root_node().named_children(&mut c).collect();
    for child in children {
        if child.kind() == "comment" {
            continue;
        }
        let is_export = child.kind() == "export_statement";
        let is_default = is_export && {
            let mut cc = child.walk();
            let d = child.children(&mut cc).any(|n| n.kind() == "default");
            d
        };
        let decl = if is_export { child.child_by_field_name("declaration") } else { Some(child) };
        let done = decl.map(|d| js_decl(d, child, is_default, bytes, &mut units, &mut positional, &mut used)).unwrap_or(false);
        if !done {
            let mut tokens = String::new();
            let mut refs: std::collections::BTreeSet<String> = Default::default();
            collect_k(child, bytes, &|_| false, &mut tokens, &mut refs, JS_REFS);
            if is_export && text(child, bytes).trim_start().starts_with("export *") {
                refs.insert("*".to_string()); // `export * from` re-exports names we cannot see
            }
            positional += 1;
            units.push(RawUnit { key: format!("x:#{positional}"), kind: RawKind::Stmt, tokens, names: vec![], refs: refs.into_iter().collect(), body: (0, 0) });
        }
    }
    Some(units)
}

const JAVA_REFS: &[&str] = &["identifier", "type_identifier"];
const JAVA_TYPES: &[&str] = &["class_declaration", "interface_declaration", "enum_declaration", "record_declaration", "annotation_type_declaration"];

/// Split a Java file into units: every method and constructor with a body is a `Func` (`Outer.Inner.m(int,String)`,
/// so overloads stay apart); every type is a `Class` header (`class:Outer.Inner`) holding what is left (fields,
/// initializers, annotations, `extends`, enum constants, bodyless methods); `package` and `import` lines are
/// statements. Lambdas and anonymous classes stay inside whatever contains them.
/// `None` when the file does not parse cleanly (callers fall back to file level).
pub fn java_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Java, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut units: Vec<RawUnit> = Vec::new();
    let mut positional = 0usize;
    let mut c = tree.root_node().walk();
    let top: Vec<Node> = tree.root_node().named_children(&mut c).collect();
    for node in top {
        if is_ignorable_comment(node, bytes) {
            continue;
        }
        if JAVA_TYPES.contains(&node.kind()) {
            java_type(node, "", bytes, &mut units);
        } else {
            let mut tokens = String::new();
            let mut refs: std::collections::BTreeSet<String> = Default::default();
            collect_k(node, bytes, &|_| false, &mut tokens, &mut refs, JAVA_REFS);
            positional += 1;
            units.push(RawUnit { key: format!("x:#{positional}"), kind: RawKind::Stmt, tokens, names: vec![], refs: refs.into_iter().collect(), body: (0, 0) });
        }
    }
    Some(units)
}

fn java_type(node: Node, outer: &str, src: &[u8], units: &mut Vec<RawUnit>) {
    let name = node.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_default();
    let path = if outer.is_empty() { name.clone() } else { format!("{outer}.{name}") };
    // Members live in the body; an enum keeps its non-constant members one level further down.
    let mut members: Vec<Node> = Vec::new();
    let mut header_names = vec![name.clone()];
    if let Some(body) = node.child_by_field_name("body") {
        let mut c = body.walk();
        for m in body.named_children(&mut c) {
            if m.kind() == "enum_body_declarations" {
                let mut cc = m.walk();
                members.extend(m.named_children(&mut cc));
            } else {
                members.push(m);
            }
            if m.kind() == "enum_constant" {
                if let Some(n) = m.child_by_field_name("name") {
                    header_names.push(text(n, src).to_string());
                }
            }
        }
    }
    let mut skip: Vec<usize> = Vec::new();
    let mut funcs: Vec<(Node, String)> = Vec::new();
    let mut nested: Vec<Node> = Vec::new();
    for m in &members {
        match m.kind() {
            "method_declaration" | "constructor_declaration" | "compact_constructor_declaration" if m.child_by_field_name("body").is_some() => {
                let mname = if m.kind() == "method_declaration" { m.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_default() } else { name.clone() };
                let mut types: Vec<String> = Vec::new();
                if let Some(ps) = m.child_by_field_name("parameters") {
                    let mut pc = ps.walk();
                    for p in ps.named_children(&mut pc) {
                        let ty = p.child_by_field_name("type").or_else(|| {
                            let mut tc = p.walk();
                            let found = p.named_children(&mut tc).find(|n| !matches!(n.kind(), "modifiers" | "variable_declarator"));
                            found
                        });
                        let t = ty.map(|t| text(t, src).to_string()).unwrap_or_else(|| text(p, src).to_string());
                        let t: String = t.split_whitespace().collect();
                        types.push(if p.kind() == "spread_parameter" { format!("{t}...") } else { t });
                    }
                }
                skip.push(m.id());
                funcs.push((*m, format!("{path}.{mname}({})", types.join(","))));
            }
            k if JAVA_TYPES.contains(&k) => {
                skip.push(m.id());
                nested.push(*m);
            }
            "field_declaration" | "constant_declaration" => {
                let mut c = m.walk();
                for d in m.named_children(&mut c).filter(|n| n.kind() == "variable_declarator") {
                    if let Some(n) = d.child_by_field_name("name") {
                        header_names.push(text(n, src).to_string());
                    }
                }
            }
            _ => {}
        }
    }
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    collect_k(node, src, &|n| skip.contains(&n.id()), &mut tokens, &mut refs, JAVA_REFS);
    // The method set is part of the header: a new overload can capture calls that ran another method.
    for (_, key) in &funcs {
        tokens.push('\u{2}');
        tokens.push_str(key);
    }
    header_names.sort();
    header_names.dedup();
    units.push(RawUnit { key: format!("class:{path}"), kind: RawKind::Class, tokens, names: header_names, refs: refs.into_iter().collect(), body: (0, 0) });
    for (m, key) in funcs {
        let mut t = String::new();
        let mut r: std::collections::BTreeSet<String> = Default::default();
        collect_k(m, src, &|_| false, &mut t, &mut r, JAVA_REFS);
        let body = m.child_by_field_name("body").map(|b| (b.start_position().row as u32 + 1, b.end_position().row as u32 + 1)).unwrap_or((0, 0));
        units.push(RawUnit { key, kind: RawKind::Func, tokens: t, names: vec![], refs: r.into_iter().collect(), body });
    }
    for n in nested {
        java_type(n, &path, src, units);
    }
}

const KOTLIN_REFS: &[&str] = &["identifier"];
const KOTLIN_TYPES: &[&str] = &["class_declaration", "object_declaration", "companion_object"];

fn kt_squash(s: &str) -> String {
    s.split_whitespace().collect()
}

/// The receiver type of an extension function or property: the node written just before the `.`.
fn kt_receiver(node: Node, src: &[u8]) -> Option<String> {
    let mut c = node.walk();
    let kids: Vec<Node> = node.children(&mut c).collect();
    let dot = kids.iter().position(|k| k.kind() == ".")?;
    Some(kt_squash(text(*kids.get(dot.checked_sub(1)?)?, src)))
}

/// Parameter types as written (`Int,String...,(Int)->Unit`), without names or default values.
fn kt_params(node: Node, src: &[u8]) -> String {
    let mut types: Vec<String> = Vec::new();
    let mut c = node.walk();
    let Some(ps) = node.children(&mut c).find(|k| k.kind() == "function_value_parameters") else { return String::new() };
    let mut vararg = false;
    let mut pc = ps.walk();
    for p in ps.children(&mut pc) {
        match p.kind() {
            "parameter_modifiers" => vararg = text(p, src).contains("vararg"),
            "parameter" => {
                let mut kc = p.walk();
                let kids: Vec<Node> = p.children(&mut kc).collect();
                let ty = match kids.iter().find(|k| k.kind() == ":") {
                    Some(colon) => std::str::from_utf8(&src[colon.end_byte()..p.end_byte()]).unwrap_or(""),
                    None => text(p, src),
                };
                let inner = kids.iter().any(|k| k.kind() == "parameter_modifiers" && text(*k, src).contains("vararg"));
                types.push(format!("{}{}", kt_squash(ty), if vararg || inner { "..." } else { "" }));
                vararg = false;
            }
            _ => {}
        }
    }
    types.join(",")
}

/// Does this declaration carry the `inline` modifier?
fn kt_modifier_inline(node: Node) -> bool {
    let mut c = node.walk();
    let found = node.children(&mut c).filter(|k| k.kind() == "modifiers").any(|m| {
        let mut hit = false;
        walk(m, &mut |n| hit |= n.kind() == "inline");
        hit
    });
    found
}

/// `inline` and `reified` functions are folded into their callers, so JaCoCo attributes their executed lines to
/// the caller's file: line coverage under-reports them.
fn kt_is_inline(node: Node) -> bool {
    if kt_modifier_inline(node) {
        return true;
    }
    let mut hit = false;
    let mut c = node.walk();
    for k in node.children(&mut c) {
        match k.kind() {
            "type_parameters" => walk(k, &mut |n| hit |= n.kind() == "reification_modifier"),
            "getter" | "setter" => hit |= kt_modifier_inline(k),
            _ => {}
        }
    }
    hit
}

fn kt_prop_name(node: Node, src: &[u8]) -> String {
    let mut c = node.walk();
    let found = node.children(&mut c).find(|k| matches!(k.kind(), "variable_declaration" | "multi_variable_declaration"));
    match found {
        Some(d) if d.kind() == "variable_declaration" => {
            let mut dc = d.walk();
            let n = d.children(&mut dc).find(|k| k.kind() == "identifier").map(|n| text(n, src).to_string());
            n.unwrap_or_else(|| kt_squash(text(d, src)))
        }
        Some(d) => kt_squash(text(d, src)),
        None => String::new(),
    }
}

fn kt_has_body(node: Node) -> bool {
    let mut c = node.walk();
    let b = node.children(&mut c).any(|k| matches!(k.kind(), "function_body" | "block"));
    b
}

fn kt_unit(node: Node, key: String, kind: RawKind, src: &[u8]) -> RawUnit {
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    collect_k(node, src, &|_| false, &mut tokens, &mut refs, KOTLIN_REFS);
    let body = if kind == RawKind::Func { (node.start_position().row as u32 + 1, node.end_position().row as u32 + 1) } else { (0, 0) };
    RawUnit { key, kind, tokens, names: vec![], refs: refs.into_iter().collect(), body }
}

/// Key of a function declaration within `path`: `Cls.name(Int,String)`; an extension function names its
/// receiver (`<List<T>>.name(Int)`).
fn kt_func_key(node: Node, path: &str, src: &[u8]) -> String {
    let name = node.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_default();
    let recv = kt_receiver(node, src).map(|r| format!("<{r}>.")).unwrap_or_default();
    let dot = if path.is_empty() { String::new() } else { format!("{path}.") };
    format!("{dot}{recv}{name}({})", kt_params(node, src))
}

/// Split a Kotlin file into units: functions with a body (`top(Int)`, `Cls.m(Int,String)`, extensions as
/// `<Recv>.f()`), secondary constructors (`Cls.<init>(Int)`) and custom property accessors (`Cls.p:get`,
/// `Cls.p:set`) are `Func`s whose range is the whole declaration (default arguments and expression bodies
/// included); every class, interface, object and companion (`Outer.Companion`) is a `Class` header
/// (`class:Name`) holding what is left (property initializers, `init` blocks, primary-constructor parameters,
/// supertypes, enum entries and the set of member keys). Top-level properties, imports, the package line and
/// every `inline`/`reified` function are statements that always count: JaCoCo credits inlined code to the
/// caller, so executed lines under-report it. `None` when the file does not parse cleanly (callers fall back
/// to file level).
pub fn kotlin_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Kotlin, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut units: Vec<RawUnit> = Vec::new();
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    let mut positional = 0usize;
    let mut c = tree.root_node().walk();
    let top: Vec<Node> = tree.root_node().named_children(&mut c).filter(|n| !is_ignorable_comment(*n, bytes)).collect();
    for node in top {
        match node.kind() {
            "function_declaration" if kt_has_body(node) => {
                let key = kt_func_key(node, "", bytes);
                if kt_is_inline(node) {
                    units.push(kt_unit(node, unique_key(&mut used, format!("inline:{key}")), RawKind::Stmt, bytes));
                } else {
                    units.push(kt_unit(node, unique_key(&mut used, key), RawKind::Func, bytes));
                }
            }
            k if KOTLIN_TYPES.contains(&k) => kt_type(node, "", bytes, &mut units, &mut used),
            "property_declaration" => {
                let name = kt_prop_name(node, bytes);
                units.push(kt_unit(node, unique_key(&mut used, format!("val:{name}")), RawKind::Stmt, bytes));
            }
            _ => {
                positional += 1;
                units.push(kt_unit(node, format!("x:#{positional}"), RawKind::Stmt, bytes));
            }
        }
    }
    Some(units)
}

fn kt_type(node: Node, prefix: &str, src: &[u8], units: &mut Vec<RawUnit>, used: &mut std::collections::BTreeMap<String, usize>) {
    let name = node.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_else(|| "Companion".to_string());
    let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}.{name}") };
    let mut names: Vec<String> = vec![name.clone()];
    let mut skip: Vec<usize> = Vec::new();
    // (node, key, kind) of the pieces that become their own units; every key is also part of the header.
    let mut pieces: Vec<(Node, String, RawKind)> = Vec::new();
    let mut nested: Vec<Node> = Vec::new();
    let mut entry_bodies = false;
    let mut c = node.walk();
    let kids: Vec<Node> = node.children(&mut c).collect();
    // Primary-constructor `val`/`var` parameters are properties.
    for k in kids.iter().filter(|k| k.kind() == "primary_constructor") {
        walk(*k, &mut |n| {
            if n.kind() == "class_parameter" {
                let mut pc = n.walk();
                let pk: Vec<Node> = n.children(&mut pc).collect();
                if pk.iter().any(|x| matches!(x.kind(), "val" | "var")) {
                    names.extend(pk.iter().find(|x| x.kind() == "identifier").map(|x| text(*x, src).to_string()));
                }
            }
        });
    }
    if let Some(body) = kids.iter().find(|k| matches!(k.kind(), "class_body" | "enum_class_body")) {
        let mut bc = body.walk();
        for m in body.named_children(&mut bc) {
            if is_ignorable_comment(m, src) {
                continue;
            }
            match m.kind() {
                "function_declaration" if kt_has_body(m) => {
                    skip.push(m.id());
                    let key = kt_func_key(m, &path, src);
                    if kt_is_inline(m) {
                        pieces.push((m, format!("inline:{key}"), RawKind::Stmt));
                    } else {
                        pieces.push((m, key, RawKind::Func));
                    }
                }
                "secondary_constructor" => {
                    skip.push(m.id());
                    pieces.push((m, format!("{path}.<init>({})", kt_params(m, src)), RawKind::Func));
                }
                "property_declaration" => {
                    let pname = kt_prop_name(m, src);
                    names.push(pname.clone());
                    if kt_is_inline(m) {
                        skip.push(m.id());
                        pieces.push((m, format!("inline:{path}.{pname}"), RawKind::Stmt));
                    } else {
                        let recv = kt_receiver(m, src).map(|r| format!("<{r}>.")).unwrap_or_default();
                        let mut pc = m.walk();
                        for acc in m.children(&mut pc).filter(|k| matches!(k.kind(), "getter" | "setter") && kt_has_body(*k)) {
                            skip.push(acc.id());
                            let which = if acc.kind() == "getter" { "get" } else { "set" };
                            pieces.push((acc, format!("{path}.{recv}{pname}:{which}"), RawKind::Func));
                        }
                    }
                }
                k if KOTLIN_TYPES.contains(&k) => {
                    skip.push(m.id());
                    nested.push(m);
                }
                "enum_entry" => {
                    let mut ec = m.walk();
                    let ek: Vec<Node> = m.children(&mut ec).collect();
                    names.extend(ek.iter().find(|x| x.kind() == "identifier").map(|x| text(*x, src).to_string()));
                    entry_bodies |= ek.iter().any(|x| x.kind() == "class_body");
                }
                _ => {}
            }
        }
    }
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    collect_k(node, src, &|n| skip.contains(&n.id()), &mut tokens, &mut refs, KOTLIN_REFS);
    // The member set is part of the header: an added overload or override can capture calls that ran another one.
    let pieces: Vec<(Node, String, RawKind)> = pieces.into_iter().map(|(n, k, kind)| (n, unique_key(used, k), kind)).collect();
    for (_, key, _) in &pieces {
        tokens.push('\u{2}');
        tokens.push_str(key);
    }
    // An enum entry with a body overrides members that nothing in the header's names reveals: any change counts.
    if entry_bodies {
        names.clear();
    }
    names.sort();
    names.dedup();
    let key = unique_key(used, format!("class:{path}"));
    units.push(RawUnit { key, kind: RawKind::Class, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
    for (n, key, kind) in pieces {
        units.push(kt_unit(n, key, kind, src));
    }
    for n in nested {
        kt_type(n, &path, src, units, used);
    }
}

const DART_REFS: &[&str] = &["identifier", "type_identifier"];
const DART_TYPES: &[&str] = &["class_declaration", "mixin_declaration", "enum_declaration", "extension_declaration", "extension_type_declaration"];

fn unique_key(used: &mut std::collections::BTreeMap<String, usize>, base: String) -> String {
    let n = used.entry(base.clone()).or_insert(0);
    *n += 1;
    if *n == 1 { base } else { format!("{base}#{n}") }
}

/// The identifier that names a function-like signature: the last direct `identifier` child.
fn dart_last_ident(sig: Node, src: &[u8]) -> Option<String> {
    let mut c = sig.walk();
    let found = sig.children(&mut c).filter(|n| n.kind() == "identifier").last().map(|n| text(n, src).to_string());
    found
}

/// Member name inside a type, from the signature node of a `method_signature`.
fn dart_member_name(sig: Node, src: &[u8]) -> Option<String> {
    match sig.kind() {
        "constructor_signature" | "factory_constructor_signature" => {
            let mut c = sig.walk();
            let ids: Vec<String> = sig.children(&mut c).filter(|n| n.kind() == "identifier").map(|n| text(n, src).to_string()).collect();
            Some(if ids.len() >= 2 { ids[1].clone() } else { "new".to_string() })
        }
        "getter_signature" => dart_last_ident(sig, src).map(|n| format!("get:{n}")),
        "setter_signature" => dart_last_ident(sig, src).map(|n| format!("set:{n}")),
        "operator_signature" => {
            let t = text(sig, src);
            let after = t.split_once("operator")?.1;
            Some(format!("operator {}", after.split('(').next().unwrap_or("").trim()))
        }
        _ => dart_last_ident(sig, src),
    }
}

fn dart_first_ident(n: Node, src: &[u8]) -> Option<String> {
    let mut c = n.walk();
    let found = n.children(&mut c).find(|x| x.kind() == "identifier").map(|x| text(x, src).to_string());
    found
}

/// Names a declaration binds: `final a = 1, b = 2;` -> a, b.
fn dart_bound_names(node: Node, src: &[u8], out: &mut Vec<String>) {
    if matches!(node.kind(), "initialized_identifier" | "static_final_declaration") {
        out.extend(dart_first_ident(node, src));
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        dart_bound_names(ch, src, out);
    }
}

/// Split a Dart file into units: functions, methods, constructors with a body, getters, setters and operators are
/// `Func`s whose range is the whole declaration (an arrow body shares the signature's line); every class, mixin,
/// enum and extension is a `Class` header (`class:Name`) with everything else (fields, constructors without a
/// body, annotations, bodyless members, and the set of member keys); directives and top-level variables are
/// statements. `None` when the file does not parse cleanly or has `part` directives (callers use file level).
pub fn dart_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Dart, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut units: Vec<RawUnit> = Vec::new();
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    let mut positional = 0usize;
    let mut c = tree.root_node().walk();
    let top: Vec<Node> = tree.root_node().named_children(&mut c).filter(|n| !is_ignorable_comment(*n, bytes)).collect();
    let mut i = 0;
    while i < top.len() {
        let node = top[i];
        if node.kind().starts_with("part") || text(node, bytes).trim_start().starts_with("part ") {
            return None;
        }
        let next_is_body = top.get(i + 1).map(|n| n.kind() == "function_body").unwrap_or(false);
        if matches!(node.kind(), "function_signature" | "getter_signature") && next_is_body {
            let name = dart_last_ident(node, bytes).unwrap_or_else(|| format!("#{i}"));
            let setter = node.kind() == "function_signature" && node.child(0).map(|f| text(f, bytes) == "set").unwrap_or(false);
            let key = if node.kind() == "getter_signature" { format!("get:{name}") } else if setter { format!("set:{name}") } else { name };
            let body = top[i + 1];
            let mut tokens = String::new();
            let mut refs: std::collections::BTreeSet<String> = Default::default();
            collect_k(node, bytes, &|_| false, &mut tokens, &mut refs, DART_REFS);
            collect_k(body, bytes, &|_| false, &mut tokens, &mut refs, DART_REFS);
            let range = (node.start_position().row as u32 + 1, body.end_position().row as u32 + 1);
            units.push(RawUnit { key: unique_key(&mut used, key), kind: RawKind::Func, tokens, names: vec![], refs: refs.into_iter().collect(), body: range });
            i += 2;
            continue;
        }
        if DART_TYPES.contains(&node.kind()) {
            dart_type(node, bytes, &mut units, &mut used, &mut positional);
        } else {
            let mut tokens = String::new();
            let mut refs: std::collections::BTreeSet<String> = Default::default();
            collect_k(node, bytes, &|_| false, &mut tokens, &mut refs, DART_REFS);
            let mut names: Vec<String> = Vec::new();
            match node.kind() {
                "static_final_declaration_list" | "initialized_identifier_list" => dart_bound_names(node, bytes, &mut names),
                "type_alias" => {
                    let mut cc = node.walk();
                    let first = node.children(&mut cc).find(|n| n.kind() == "type_identifier").map(|n| text(n, bytes).to_string());
                    names.extend(first);
                }
                _ => {}
            }
            names.sort();
            let key = if names.is_empty() {
                positional += 1;
                format!("x:#{positional}")
            } else {
                unique_key(&mut used, format!("n:{}", names.join(",")))
            };
            units.push(RawUnit { key, kind: RawKind::Stmt, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
        }
        i += 1;
    }
    Some(units)
}

fn dart_type(node: Node, src: &[u8], units: &mut Vec<RawUnit>, used: &mut std::collections::BTreeMap<String, usize>, positional: &mut usize) {
    let name = if node.kind() == "extension_type_declaration" {
        let mut c = node.walk();
        let n = node.children(&mut c).find(|n| n.kind() == "extension_type_name");
        n.and_then(|n| dart_first_ident(n, src))
    } else {
        dart_first_ident(node, src)
    };
    let path = name.clone().unwrap_or_else(|| {
        *positional += 1;
        format!("ext#{positional}")
    });
    let mut names: Vec<String> = name.into_iter().collect();
    let mut skip: Vec<usize> = Vec::new();
    let mut funcs: Vec<(Node, String)> = Vec::new();
    let mut c = node.walk();
    let body = node.children(&mut c).find(|n| matches!(n.kind(), "class_body" | "enum_body" | "extension_body"));
    if let Some(body) = body {
        let mut bc = body.walk();
        for m in body.named_children(&mut bc) {
            if m.kind() == "enum_constant" {
                names.extend(dart_first_ident(m, src));
                continue;
            }
            if m.kind() != "class_member" {
                continue;
            }
            let mut mc = m.walk();
            let kids: Vec<Node> = m.named_children(&mut mc).collect();
            let sig = kids.iter().position(|k| k.kind() == "method_signature");
            let has_body = sig.is_some() && kids.iter().any(|k| k.kind() == "function_body");
            if let (Some(si), true) = (sig, has_body) {
                let member = kids[si].named_child(0).and_then(|s| dart_member_name(s, src)).unwrap_or_else(|| format!("#{}", funcs.len()));
                skip.push(m.id());
                funcs.push((m, unique_key(used, format!("{path}.{member}"))));
            } else {
                dart_bound_names(m, src, &mut names);
            }
        }
    }
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    collect_k(node, src, &|n| skip.contains(&n.id()), &mut tokens, &mut refs, DART_REFS);
    // The member set is part of the header: an added override can capture calls that ran another method.
    for (_, key) in &funcs {
        tokens.push('\u{2}');
        tokens.push_str(key);
    }
    names.sort();
    names.dedup();
    units.push(RawUnit { key: format!("class:{path}"), kind: RawKind::Class, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
    for (m, key) in funcs {
        let mut t = String::new();
        let mut r: std::collections::BTreeSet<String> = Default::default();
        collect_k(m, src, &|_| false, &mut t, &mut r, DART_REFS);
        units.push(RawUnit { key, kind: RawKind::Func, tokens: t, names: vec![], refs: r.into_iter().collect(), body: (m.start_position().row as u32 + 1, m.end_position().row as u32 + 1) });
    }
}

const SWIFT_REFS: &[&str] = &["simple_identifier", "type_identifier"];
const SWIFT_TYPES: &[&str] = &["class_declaration", "protocol_declaration"];

fn swift_has_directive(node: Node) -> bool {
    if node.kind() == "directive" {
        return true;
    }
    let mut c = node.walk();
    let found = node.children(&mut c).any(swift_has_directive);
    found
}

/// Names bound by the non-function members of a type or by a top-level declaration: property patterns and
/// enum cases.
fn swift_bound_names(node: Node, src: &[u8], out: &mut Vec<String>) {
    match node.kind() {
        "pattern" => {
            let mut stack = vec![node];
            while let Some(n) = stack.pop() {
                if n.kind() == "simple_identifier" {
                    out.push(text(n, src).to_string());
                }
                let mut c = n.walk();
                stack.extend(n.children(&mut c));
            }
            return;
        }
        "enum_entry" => {
            let mut c = node.walk();
            out.extend(node.children(&mut c).filter(|n| n.kind() == "simple_identifier").map(|n| text(n, src).to_string()));
            return;
        }
        _ => {}
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        swift_bound_names(ch, src, out);
    }
}

/// The function-like members of a Swift declaration that become `Func` units, with their key within the type.
fn swift_member_name(m: Node, src: &[u8]) -> Option<String> {
    match m.kind() {
        "function_declaration" => {
            let mut c = m.walk();
            let kids: Vec<Node> = m.children(&mut c).collect();
            let at = kids.iter().position(|k| k.kind() == "func")?;
            kids.get(at + 1).map(|n| text(*n, src).to_string())
        }
        "init_declaration" => Some("init".to_string()),
        "deinit_declaration" => Some("deinit".to_string()),
        "subscript_declaration" => Some("subscript".to_string()),
        "property_declaration" => {
            let mut c = m.walk();
            if !m.children(&mut c).any(|k| k.kind() == "computed_property") {
                return None;
            }
            let mut names = Vec::new();
            swift_bound_names(m, src, &mut names);
            names.into_iter().next().map(|n| format!("var:{n}"))
        }
        _ => None,
    }
}

fn swift_func(node: Node, key: String, src: &[u8]) -> RawUnit {
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    collect_k(node, src, &|_| false, &mut tokens, &mut refs, SWIFT_REFS);
    RawUnit { key, kind: RawKind::Func, tokens, names: vec![], refs: refs.into_iter().collect(), body: (node.start_position().row as u32 + 1, node.end_position().row as u32 + 1) }
}

/// Split a Swift file into units: functions, initializers, `deinit`, subscripts and computed properties are
/// `Func`s whose range is the whole declaration (attributes and modifiers included); every `class`, `struct`,
/// `enum`, `actor`, `extension` and `protocol` is a `Class` header (`class:Name`, `class:ext Name`) holding the
/// rest (stored properties and their observers, enum cases, protocol requirements, inheritance, and the set of
/// member keys); imports, top-level properties and type aliases are statements that always count. `None` when
/// the file does not parse cleanly or uses conditional compilation (`#if`), which callers treat as file level.
pub fn swift_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Swift, src)?;
    if tree.root_node().has_error() || swift_has_directive(tree.root_node()) {
        return None;
    }
    let bytes = src.as_bytes();
    let mut units: Vec<RawUnit> = Vec::new();
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    let mut positional = 0usize;
    let mut c = tree.root_node().walk();
    let top: Vec<Node> = tree.root_node().named_children(&mut c).filter(|n| !is_ignorable_comment(*n, bytes)).collect();
    for node in top {
        if node.kind() == "function_declaration" {
            if let Some(name) = swift_member_name(node, bytes) {
                units.push(swift_func(node, unique_key(&mut used, name), bytes));
                continue;
            }
        }
        if SWIFT_TYPES.contains(&node.kind()) {
            swift_type(node, "", bytes, &mut units, &mut used);
            continue;
        }
        let mut tokens = String::new();
        let mut refs: std::collections::BTreeSet<String> = Default::default();
        collect_k(node, bytes, &|_| false, &mut tokens, &mut refs, SWIFT_REFS);
        let mut names: Vec<String> = Vec::new();
        match node.kind() {
            "property_declaration" => swift_bound_names(node, bytes, &mut names),
            "typealias_declaration" => {
                let mut cc = node.walk();
                names.extend(node.children(&mut cc).find(|n| n.kind() == "type_identifier").map(|n| text(n, bytes).to_string()));
            }
            _ => {}
        }
        names.sort();
        let key = if names.is_empty() {
            positional += 1;
            format!("x:#{positional}")
        } else {
            unique_key(&mut used, format!("n:{}", names.join(",")))
        };
        units.push(RawUnit { key, kind: RawKind::Stmt, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
    }
    Some(units)
}

fn swift_type(node: Node, prefix: &str, src: &[u8], units: &mut Vec<RawUnit>, used: &mut std::collections::BTreeMap<String, usize>) {
    let mut c = node.walk();
    let kids: Vec<Node> = node.children(&mut c).collect();
    let is_ext = kids.iter().any(|k| k.kind() == "extension");
    let type_name = kids
        .iter()
        .find(|k| if is_ext { k.kind() == "user_type" } else { k.kind() == "type_identifier" })
        .map(|k| text(*k, src).to_string())
        .unwrap_or_default();
    let path = format!("{prefix}{}{type_name}", if is_ext { "ext " } else { "" });
    let mut names: Vec<String> = vec![type_name.clone()];
    let mut skip: Vec<usize> = Vec::new();
    let mut funcs: Vec<(Node, String)> = Vec::new();
    let mut nested: Vec<Node> = Vec::new();
    let body = kids.iter().find(|k| matches!(k.kind(), "class_body" | "enum_class_body" | "protocol_body"));
    if let Some(body) = body {
        let mut bc = body.walk();
        for m in body.named_children(&mut bc) {
            if is_ignorable_comment(m, src) {
                continue;
            }
            if let Some(name) = swift_member_name(m, src) {
                skip.push(m.id());
                let key = unique_key(used, format!("{path}.{name}"));
                funcs.push((m, key));
            } else if SWIFT_TYPES.contains(&m.kind()) {
                skip.push(m.id());
                nested.push(m);
            } else {
                swift_bound_names(m, src, &mut names);
            }
        }
    }
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    collect_k(node, src, &|n| skip.contains(&n.id()), &mut tokens, &mut refs, SWIFT_REFS);
    // The member set is part of the header: an added overload or override can capture calls that ran another one.
    for (_, key) in &funcs {
        tokens.push('\u{2}');
        tokens.push_str(key);
    }
    names.sort();
    names.dedup();
    let key = unique_key(used, format!("class:{path}"));
    units.push(RawUnit { key, kind: RawKind::Class, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
    for (m, key) in funcs {
        units.push(swift_func(m, key, src));
    }
    for n in nested {
        swift_type(n, &format!("{path}."), src, units, used);
    }
}

const GO_REFS: &[&str] = &["identifier", "type_identifier", "field_identifier"];

/// Comments that change what gets compiled: build constraints, `//line` directives and cgo exports. A file with
/// any of them is not split (the caller stays at file level).
fn go_forces_file_level(c: &str) -> bool {
    c.starts_with("//line ") || c.starts_with("/*line ") || c.starts_with("//go:build") || c.starts_with("// +build") || c.starts_with("//+build") || c.starts_with("//export ")
}

/// `(pointer, base type name)` of a method receiver, generic parameters stripped.
fn go_receiver(node: Node, src: &[u8]) -> (bool, String) {
    let mut ty = node.child_by_field_name("receiver").and_then(|r| r.named_child(0)).and_then(|p| p.child_by_field_name("type"));
    let mut ptr = false;
    while let Some(t) = ty {
        match t.kind() {
            "pointer_type" => {
                ptr = true;
                ty = t.named_child(0);
            }
            "generic_type" => ty = t.child_by_field_name("type"),
            "parenthesized_type" => ty = t.named_child(0),
            _ => return (ptr, text(t, src).to_string()),
        }
    }
    (ptr, "?".to_string())
}

fn go_method_key(node: Node, src: &[u8]) -> String {
    let (ptr, ty) = go_receiver(node, src);
    let name = node.child_by_field_name("name").map(|n| text(n, src)).unwrap_or("");
    if ptr { format!("(*{ty}).{name}") } else { format!("({ty}).{name}") }
}

/// Does a function body contain at least one statement? Statement-less functions never show in a coverage
/// profile, so a test that called one would look as if it had not: they are kept as always-counting statements.
fn go_has_statements(node: Node) -> bool {
    node.child_by_field_name("body").and_then(|b| b.named_children(&mut b.walk()).find(|c| c.kind() == "statement_list").map(|l| l.named_children(&mut l.walk()).any(|s| s.kind() != "comment"))).unwrap_or(false)
}

type GoStmt<'a> = dyn FnMut(String, std::collections::BTreeSet<String>, &mut Vec<RawUnit>) + 'a;

fn go_names(node: Node, src: &[u8], out: &mut Vec<String>) {
    match node.kind() {
        "field_identifier" => out.push(text(node, src).to_string()),
        "field_declaration" if node.child_by_field_name("name").is_none() => {
            // Embedded type: `B`, `*B` or `pkg.B`.
            fn last_type(n: Node, src: &[u8], out: &mut Vec<String>) {
                if n.kind() == "type_identifier" {
                    out.push(text(n, src).to_string());
                }
                let mut c = n.walk();
                for ch in n.children(&mut c) {
                    last_type(ch, src, out);
                }
            }
            last_type(node, src, out);
        }
        _ => {}
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        go_names(ch, src, out);
    }
}

/// Split a Go file into function-level units: every function and method (`Name`, `(*T).Name`, `(T).Name`) is a
/// function unit spanning its doc comment and directives to the end of the declaration; type declarations are
/// headers (fields, embedded types and the set of methods the file declares for them); `var`, `const`, `import`,
/// `package`, every `init`, functions without statements and anything else are statements that always count.
/// `None` when the file does not parse cleanly or uses build constraints, `//line` directives or cgo (file level).
pub fn go_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Go, src)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut forced = false;
    walk_all(root, &mut |n| {
        if n.kind() == "comment" && go_forces_file_level(text(n, bytes)) {
            forced = true;
        }
        if n.kind() == "import_spec" && n.child_by_field_name("path").map(|p| text(p, bytes) == "\"C\"").unwrap_or(false) {
            forced = true;
        }
    });
    if forced {
        return None;
    }
    let mut c = root.walk();
    let kids: Vec<Node> = root.named_children(&mut c).collect();
    // The set of methods per receiver type, for headers and the always-counting method-set unit.
    let mut methods: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for n in kids.iter().filter(|n| n.kind() == "method_declaration") {
        methods.entry(go_receiver(*n, bytes).1).or_default().push(go_method_key(*n, bytes));
    }
    for v in methods.values_mut() {
        v.sort();
    }
    let mut units: Vec<RawUnit> = Vec::new();
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    let mut positional = 0usize;
    let mut stmt = |tokens: String, refs: std::collections::BTreeSet<String>, units: &mut Vec<RawUnit>| {
        positional += 1;
        units.push(RawUnit { key: format!("x:#{positional}"), kind: RawKind::Stmt, tokens, names: vec![], refs: refs.into_iter().collect(), body: (0, 0) });
    };
    // Comments directly above an item are its doc comment and directives.
    let mut group: Vec<Node> = Vec::new();
    let mut prev_end: Option<usize> = None;
    let flush_detached = |group: &mut Vec<Node>, stmt: &mut GoStmt, units: &mut Vec<RawUnit>| {
        for g in group.drain(..) {
            let t = text(g, bytes);
            if t.starts_with("//go:") || t.starts_with("//export") {
                stmt(t.trim_end().to_string(), Default::default(), units);
            }
        }
    };
    for node in kids {
        if node.kind() == "comment" {
            let start = node.start_position().row;
            if prev_end == Some(start) {
                continue; // trailing comment of the previous item
            }
            if group.last().map(|l| l.end_position().row + 1 < start).unwrap_or(false) {
                flush_detached(&mut group, &mut stmt, &mut units);
            }
            group.push(node);
            continue;
        }
        if group.last().map(|l| l.end_position().row + 1 < node.start_position().row).unwrap_or(false) {
            flush_detached(&mut group, &mut stmt, &mut units);
        }
        let attached: Vec<Node> = std::mem::take(&mut group);
        prev_end = Some(node.end_position().row);
        let first_row = attached.first().map(|g| g.start_position().row).unwrap_or(node.start_position().row);
        let mut tokens = String::new();
        for g in &attached {
            let t = text(*g, bytes);
            if t.starts_with("//go:") || t.starts_with("//export") {
                tokens.push_str(t.trim_end());
                tokens.push('\u{1}');
            }
        }
        let mut refs: std::collections::BTreeSet<String> = Default::default();
        collect_k(node, bytes, &|_| false, &mut tokens, &mut refs, GO_REFS);
        let range = (first_row as u32 + 1, node.end_position().row as u32 + 1);
        let name = node.child_by_field_name("name").map(|n| text(n, bytes).to_string());
        match node.kind() {
            "function_declaration" | "method_declaration" => {
                let is_method = node.kind() == "method_declaration";
                if (is_method || name.as_deref() != Some("init")) && go_has_statements(node) {
                    {
                        let key = if is_method { go_method_key(node, bytes) } else { name.unwrap_or_default() };
                        units.push(RawUnit { key: unique_key(&mut used, key), kind: RawKind::Func, tokens, names: vec![], refs: refs.into_iter().collect(), body: range });
                        continue;
                    }
                }
                stmt(tokens, refs, &mut units);
            }
            "type_declaration" => {
                let mut tnames: Vec<String> = Vec::new();
                let mut specs = node.walk();
                for sp in node.named_children(&mut specs).filter(|x| matches!(x.kind(), "type_spec" | "type_alias")) {
                    tnames.extend(sp.child_by_field_name("name").map(|n| text(n, bytes).to_string()));
                }
                let mut names = tnames.clone();
                go_names(node, bytes, &mut names);
                // The methods declared for these types are part of the header: adding one can change which
                // method a call reaches or which interface a value satisfies.
                for t in &tnames {
                    for m in methods.get(t).into_iter().flatten() {
                        tokens.push('\u{2}');
                        tokens.push_str(m);
                    }
                }
                names.sort();
                names.dedup();
                let key = unique_key(&mut used, format!("class:{}", tnames.join(",")));
                units.push(RawUnit { key, kind: RawKind::Class, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
            }
            _ => stmt(tokens, refs, &mut units),
        }
    }
    flush_detached(&mut group, &mut stmt, &mut units);
    // Methods change the method set of their receiver type even when the type is declared in another file.
    for (ty, keys) in &methods {
        let mut tokens = format!("methods:{ty}");
        for k in keys {
            tokens.push('\u{2}');
            tokens.push_str(k);
        }
        stmt(tokens, Default::default(), &mut units);
    }
    Some(units)
}

fn walk_all(node: Node, f: &mut dyn FnMut(Node)) {
    f(node);
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        walk_all(ch, f);
    }
}

const RUST_REFS: &[&str] = &["identifier", "type_identifier", "field_identifier"];

/// Split a Rust file into units: every `fn` (free, in a `mod`, in an `impl` or a trait default) is a `Func`
/// whose range runs from its first attribute to the closing brace; every `impl` and `trait` is a `Class` header
/// (`class:impl Trait for Type`) with the rest of its items and the set of its functions; `struct`, `enum`,
/// `const`, `static`, `type` and `macro_rules!` are named statements; everything else (`use`, `mod x;`, inner
/// attributes, item macros, a `mod` header and its attributes) is a statement that always counts.
/// `None` when the file does not parse cleanly (callers fall back to file level).
pub fn rust_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Rust, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let mut units: Vec<RawUnit> = Vec::new();
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    let mut positional = 0usize;
    rust_items(tree.root_node(), "", src.as_bytes(), &mut units, &mut used, &mut positional);
    Some(units)
}

fn rust_tokens(nodes: &[Node], src: &[u8], skip: &[usize]) -> (String, std::collections::BTreeSet<String>) {
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    for n in nodes {
        collect_k(*n, src, &|x| skip.contains(&x.id()), &mut tokens, &mut refs, RUST_REFS);
    }
    (tokens, refs)
}

/// The items of a container (the file or a `mod` body), each paired with the attributes written before it.
fn rust_with_attrs<'a>(container: Node<'a>, src: &[u8]) -> (Vec<(Vec<Node<'a>>, Node<'a>)>, Vec<Node<'a>>) {
    let mut c = container.walk();
    let kids: Vec<Node> = container.named_children(&mut c).filter(|n| !is_ignorable_comment(*n, src)).collect();
    let mut out = Vec::new();
    let mut attrs: Vec<Node> = Vec::new();
    for n in kids {
        if n.kind() == "attribute_item" {
            attrs.push(n);
        } else {
            out.push((std::mem::take(&mut attrs), n));
        }
    }
    (out, attrs)
}

fn rust_func(attrs: &[Node], node: Node, key: String, src: &[u8]) -> RawUnit {
    let mut all: Vec<Node> = attrs.to_vec();
    all.push(node);
    let (tokens, refs) = rust_tokens(&all, src, &[]);
    let start = attrs.first().unwrap_or(&node).start_position().row as u32 + 1;
    RawUnit { key, kind: RawKind::Func, tokens, names: vec![], refs: refs.into_iter().collect(), body: (start, node.end_position().row as u32 + 1) }
}

fn rust_items(container: Node, prefix: &str, src: &[u8], units: &mut Vec<RawUnit>, used: &mut std::collections::BTreeMap<String, usize>, positional: &mut usize) {
    let (items, dangling) = rust_with_attrs(container, src);
    let stmt = |attrs: &[Node], node: Node, names: Vec<String>, skip: &[usize], units: &mut Vec<RawUnit>, used: &mut std::collections::BTreeMap<String, usize>, positional: &mut usize| {
        let mut all: Vec<Node> = attrs.to_vec();
        all.push(node);
        let (tokens, refs) = rust_tokens(&all, src, skip);
        let key = if names.is_empty() {
            *positional += 1;
            format!("x:#{positional}")
        } else {
            unique_key(used, format!("n:{}", names.join(",")))
        };
        units.push(RawUnit { key, kind: RawKind::Stmt, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
    };
    for (attrs, node) in items {
        let name = node.child_by_field_name("name").map(|n| text(n, src).to_string());
        match node.kind() {
            "function_item" => {
                let key = unique_key(used, format!("{prefix}{}", name.clone().unwrap_or_default()));
                units.push(rust_func(&attrs, node, key, src));
            }
            "impl_item" | "trait_item" => {
                let body = node.child_by_field_name("body");
                // `impl<T> Sh for P<T> where T: Copy` / `trait Sh`: the header text names the block.
                let end = body.map(|b| b.start_byte()).unwrap_or(node.end_byte());
                let header = src.get(node.start_byte()..end).map(|b| String::from_utf8_lossy(b).split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
                let path = format!("{prefix}{header}");
                let mut names: Vec<String> = Vec::new();
                fn type_names(n: Node, src: &[u8], skip: Option<usize>, out: &mut Vec<String>) {
                    if Some(n.id()) == skip {
                        return;
                    }
                    if n.kind() == "type_identifier" {
                        out.push(text(n, src).to_string());
                    }
                    let mut c = n.walk();
                    for ch in n.children(&mut c) {
                        type_names(ch, src, skip, out);
                    }
                }
                type_names(node, src, body.map(|b| b.id()), &mut names);
                let mut skip: Vec<usize> = Vec::new();
                let mut funcs: Vec<(Vec<Node>, Node, String)> = Vec::new();
                if let Some(body) = body {
                    let (members, _) = rust_with_attrs(body, src);
                    for (mattrs, m) in members {
                        if m.kind() == "function_item" {
                            skip.extend(mattrs.iter().map(|a| a.id()));
                            skip.push(m.id());
                            let mname = m.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_default();
                            funcs.push((mattrs, m, unique_key(used, format!("{path}.{mname}"))));
                        }
                    }
                }
                let mut all: Vec<Node> = attrs.clone();
                all.push(node);
                let (mut tokens, refs) = rust_tokens(&all, src, &skip);
                // The function set is part of the header: an added method can change which one a call reaches.
                for (_, _, key) in &funcs {
                    tokens.push('\u{2}');
                    tokens.push_str(key);
                }
                names.sort();
                names.dedup();
                units.push(RawUnit { key: format!("class:{path}"), kind: RawKind::Class, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
                for (mattrs, m, key) in funcs {
                    units.push(rust_func(&mattrs, m, key, src));
                }
            }
            "mod_item" => {
                let body = node.child_by_field_name("body");
                let skip: Vec<usize> = body.iter().map(|b| b.id()).collect();
                stmt(&attrs, node, vec![], &skip, units, used, positional);
                if let (Some(body), Some(name)) = (body, name) {
                    rust_items(body, &format!("{prefix}{name}::"), src, units, used, positional);
                }
            }
            "const_item" | "static_item" | "struct_item" | "enum_item" | "union_item" | "type_item" => {
                stmt(&attrs, node, name.into_iter().collect(), &[], units, used, positional);
            }
            "macro_definition" => {
                let mut c = node.walk();
                let mname = node.children(&mut c).find(|n| n.kind() == "identifier").map(|n| text(n, src).to_string());
                stmt(&attrs, node, mname.into_iter().collect(), &[], units, used, positional);
            }
            _ => stmt(&attrs, node, vec![], &[], units, used, positional),
        }
    }
    for a in dangling {
        stmt(&[], a, vec![], &[], units, used, positional);
    }
}

fn js_stmt_key(names: &[String], positional: &mut usize, used: &mut std::collections::BTreeMap<String, usize>) -> String {
    if names.is_empty() {
        *positional += 1;
        return format!("x:#{positional}");
    }
    let mut sorted = names.to_vec();
    sorted.sort();
    let base = format!("n:{}", sorted.join(","));
    let n = used.entry(base.clone()).or_insert(0);
    *n += 1;
    if *n == 1 { base } else { format!("{base}#{n}") }
}

/// Handle one declaration. Returns false when it should be treated as a generic positional statement.
fn js_decl(decl: Node, outer: Node, is_default: bool, src: &[u8], units: &mut Vec<RawUnit>, positional: &mut usize, used: &mut std::collections::BTreeMap<String, usize>) -> bool {
    let name_of = |n: Node| n.child_by_field_name("name").map(|x| text(x, src).to_string());
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    match decl.kind() {
        "function_declaration" | "generator_function_declaration" => {
            let Some(name) = name_of(decl) else { return false };
            collect_k(outer, src, &|_| false, &mut tokens, &mut refs, JS_REFS);
            let body = decl.child_by_field_name("body").map(|b| (b.start_position().row as u32 + 1, b.end_position().row as u32 + 1)).unwrap_or((0, 0));
            units.push(RawUnit { key: name, kind: RawKind::Func, tokens, names: vec![], refs: refs.into_iter().collect(), body });
            true
        }
        "lexical_declaration" | "variable_declaration" => {
            let mut c = decl.walk();
            let decls: Vec<Node> = decl.named_children(&mut c).filter(|n| n.kind() == "variable_declarator").collect();
            collect_k(outer, src, &|_| false, &mut tokens, &mut refs, JS_REFS);
            let refs: Vec<String> = refs.into_iter().collect();
            let names: Vec<String> = decls.iter().filter_map(|d| d.child_by_field_name("name").filter(|n| n.kind() == "identifier").map(|n| text(n, src).to_string())).collect();
            let all_simple = !decls.is_empty() && names.len() == decls.len();
            if decls.len() == 1 && all_simple {
                let value = decls[0].child_by_field_name("value");
                if matches!(value.map(|v| v.kind()), Some("arrow_function") | Some("function_expression") | Some("function") | Some("generator_function")) {
                    let body = value.and_then(|v| v.child_by_field_name("body")).map(|b| (b.start_position().row as u32 + 1, b.end_position().row as u32 + 1)).unwrap_or((0, 0));
                    units.push(RawUnit { key: names[0].clone(), kind: RawKind::Func, tokens, names: vec![], refs, body });
                    return true;
                }
            }
            let names = if all_simple { names } else { vec![] };
            let key = js_stmt_key(&names, positional, used);
            units.push(RawUnit { key, kind: RawKind::Stmt, tokens, names, refs, body: (0, 0) });
            true
        }
        "class_declaration" | "abstract_class_declaration" => {
            let Some(name) = name_of(decl) else { return false };
            let mut methods: Vec<Node> = Vec::new();
            if let Some(body) = decl.child_by_field_name("body") {
                let mut c = body.walk();
                for m in body.named_children(&mut c) {
                    // Plain methods become units; accessors, fields and static blocks stay in the header.
                    if m.kind() == "method_definition" && m.child_by_field_name("name").map(|n| matches!(n.kind(), "property_identifier" | "private_property_identifier")).unwrap_or(false) {
                        let mut cc = m.walk();
                        let accessor = m.children(&mut cc).any(|k| matches!(k.kind(), "get" | "set"));
                        if !accessor {
                            methods.push(m);
                        }
                    }
                }
            }
            let skip_ids: Vec<usize> = methods.iter().map(|m| m.id()).collect();
            collect_k(outer, src, &|n| skip_ids.contains(&n.id()), &mut tokens, &mut refs, JS_REFS);
            // `export default class C`: importers may bind any name, so no names (any change counts).
            let names = if is_default { vec![] } else { vec![name.clone()] };
            let key = if names.is_empty() { js_stmt_key(&[], positional, used) } else { format!("class:{name}") };
            let kind = if names.is_empty() { RawKind::Stmt } else { RawKind::Class };
            units.push(RawUnit { key, kind, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
            for m in methods {
                let mname = m.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_default();
                let mut t = String::new();
                let mut r: std::collections::BTreeSet<String> = Default::default();
                collect_k(m, src, &|_| false, &mut t, &mut r, JS_REFS);
                let body = m.child_by_field_name("body").map(|b| (b.start_position().row as u32 + 1, b.end_position().row as u32 + 1)).unwrap_or((0, 0));
                units.push(RawUnit { key: format!("{name}.{mname}"), kind: RawKind::Func, tokens: t, names: vec![], refs: r.into_iter().collect(), body });
            }
            true
        }
        "interface_declaration" | "type_alias_declaration" | "enum_declaration" => {
            let Some(name) = name_of(decl) else { return false };
            collect_k(outer, src, &|_| false, &mut tokens, &mut refs, JS_REFS);
            let names = vec![name];
            let key = js_stmt_key(&names, positional, used);
            units.push(RawUnit { key, kind: RawKind::Stmt, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
            true
        }
        // Everything else (imports, expressions, control flow, namespaces) is a generic statement.
        _ => false,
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
mod tests {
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

    #[test]
    fn swift_conditional_compilation_and_parse_errors_mean_file_level() {
        assert!(swift_units("#if os(Linux)\nfunc f() {}\n#endif\n").is_none());
        assert!(swift_units("func f( {").is_none());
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
        for f in ["<List<T>>.ext(Int,String...)", "top(Map<String,List<Int>>,(Int)->Unit)", "P.<init>(Int)", "P.z:get", "P.z:set", "P.m(Int)", "P.Companion.c()", "P.Inner.i()", "P.I.def()", "Obj.o()", "Color.f()"] {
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
                ("n:Opts", RawKind::Stmt),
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
}
