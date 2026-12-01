use super::*;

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
