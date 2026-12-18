//! The literal value a JS/TS config file exports, as far as it can be read without running it.
use super::*;

/// A statically readable value. Anything that needs evaluation is `Opaque`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lit {
    Str(String),
    Bool(bool),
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
    // A constant the file changes after declaring it is not its initializer.
    let (assigned, passed) = mutations(root, bytes);
    if assigned.iter().any(|n| n == "module") {
        return Lit::Opaque;
    }
    consts.retain(|(n, v)| !assigned.contains(n) && !(passed.contains(n) && matches!(v.kind(), "object" | "array" | "call_expression")));
    exported.map(|n| eval(n, bytes, &consts, 0)).unwrap_or(Lit::Opaque)
}

/// Top-level constants that hold the config file's own directory: `const here =
/// path.dirname(fileURLToPath(import.meta.url))` (or `dirname(..)`, or `import.meta.dirname`). A name is
/// listed only when nothing else in the file binds or assigns it, so every `here` the file reads is that
/// directory: `let`, a nested declaration, a parameter or a second binding of the same name leave it out.
pub fn js_dirname_consts(lang: Lang, src: &str) -> Vec<String> {
    const DIRNAME: [&str; 5] = [
        "import.meta.dirname",
        "path.dirname(fileURLToPath(import.meta.url))",
        "dirname(fileURLToPath(import.meta.url))",
        "path.dirname(url.fileURLToPath(import.meta.url))",
        "dirname(url.fileURLToPath(import.meta.url))",
    ];
    let Some(tree) = parse(lang, src) else { return Vec::new() };
    let root = tree.root_node();
    if root.has_error() {
        return Vec::new();
    }
    let bytes = src.as_bytes();
    let mut found: Vec<(String, Node)> = Vec::new();
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        let decl = match stmt.kind() {
            "export_statement" => stmt.child_by_field_name("declaration"),
            _ => Some(stmt),
        };
        let Some(decl) = decl.filter(|d| d.kind() == "lexical_declaration") else { continue };
        if decl.child_by_field_name("kind").or_else(|| decl.child(0)).map(|k| text(k, bytes)) != Some("const") {
            continue;
        }
        let mut dc = decl.walk();
        for d in decl.named_children(&mut dc).filter(|n| n.kind() == "variable_declarator") {
            let (Some(name), Some(value)) = (d.child_by_field_name("name"), d.child_by_field_name("value")) else { continue };
            let compact: String = text(value, bytes).chars().filter(|c| !c.is_whitespace()).collect();
            if name.kind() == "identifier" && DIRNAME.contains(&compact.as_str()) {
                found.push((text(name, bytes).to_string(), name));
            }
        }
    }
    // Every other mention of the name must be a read in a place that can never bind or assign it; anything
    // else (a parameter, a pattern, a class or function name, an assignment target) leaves the name out.
    found
        .into_iter()
        .filter(|(name, decl)| {
            let mut only_reads = true;
            walk(root, &mut |n| {
                if !matches!(n.kind(), "identifier" | "shorthand_property_identifier_pattern" | "type_identifier") || text(n, bytes) != name || n.id() == decl.id() {
                    return;
                }
                let is = |p: Node, field: &str| p.child_by_field_name(field).is_some_and(|v| v.id() == n.id());
                let read = n.kind() == "identifier"
                    && n.parent().is_some_and(|p| match p.kind() {
                        "arguments" | "return_statement" | "template_substitution" | "binary_expression" => true,
                        "pair" | "variable_declarator" => is(p, "value"),
                        "arrow_function" => is(p, "body"),
                        "member_expression" | "subscript_expression" => is(p, "object"),
                        "assignment_expression" => is(p, "right"),
                        _ => false,
                    });
                only_reads &= read;
            });
            only_reads
        })
        .map(|(name, _)| name)
        .collect()
}

