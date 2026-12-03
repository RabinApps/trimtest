//! The literal value a JS/TS config file exports, as far as it can be read without running it.
use super::*;

/// A statically readable value. Anything that needs evaluation is `Opaque`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lit {
    Str(String),
    /// A regex literal: pattern and flags.
    Regex(String, String),
    Array(Vec<Lit>),
    /// Properties in source order. A spread or computed key appears under the key `...`.
    Object(Vec<(String, Lit)>),
    Opaque,
}

impl Lit {
    pub fn get(&self, key: &str) -> Option<&Lit> {
        match self {
            Lit::Object(o) => o.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    /// Does this object hold properties that cannot be seen (a spread)?
    pub fn has_spread(&self) -> bool {
        self.get("...").is_some()
    }
}

/// The value of `export default` / `module.exports`, looking through `defineConfig(..)` and friends,
/// casts and top-level constants. `Opaque` when there is none or it cannot be read.
pub fn js_config(lang: Lang, src: &str) -> Lit {
    let Some(tree) = parse(lang, src) else { return Lit::Opaque };
    let root = tree.root_node();
    if root.has_error() {
        return Lit::Opaque;
    }
    let bytes = src.as_bytes();
    let mut consts: Vec<(String, Node)> = Vec::new();
    let mut exported: Option<Node> = None;
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        match stmt.kind() {
            "export_statement" => {
                if let Some(v) = stmt.child_by_field_name("value") {
                    exported = Some(v);
                } else if let Some(d) = stmt.child_by_field_name("declaration") {
                    declarators(d, bytes, &mut consts);
                }
            }
            "lexical_declaration" | "variable_declaration" => declarators(stmt, bytes, &mut consts),
            "expression_statement" => {
                if let Some(a) = stmt.named_child(0).filter(|n| n.kind() == "assignment_expression") {
                    if a.child_by_field_name("left").map(|l| text(l, bytes)) == Some("module.exports") {
                        exported = a.child_by_field_name("right");
                    }
                }
            }
            _ => {}
        }
    }
    exported.map(|n| eval(n, bytes, &consts, 0)).unwrap_or(Lit::Opaque)
}

fn declarators<'a>(decl: Node<'a>, src: &[u8], out: &mut Vec<(String, Node<'a>)>) {
    let mut c = decl.walk();
    for d in decl.named_children(&mut c).filter(|n| n.kind() == "variable_declarator") {
        if let (Some(n), Some(v)) = (d.child_by_field_name("name"), d.child_by_field_name("value")) {
            out.push((text(n, src).to_string(), v));
        }
    }
}

fn named<'a>(node: Node<'a>) -> Vec<Node<'a>> {
    let mut c = node.walk();
    node.named_children(&mut c).filter(|n| n.kind() != "comment").collect()
}

fn eval(node: Node, src: &[u8], consts: &[(String, Node)], depth: u32) -> Lit {
    if depth > 16 {
        return Lit::Opaque;
    }
    let again = |n: Node| eval(n, src, consts, depth + 1);
    match node.kind() {
        "string" => string_value(node, src).map(Lit::Str).unwrap_or(Lit::Opaque),
        "template_string" if named(node).iter().all(|n| n.kind() != "template_substitution") => string_value(node, src).map(Lit::Str).unwrap_or(Lit::Opaque),
        "regex" => {
            let field = |f: &str| node.child_by_field_name(f).map(|n| text(n, src).to_string()).unwrap_or_default();
            Lit::Regex(field("pattern"), field("flags"))
        }
        "array" => Lit::Array(named(node).into_iter().map(again).collect()),
        "object" => Lit::Object(
            named(node)
                .into_iter()
                .map(|p| match p.kind() {
                    "pair" => {
                        let key = p.child_by_field_name("key");
                        let value = p.child_by_field_name("value").map(again).unwrap_or(Lit::Opaque);
                        match key {
                            Some(k) if k.kind() == "string" => (string_value(k, src).unwrap_or_default(), value),
                            Some(k) if k.kind() != "computed_property_name" => (text(k, src).to_string(), value),
                            _ => ("...".to_string(), Lit::Opaque),
                        }
                    }
                    "shorthand_property_identifier" => (text(p, src).to_string(), lookup(text(p, src), src, consts, depth)),
                    "method_definition" => (p.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_default(), Lit::Opaque),
                    _ => ("...".to_string(), Lit::Opaque),
                })
                .collect(),
        ),
        "identifier" => lookup(text(node, src), src, consts, depth),
        "parenthesized_expression" | "as_expression" | "satisfies_expression" | "non_null_expression" => named(node).first().map(|n| again(*n)).unwrap_or(Lit::Opaque),
        "call_expression" => {
            let f = node.child_by_field_name("function").map(|f| text(f, src)).unwrap_or("");
            let args = node.child_by_field_name("arguments").map(named).unwrap_or_default();
            match f {
                "defineConfig" | "defineProject" | "defineWorkspace" if args.len() == 1 => again(args[0]),
                // `path.join(__dirname, "e2e")`: relative to the config's own directory.
                "path.join" | "path.resolve" | "join" | "resolve" if args.first().map(|a| text(*a, src)) == Some("__dirname") => {
                    let parts: Vec<Lit> = args[1..].iter().map(|a| again(*a)).collect();
                    let strs: Vec<&str> = parts.iter().filter_map(|p| if let Lit::Str(s) = p { Some(s.as_str()) } else { None }).collect();
                    if strs.len() == parts.len() {
                        Lit::Str(if strs.is_empty() { ".".to_string() } else { strs.join("/") })
                    } else {
                        Lit::Opaque
                    }
                }
                // `mergeConfig(base, {..})`: what the later object says is visible, the rest is not.
                "mergeConfig" => match args.last().map(|a| again(*a)) {
                    Some(Lit::Object(mut o)) => {
                        o.push(("...".to_string(), Lit::Opaque));
                        Lit::Object(o)
                    }
                    _ => Lit::Opaque,
                },
                _ => Lit::Opaque,
            }
        }
        // `defineConfig(({ mode }) => ({ .. }))`, or a body with a single `return`.
        "arrow_function" | "function_expression" => match node.child_by_field_name("body") {
            Some(b) if b.kind() == "statement_block" => {
                // A return anywhere else (an `if` branch) means the value depends on evaluation.
                let mut returns = 0;
                walk(b, &mut |n| returns += usize::from(n.kind() == "return_statement"));
                match named(b).into_iter().find(|n| n.kind() == "return_statement") {
                    Some(r) if returns == 1 => named(r).first().map(|n| again(*n)).unwrap_or(Lit::Opaque),
                    _ => Lit::Opaque,
                }
            }
            Some(b) => again(b),
            None => Lit::Opaque,
        },
        _ => Lit::Opaque,
    }
}

fn lookup(name: &str, src: &[u8], consts: &[(String, Node)], depth: u32) -> Lit {
    consts.iter().find(|(n, _)| n == name).map(|(_, v)| eval(*v, src, consts, depth + 1)).unwrap_or(Lit::Opaque)
}
