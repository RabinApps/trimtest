use super::*;

const DART_REFS: &[&str] = &["identifier", "type_identifier"];
const DART_TYPES: &[&str] = &["class_declaration", "mixin_declaration", "enum_declaration", "extension_declaration", "extension_type_declaration"];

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
            let key = if node.kind() == "getter_signature" {
                format!("get:{name}")
            } else if setter {
                format!("set:{name}")
            } else {
                name
            };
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
