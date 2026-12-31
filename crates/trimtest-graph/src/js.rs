use super::*;
use std::collections::BTreeSet;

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
    crate::remembered(lang, src, |last| &mut last.js_imports, || read_imports(lang, src))
}

fn read_imports(lang: Lang, src: &str) -> Vec<String> {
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

/// Where `src` first uses something it gets from one of the `packages`, and the name used. An import that nothing
/// uses does not count, nor does a type or one of the `harmless` exports.
pub fn js_package_use(src: &str, packages: &[&str], harmless: &[&str]) -> Option<(usize, String)> {
    // The file name is not known here: TypeScript reads everything but JSX.
    let tree = [Lang::TypeScript, Lang::Tsx].into_iter().filter_map(|l| parse(l, src)).min_by_key(|t| t.root_node().has_error())?;
    let (root, bytes) = (tree.root_node(), src.as_bytes());
    let ours = |n: Option<Node>| n.and_then(|n| string_value(n, bytes)).is_some_and(|m| packages.contains(&m.as_str()));
    let safe = |n: Option<Node>| n.is_some_and(|n| harmless.contains(&text(n, bytes)));
    let is_type = |n: Node| (0..n.child_count()).filter_map(|i| n.child(i as _)).any(|c| c.kind() == "type");
    // Names that stand for one export, and names that stand for the whole package.
    let (mut one, mut whole): (Vec<&str>, Vec<&str>) = Default::default();
    let mut used: Vec<(usize, String)> = Vec::new();
    let place = |n: Node| (n.start_byte(), text(n, bytes).lines().next().unwrap_or("").to_string());
    walk(root, &mut |n| match n.kind() {
        "import_statement" if ours(n.child_by_field_name("source")) && !is_type(n) => walk(n, &mut |p| match p.kind() {
            "import_specifier" if !is_type(p) && !safe(p.child_by_field_name("name")) => {
                one.extend(p.child_by_field_name("alias").or_else(|| p.child_by_field_name("name")).map(|x| text(x, bytes)));
            }
            "identifier" if p.parent().is_some_and(|q| matches!(q.kind(), "import_clause" | "namespace_import")) => whole.push(text(p, bytes)),
            _ => {}
        }),
        // Passed on to whoever imports this file.
        "export_statement" if ours(n.child_by_field_name("source")) && !is_type(n) => {
            let mut names = 0;
            let mut risky = false;
            walk(n, &mut |p| {
                if p.kind() == "export_specifier" {
                    names += 1;
                    risky |= !is_type(p) && !safe(p.child_by_field_name("name"));
                }
            });
            if risky || names == 0 {
                used.push(place(n));
            }
        }
        "call_expression" => {
            let f = n.child_by_field_name("function").map(|f| text(f, bytes)).unwrap_or("");
            if !JS_CALLS.contains(&f) || f.ends_with("ock") || !ours(n.child_by_field_name("arguments").and_then(|a| a.named_child(0))) {
                return;
            }
            let mut at = n;
            while let Some(p) = at.parent().filter(|p| matches!(p.kind(), "await_expression" | "parenthesized_expression")) {
                at = p;
            }
            let Some(p) = at.parent() else { return };
            match (p.kind(), p.child_by_field_name("name")) {
                ("variable_declarator", Some(name)) if name.kind() == "identifier" => whole.push(text(name, bytes)),
                ("variable_declarator", Some(name)) => walk(name, &mut |x| match x.kind() {
                    "shorthand_property_identifier_pattern" if !safe(Some(x)) => one.push(text(x, bytes)),
                    "pair_pattern" if !safe(x.child_by_field_name("key")) => one.extend(x.child_by_field_name("value").map(|v| text(v, bytes))),
                    // `{ build = other }`: rare enough to count without following it.
                    "object_assignment_pattern" | "assignment_pattern" => used.push(place(x)),
                    "rest_pattern" => one.extend(x.named_child(0).map(|v| text(v, bytes))),
                    _ => {}
                }),
                ("member_expression", _) if safe(p.child_by_field_name("property")) => {}
                ("expression_statement", _) => {}
                _ => used.push(place(n)),
            }
        }
        _ => {}
    });
    walk(root, &mut |n| {
        if !matches!(n.kind(), "identifier" | "shorthand_property_identifier") {
            return;
        }
        let Some(p) = n.parent() else { return };
        let binds = p.kind() == "variable_declarator" && p.child_by_field_name("name").is_some_and(|x| x.id() == n.id());
        if binds || matches!(p.kind(), "import_specifier" | "import_clause" | "namespace_import" | "pair_pattern" | "rest_pattern" | "type_query" | "nested_type_identifier") {
            return;
        }
        let name = text(n, bytes);
        let member = p.kind() == "member_expression" && safe(p.child_by_field_name("property"));
        if one.contains(&name) || (whole.contains(&name) && !member) {
            used.push(place(n));
        }
    });
    used.into_iter().min()
}

/// What a file calls to declare its tests: the modules it imports the called functions from (`node:test`,
/// `@playwright/test`, `./fixtures`), and `Deno` for `Deno.test`. An imported test function that is never called
/// (`import { mock } from 'node:test'`) does not count, and a comment never does. A module other than `node:test`
/// and `bun:test` is listed generously: anything of it that is called like a test function counts.
/// `None` when the file does not parse cleanly.
pub fn js_test_modules(lang: Lang, src: &str) -> Option<BTreeSet<String>> {
    const NAMES: &[&str] = &["test", "it", "describe", "suite"];
    let tree = parse(lang, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    // (module, name in that module or `*`, name here)
    let mut bound: Vec<(String, String, String)> = Vec::new();
    // Called functions: the first identifier and the last property (`t.describe.only` is `t`, `only`).
    let mut called: Vec<(String, Option<String>)> = Vec::new();
    let mut out: BTreeSet<String> = Default::default();
    walk(tree.root_node(), &mut |node| match node.kind() {
        "import_statement" => {
            let Some(module) = node.child_by_field_name("source").and_then(|s| string_value(s, bytes)) else { return };
            walk(node, &mut |n| match n.kind() {
                "import_specifier" => {
                    let field = |f: &str| n.child_by_field_name(f).map(|x| text(x, bytes).to_string());
                    let Some(name) = field("name") else { return };
                    let local = field("alias").unwrap_or_else(|| name.clone());
                    bound.push((module.clone(), name, local));
                }
                "namespace_import" | "import_clause" => {
                    let mut c = n.walk();
                    for id in n.named_children(&mut c).filter(|x| x.kind() == "identifier") {
                        bound.push((module.clone(), "*".to_string(), text(id, bytes).to_string()));
                    }
                }
                _ => {}
            });
        }
        "variable_declarator" => {
            let (Some(name), Some(mut value)) = (node.child_by_field_name("name"), node.child_by_field_name("value")) else { return };
            if value.kind() == "await_expression" {
                let Some(inner) = value.named_child(0) else { return };
                value = inner;
            }
            let loads = value.kind() == "call_expression" && value.child_by_field_name("function").is_some_and(|f| matches!(text(f, bytes), "require" | "import"));
            let first = value.child_by_field_name("arguments").filter(|_| loads).and_then(|a| a.named_child(0));
            let Some(module) = first.and_then(|s| string_value(s, bytes)) else { return };
            if name.kind() == "identifier" {
                bound.push((module, "*".to_string(), text(name, bytes).to_string()));
                return;
            }
            let mut c = name.walk();
            for p in name.named_children(&mut c) {
                let key = p.child_by_field_name("key").unwrap_or(p);
                let local = p.child_by_field_name("value").unwrap_or(p);
                bound.push((module.clone(), text(key, bytes).to_string(), text(local, bytes).to_string()));
            }
        }
        "call_expression" => {
            let Some(callee) = node.child_by_field_name("function") else { return };
            if text(callee, bytes) == "Deno.test" {
                out.insert("Deno".to_string());
            }
            let last = callee.child_by_field_name("property").map(|p| text(p, bytes).to_string());
            let mut root = callee;
            while let Some(object) = root.child_by_field_name("object") {
                root = object;
            }
            if root.kind() == "identifier" {
                called.push((text(root, bytes).to_string(), last));
            }
        }
        _ => {}
    });
    for (module, name, local) in bound {
        let named = NAMES.contains(&name.as_str());
        let strict = matches!(module.as_str(), "node:test" | "bun:test");
        let declares = |last: &Option<String>| match last.as_deref() {
            Some(l) => NAMES.contains(&l) || (strict && (named || name == "*") && matches!(l, "only" | "skip" | "todo")) || (!strict && named),
            None => named || (strict && name == "*") || (!strict && NAMES.contains(&local.as_str())),
        };
        if called.iter().any(|(root, last)| *root == local && declares(last)) {
            out.insert(module);
        }
    }
    Some(out)
}

/// Split a JS/TS module into units, like `python_units`: top-level functions (declarations and
/// `const f = () => ..`), class methods (`Cls.m`), class headers (`class:Cls`) and everything else as
/// statements (`n:NAME` for simple declarations, `x:#i` otherwise, including imports and re-exports).
/// Default exports are anonymous to importers, so they carry no names (any change counts).
/// `None` when the file does not parse cleanly.
///
/// A function passed to a call in such a statement (`const T = define('T', (inst) => { .. })`) runs only when something
/// calls it, so it is a function unit of its own (`n:T>1`), and the statement keeps everything around it.
/// Interfaces and type aliases are `Type` units (`type:NAME`): they never run.
pub fn js_units(lang: Lang, src: &str) -> Option<Vec<RawUnit>> {
    crate::remembered(lang, src, |last| &mut last.js_units, || js_units_with_callbacks(lang, src).map(|(units, _)| units))
}

/// The start byte of each callback that is a unit of its own -> the unit's key.
type Callbacks = std::collections::BTreeMap<usize, String>;

fn js_units_with_callbacks(lang: Lang, src: &str) -> Option<(Vec<RawUnit>, Callbacks)> {
    let tree = parse(lang, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut units: Vec<RawUnit> = Vec::new();
    let mut callbacks = Callbacks::new();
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
        let done = decl.map(|d| js_decl(d, child, is_default, bytes, &mut units, &mut callbacks, &mut positional, &mut used)).unwrap_or(false);
        if !done {
            let mut tokens = String::new();
            let mut refs: std::collections::BTreeSet<String> = Default::default();
            let split = if child.kind() == "expression_statement" { callbacks_of(child) } else { vec![] };
            collect_around(child, bytes, &split, &mut tokens, &mut refs);
            if is_export && text(child, bytes).trim_start().starts_with("export *") {
                refs.insert("*".to_string()); // `export * from` re-exports names we cannot see
            }
            // `import type` and `export type { .. }` leave nothing behind when the types are removed. They are numbered
            // apart, so that adding one does not renumber the statements that run.
            let mut cc = child.walk();
            let erased = matches!(child.kind(), "import_statement" | "export_statement") && child.children(&mut cc).nth(1).is_some_and(|n| n.kind() == "type");
            let (kind, key) = if erased { (RawKind::Type, js_type_key("#", &mut used)) } else { (RawKind::Stmt, js_stmt_key(&[], &mut positional, &mut used)) };
            units.push(RawUnit { key: key.clone(), kind, tokens, names: vec![], refs: refs.into_iter().collect(), body: (0, 0) });
            push_callbacks(&key, &split, bytes, &mut units, &mut callbacks);
        }
    }
    Some((units, callbacks))
}

const FUNCTIONS: &[&str] = &["arrow_function", "function_expression", "function", "generator_function", "function_declaration", "generator_function_declaration", "method_definition"];

/// The functions passed directly to a call in statement `n`, outside any other function or class, in source order.
/// Only those whose body has lines of its own: line coverage must be able to tell the body from the call around it.
fn callbacks_of(n: Node) -> Vec<Node> {
    let mut out = Vec::new();
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        if matches!(n.kind(), "arrow_function" | "function_expression") && n.parent().is_some_and(|p| p.kind() == "arguments") && own_lines(n).is_some() {
            out.push(n);
        }
        if FUNCTIONS.contains(&n.kind()) || n.kind() == "class_body" {
            continue;
        }
        let mut c = n.walk();
        let children: Vec<Node> = n.children(&mut c).collect();
        stack.extend(children.into_iter().rev());
    }
    out
}

/// 1-based lines strictly between the braces of a function body, when every statement in it is on such a line.
fn own_lines(function: Node) -> Option<(u32, u32)> {
    let body = function.child_by_field_name("body").filter(|b| b.kind() == "statement_block")?;
    let (open, close) = (body.start_position().row, body.end_position().row);
    let mut c = body.walk();
    let inside: Vec<Node> = body.named_children(&mut c).collect();
    let apart = !inside.is_empty() && inside.iter().all(|s| s.start_position().row > open && s.end_position().row < close);
    // Rows are 0-based: `open + 2` is the 1-based line after the brace, `close` the one before the closing brace.
    apart.then_some((open as u32 + 2, close as u32))
}

/// The tokens and references of `n` without its `split` callbacks, each of which leaves a mark.
fn collect_around(n: Node, src: &[u8], split: &[Node], tokens: &mut String, refs: &mut BTreeSet<String>) {
    let ids: Vec<usize> = split.iter().map(|c| c.id()).collect();
    collect_k(n, src, &|x| ids.contains(&x.id()), tokens, refs, JS_REFS);
    tokens.push_str(&"\u{2}callback\u{1}".repeat(split.len()));
}

fn push_callbacks(key: &str, split: &[Node], src: &[u8], units: &mut Vec<RawUnit>, callbacks: &mut Callbacks) {
    for (i, f) in split.iter().enumerate() {
        let (mut tokens, mut refs) = (String::new(), BTreeSet::new());
        collect_k(*f, src, &|_| false, &mut tokens, &mut refs, JS_REFS);
        let key = format!("{key}>{}", i + 1);
        callbacks.insert(f.start_byte(), key.clone());
        units.push(RawUnit { key, kind: RawKind::Func, tokens, names: vec![], refs: refs.into_iter().collect(), body: own_lines(*f).unwrap_or((0, 0)) });
    }
}

/// The functions a module creates when it loads, for matching them with the functions a runtime lists in source order.
#[derive(Debug, PartialEq)]
pub struct ModuleFunctions {
    /// How many names the module exports itself or passes on by name (`export *` aside).
    pub exports: usize,
    /// In source order: the name the runtime gives the function (empty for one without, `None` when unsure), and the
    /// key of its unit if it is a callback that has one.
    pub functions: Vec<(Option<String>, Option<String>)>,
}

/// `None` when the file does not parse, or holds something at module level that compiles into functions of its own
/// (a class, an enum, a namespace, a decorator) or that a test runner moves (`vi.mock`).
pub fn js_module_functions(lang: Lang, src: &str) -> Option<ModuleFunctions> {
    let (_, callbacks) = js_units_with_callbacks(lang, src)?;
    if ["vi.mock", "vi.doMock", "vi.hoisted", "vi.unmock", "vitest.mock", "vitest.hoisted"].iter().any(|m| src.contains(m)) {
        return None;
    }
    let tree = parse(lang, src)?;
    let bytes = src.as_bytes();
    let mut out = ModuleFunctions { exports: 0, functions: Vec::new() };
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "class_declaration" | "abstract_class_declaration" | "class" | "enum_declaration" | "internal_module" | "module" | "decorator" | "import_alias" | "import_require_clause" => return None,
            "ambient_declaration" | "interface_declaration" | "type_alias_declaration" | "function_signature" | "type_annotation" | "type_arguments" | "type_parameters" => continue,
            "export_statement" => out.exports += exported_names(n)?,
            k if FUNCTIONS.contains(&k) => {
                out.functions.push((function_name(n, bytes), callbacks.get(&n.start_byte()).cloned()));
                continue;
            }
            _ => {}
        }
        let mut c = n.walk();
        let children: Vec<Node> = n.children(&mut c).collect();
        stack.extend(children.into_iter().rev());
    }
    Some(out)
}

