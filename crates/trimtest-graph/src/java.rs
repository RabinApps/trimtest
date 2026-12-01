use super::*;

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
