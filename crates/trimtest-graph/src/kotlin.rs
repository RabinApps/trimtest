use super::*;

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
