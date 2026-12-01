use super::*;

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
