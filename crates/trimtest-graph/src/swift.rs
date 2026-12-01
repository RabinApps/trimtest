use super::*;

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