/// Does the file apply a decorator (`@Injectable()`)? A mention in a comment or a string is none. A file that does not
/// parse may.
pub fn js_has_decorator(lang: Lang, src: &str) -> bool {
    if !src.contains('@') {
        return false;
    }
    let Some(tree) = parse(lang, src).filter(|t| !t.root_node().has_error()) else { return true };
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if n.kind() == "decorator" {
            return true;
        }
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    false
}

/// The name V8 reports: its own, or that of the variable it is assigned to. A function passed to a call has none.
fn function_name(n: Node, src: &[u8]) -> Option<String> {
    if let Some(name) = n.child_by_field_name("name") {
        // An accessor (`get x`) or a computed name depends on the engine.
        let plain = n.kind() != "method_definition";
        return plain.then(|| text(name, src).to_string());
    }
    let parent = n.parent()?;
    match parent.kind() {
        "arguments" => Some(String::new()),
        "variable_declarator" => parent.child_by_field_name("name").filter(|x| x.kind() == "identifier").map(|x| text(x, src).to_string()),
        _ => None,
    }
}

/// How many names an export statement adds to the module, types aside.
fn exported_names(n: Node) -> Option<usize> {
    let mut c = n.walk();
    let children: Vec<Node> = n.children(&mut c).collect();
    let has = |k: &str| children.iter().any(|x| x.kind() == k);
    if children.get(1).is_some_and(|x| x.kind() == "type") {
        return Some(0);
    }
    if has("default") || has("namespace_export") {
        return Some(1);
    }
    if let Some(clause) = children.iter().find(|x| x.kind() == "export_clause") {
        let mut cc = clause.walk();
        let count = clause.named_children(&mut cc).filter(|s| s.kind() == "export_specifier" && s.child(0).is_none_or(|k| k.kind() != "type")).count();
        return Some(count);
    }
    let Some(decl) = n.child_by_field_name("declaration") else { return Some(0) };
    match decl.kind() {
        "interface_declaration" | "type_alias_declaration" | "ambient_declaration" | "function_signature" => Some(0),
        "lexical_declaration" | "variable_declaration" => {
            let mut cc = decl.walk();
            let names: Vec<Node> = decl.named_children(&mut cc).filter(|d| d.kind() == "variable_declarator").collect();
            names.iter().all(|d| d.child_by_field_name("name").is_some_and(|x| x.kind() == "identifier")).then_some(names.len())
        }
        _ => Some(1),
    }
}

