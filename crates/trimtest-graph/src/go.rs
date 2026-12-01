use super::*;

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
    if ptr {
        format!("(*{ty}).{name}")
    } else {
        format!("({ty}).{name}")
    }
}

/// Does a function body contain at least one statement? Statement-less functions never show in a coverage
/// profile, so a test that called one would look as if it had not: they are kept as always-counting statements.
fn go_has_statements(node: Node) -> bool {
    node.child_by_field_name("body")
        .and_then(|b| b.named_children(&mut b.walk()).find(|c| c.kind() == "statement_list").map(|l| l.named_children(&mut l.walk()).any(|s| s.kind() != "comment")))
        .unwrap_or(false)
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