/// Names written to after their declaration (`a.b = ..`, `a.push(..)`), and names handed to a function that
/// could do so. `module` is listed when something is assigned below `module.exports`.
fn mutations(root: Node, src: &[u8]) -> (Vec<String>, Vec<String>) {
    let (mut assigned, mut passed) = (Vec::new(), Vec::new());
    // `const alias = config`: writing through `alias` changes `config`.
    let mut aliases = Vec::new();
    // What a write through `n` may change: the root of its member chain, or, when that is not a plain name
    // (`(a ? b : c).x`), every name in it.
    let bases = |mut n: Node| {
        while let Some(o) = n.child_by_field_name("object").or_else(|| n.child_by_field_name("function")) {
            n = o;
        }
        names_in(n, src)
    };
    walk(root, &mut |n| match n.kind() {
        "assignment_expression" | "augmented_assignment_expression" | "update_expression" | "unary_expression" => {
            if n.kind() == "unary_expression" && n.child_by_field_name("operator").map(|o| text(o, src)) != Some("delete") {
                return;
            }
            let target = n.child_by_field_name("left").or_else(|| n.child_by_field_name("argument"));
            if let Some(t) = target.filter(|t| text(*t, src) != "module.exports") {
                // `({ a: config.testDir } = ..)`: every name in the pattern may be written.
                if matches!(t.kind(), "object_pattern" | "array_pattern") {
                    assigned.extend(names_in(t, src));
                } else {
                    assigned.extend(bases(t));
                }
            }
        }
        "call_expression" => {
            let f = n.child_by_field_name("function");
            let method = f.and_then(|f| f.child_by_field_name("property")).map(|p| text(p, src));
            if matches!(method, Some("push" | "unshift" | "splice" | "pop" | "shift" | "sort" | "reverse" | "fill")) {
                assigned.extend(f.into_iter().flat_map(bases));
            }
            let args = n.child_by_field_name("arguments").map(named).unwrap_or_default();
            // These only read what they are given.
            if !matches!(f.map(|f| text(f, src)), Some("defineConfig" | "defineProject" | "defineWorkspace" | "mergeConfig" | "path.join" | "path.resolve" | "join" | "resolve")) {
                // Including what is wrapped in a literal: `mutate({ inner: config })`.
                for a in args.iter().filter(|a| !is_function(**a)) {
                    passed.extend(names_in(*a, src));
                }
            }
            // `config.projects.forEach((p) => ..)`: writing through `p` changes `config`.
            if let Some(f) = f.filter(|f| f.kind() == "member_expression") {
                let owners = bases(f);
                for a in args.iter().filter(|a| is_function(**a)) {
                    let params = ["parameters", "parameter"].iter().filter_map(|k| a.child_by_field_name(k));
                    for name in params.flat_map(|p| names_in(p, src)) {
                        aliases.extend(owners.iter().map(|o| (name.clone(), o.clone())));
                    }
                }
            }
        }
        "for_in_statement" => {
            if let (Some(left), Some(right)) = (n.child_by_field_name("left"), n.child_by_field_name("right")) {
                for name in names_in(left, src) {
                    aliases.extend(bases(right).into_iter().map(|o| (name.clone(), o)));
                }
            }
        }
        "variable_declarator" => {
            // Any name the value mentions may be reachable through the new one: `a = config`, `[config]`,
            // `{ x: config }`, `flag ? config : other`.
            if let (Some(name), Some(v)) = (n.child_by_field_name("name"), n.child_by_field_name("value").filter(|v| !is_function(*v))) {
                for a in names_in(name, src) {
                    aliases.extend(names_in(v, src).into_iter().map(|o| (a.clone(), o)));
                }
            }
        }
        _ => {}
    });
    // Follow chains (`a = config; b = a; b.x = ..`) until nothing new is found.
    loop {
        let more: Vec<String> = aliases.iter().filter(|(a, b)| (assigned.contains(a) || passed.contains(a)) && !passed.contains(b)).map(|(_, b)| b.clone()).collect();
        if more.is_empty() {
            break;
        }
        // `passed` rather than `assigned`: only a shared object can change this way, never a string.
        passed.extend(more);
    }
    (assigned, passed)
}

fn is_function(node: Node) -> bool {
    matches!(node.kind(), "arrow_function" | "function_expression")
}

/// Every variable named in an expression, pattern or parameter list.
fn names_in(node: Node, src: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    walk(node, &mut |n| {
        if matches!(n.kind(), "identifier" | "shorthand_property_identifier" | "shorthand_property_identifier_pattern") {
            out.push(text(n, src).to_string());
        }
    });
    out
}

/// Names a function binds itself: its parameters and local declarations.
fn bound_by(function: Node, src: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = ["parameters", "parameter"].iter().filter_map(|f| function.child_by_field_name(f)).flat_map(|p| names_in(p, src)).collect();
    walk(function, &mut |n| {
        if matches!(n.kind(), "variable_declarator" | "function_declaration" | "class_declaration") {
            out.extend(n.child_by_field_name("name").into_iter().flat_map(|name| names_in(name, src)));
        }
    });
    out
}

/// Every literal string under an `include` that sits directly in a `test` object, wherever that object is:
/// what is still visible of a config that cannot be evaluated. `coverage.include` and friends are not it.
pub fn js_test_includes(lang: Lang, src: &str) -> Vec<String> {
    let Some(tree) = parse(lang, src) else { return Vec::new() };
    let bytes = src.as_bytes();
    let key = |pair: Node| pair.child_by_field_name("key").map(|k| text(k, bytes).trim_matches(['\'', '"']).to_string());
    let mut out = Vec::new();
    walk(tree.root_node(), &mut |n| {
        if n.kind() != "pair" || key(n).as_deref() != Some("include") {
            return;
        }
        let owner = n.parent().and_then(|object| object.parent()).filter(|p| p.kind() == "pair");
        if owner.and_then(key).as_deref() != Some("test") {
            return;
        }
        if let Some(v) = n.child_by_field_name("value") {
            walk(v, &mut |s| {
                if s.kind() == "string" {
                    out.extend(string_value(s, bytes));
                }
            });
        }
    });
    out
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
        // Escapes are not decoded: a string that has one is unreadable rather than wrong.
        "string" | "template_string" if text(node, src).contains('\\') => Lit::Opaque,
        "string" => string_value(node, src).map(Lit::Str).unwrap_or(Lit::Opaque),
        "true" => Lit::Bool(true),
        "false" => Lit::Bool(false),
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
                            Some(k) if k.kind() == "string" && !text(k, src).contains('\\') => (string_value(k, src).unwrap_or_default(), value),
                            Some(k) if k.kind() == "string" => ("...".to_string(), Lit::Opaque),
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
        "arrow_function" | "function_expression" => {
            // A top-level constant the function shadows is not what its body names.
            let bound = bound_by(node, src);
            let visible: Vec<(String, Node)> = consts.iter().filter(|(n, _)| !bound.contains(n)).cloned().collect();
            let again = |n: Node| eval(n, src, &visible, depth + 1);
            match node.child_by_field_name("body") {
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
            }
        }
        _ => Lit::Opaque,
    }
}

fn lookup(name: &str, src: &[u8], consts: &[(String, Node)], depth: u32) -> Lit {
    consts.iter().find(|(n, _)| n == name).map(|(_, v)| eval(*v, src, consts, depth + 1)).unwrap_or(Lit::Opaque)
}