/// The marked references of function `f`, declared by `whole`, when its return type is written out (see [`SIGNATURE`]).
fn signature_refs(whole: Node, f: Node, src: &[u8]) -> Vec<String> {
    let (Some(_), Some(body)) = (f.child_by_field_name("return_type"), f.child_by_field_name("body")) else { return vec![] };
    let mut names = BTreeSet::new();
    collect_k(whole, src, &|n| n.id() == body.id(), &mut String::new(), &mut names, JS_REFS);
    std::iter::once(String::new()).chain(names).map(|n| format!("{SIGNATURE}{n}")).collect()
}

/// Can evaluating `n` neither fail nor be noticed by other code? True for literals, functions, and arrays, objects,
/// sets and maps of those. Anything that reads a name or makes another call may run code of its own.
fn only_makes_a_value(n: Node, src: &[u8]) -> bool {
    let mut c = n.walk();
    let children: Vec<Node> = n.named_children(&mut c).filter(|x| x.kind() != "comment").collect();
    let all = |nodes: &[Node]| nodes.iter().all(|x| only_makes_a_value(*x, src));
    match n.kind() {
        "string" | "number" | "true" | "false" | "null" | "undefined" | "regex" | "arrow_function" | "function_expression" | "generator_function" => true,
        // `{ run() {} }`: a method runs when it is called, like a function under a key.
        "method_definition" => n.child_by_field_name("name").is_some_and(|k| k.kind() != "computed_property_name"),
        "template_string" => children.iter().all(|x| x.kind() != "template_substitution"),
        "array" | "object" | "parenthesized_expression" => all(&children),
        "pair" => n.child_by_field_name("key").is_some_and(|k| k.kind() != "computed_property_name") && n.child_by_field_name("value").is_some_and(|v| only_makes_a_value(v, src)),
        // `x as const`, `x satisfies T`: the type is gone at run time.
        "as_expression" | "satisfies_expression" => children.first().is_some_and(|x| only_makes_a_value(*x, src)),
        "unary_expression" => n.child_by_field_name("argument").is_some_and(|a| a.kind() == "number") && n.child_by_field_name("operator").is_some_and(|o| text(o, src) == "-"),
        "new_expression" => {
            let args = n.child_by_field_name("arguments").map(|a| {
                let mut c = a.walk();
                a.named_children(&mut c).filter(|x| x.kind() != "comment").collect::<Vec<_>>()
            });
            let args = args.unwrap_or_default();
            let entries = |x: &Node| x.kind() == "array" && only_makes_a_value(*x, src);
            let pairs = |x: &Node| {
                let mut c = x.walk();
                let ok = entries(x) && x.named_children(&mut c).filter(|e| e.kind() != "comment").all(|e| e.kind() == "array");
                ok
            };
            let class = n.child_by_field_name("constructor").filter(|x| x.kind() == "identifier").map(|x| text(x, src)).unwrap_or("");
            let fits = match class {
                "Set" => args.is_empty() || args.len() == 1 && entries(&args[0]),
                "Map" => args.is_empty() || args.len() == 1 && pairs(&args[0]),
                "WeakMap" | "WeakSet" => args.is_empty(),
                _ => false,
            };
            fits && !names_its_own(n, class, src)
        }
        _ => false,
    }
}

/// Does the file of `n` use `class` for anything but `new class()` and types? It may then declare one of its own.
fn names_its_own(n: Node, class: &str, src: &[u8]) -> bool {
    let mut root = n;
    while let Some(p) = root.parent() {
        root = p;
    }
    let mut own = false;
    walk(root, &mut |x| {
        let declared = x.kind() == "type_identifier" && x.parent().is_some_and(|p| p.kind().ends_with("class_declaration"));
        let used = matches!(x.kind(), "identifier" | "shorthand_property_identifier_pattern") && x.parent().is_none_or(|p| p.kind() != "new_expression" && p.kind() != "binary_expression");
        own |= (declared || used) && text(x, src) == class;
    });
    own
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
    if *n == 1 {
        base
    } else {
        format!("{base}#{n}")
    }
}

fn js_type_key(name: &str, used: &mut std::collections::BTreeMap<String, usize>) -> String {
    let base = format!("type:{name}");
    let n = used.entry(base.clone()).or_insert(0);
    *n += 1;
    if *n == 1 {
        base
    } else {
        format!("{base}#{n}")
    }
}

/// Handle one declaration. Returns false when it should be treated as a generic positional statement.
#[allow(clippy::too_many_arguments)]
fn js_decl(
    decl: Node,
    outer: Node,
    is_default: bool,
    src: &[u8],
    units: &mut Vec<RawUnit>,
    callbacks: &mut Callbacks,
    positional: &mut usize,
    used: &mut std::collections::BTreeMap<String, usize>,
) -> bool {
    let name_of = |n: Node| n.child_by_field_name("name").map(|x| text(x, src).to_string());
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    match decl.kind() {
        "function_declaration" | "generator_function_declaration" => {
            let Some(name) = name_of(decl) else { return false };
            collect_k(outer, src, &|_| false, &mut tokens, &mut refs, JS_REFS);
            refs.extend(signature_refs(outer, decl, src));
            let body = decl.child_by_field_name("body").map(|b| (b.start_position().row as u32 + 1, b.end_position().row as u32 + 1)).unwrap_or((0, 0));
            units.push(RawUnit { key: name, kind: RawKind::Func, tokens, names: vec![], refs: refs.into_iter().collect(), body });
            true
        }
        "lexical_declaration" | "variable_declaration" => {
            let mut c = decl.walk();
            let decls: Vec<Node> = decl.named_children(&mut c).filter(|n| n.kind() == "variable_declarator").collect();
            let split = callbacks_of(decl);
            collect_around(outer, src, &split, &mut tokens, &mut refs);
            let refs: Vec<String> = refs.into_iter().collect();
            let names: Vec<String> = decls.iter().filter_map(|d| d.child_by_field_name("name").filter(|n| n.kind() == "identifier").map(|n| text(n, src).to_string())).collect();
            let all_simple = !decls.is_empty() && names.len() == decls.len();
            if decls.len() == 1 && all_simple {
                let value = decls[0].child_by_field_name("value");
                if matches!(value.map(|v| v.kind()), Some("arrow_function") | Some("function_expression") | Some("function") | Some("generator_function")) {
                    let body = value.and_then(|v| v.child_by_field_name("body")).map(|b| (b.start_position().row as u32 + 1, b.end_position().row as u32 + 1)).unwrap_or((0, 0));
                    let refs = refs.into_iter().chain(value.map(|v| signature_refs(outer, v, src)).unwrap_or_default()).collect();
                    units.push(RawUnit { key: names[0].clone(), kind: RawKind::Func, tokens, names: vec![], refs, body });
                    return true;
                }
            }
            let names = if all_simple { names } else { vec![] };
            let key = js_stmt_key(&names, positional, used);
            let private = all_simple && outer.kind() != "export_statement" && decls.iter().all(|d| d.child_by_field_name("value").is_none_or(|v| only_makes_a_value(v, src)));
            let kind = if private { RawKind::PrivateValue } else { RawKind::Stmt };
            units.push(RawUnit { key: key.clone(), kind, tokens, names, refs, body: (0, 0) });
            push_callbacks(&key, &split, src, units, callbacks);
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
                r.extend(signature_refs(m, m, src));
                let body = m.child_by_field_name("body").map(|b| (b.start_position().row as u32 + 1, b.end_position().row as u32 + 1)).unwrap_or((0, 0));
                units.push(RawUnit { key: format!("{name}.{mname}"), kind: RawKind::Func, tokens: t, names: vec![], refs: r.into_iter().collect(), body });
            }
            true
        }
        // An overload has no body: like a type, nothing of it is left at run time.
        "interface_declaration" | "type_alias_declaration" | "function_signature" => {
            let Some(name) = name_of(decl) else { return false };
            collect_k(outer, src, &|_| false, &mut tokens, &mut refs, JS_REFS);
            // Numbered apart from values: a type and a constant often share a name, and an added type must not renumber it.
            let key = js_type_key(&name, used);
            let kind = if outer.kind() == "export_statement" { RawKind::Type } else { RawKind::PrivateType };
            units.push(RawUnit { key, kind, tokens, names: vec![name], refs: refs.into_iter().collect(), body: (0, 0) });
            true
        }
        "enum_declaration" => {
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
