use super::*;

/// Import specs for Python: `abs:a.b.c` or `rel:<dots>:<module>`.
pub fn python_imports(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(tree) = parse(Lang::Python, src) else { return vec![ANY_SPEC.to_string()] };
    if tree.root_node().has_error() {
        out.push(ANY_SPEC.to_string());
    }
    let bytes = src.as_bytes();
    static DOTTED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let dotted = DOTTED.get_or_init(|| regex::Regex::new(r"^[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)+$").unwrap());
    static WORD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let word = WORD.get_or_init(|| regex::Regex::new(r"^[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*$").unwrap());
    let mut strings = 0usize;
    let mut capped = false;
    walk(tree.root_node(), &mut |node| match node.kind() {
        // `mock.patch("app.services.send")`, `import_module("a.b")`, `INSTALLED_APPS = ["app.core"]`:
        // a string that is exactly a dotted path may name a module (over-approximation).
        "string" => {
            let mut c = node.walk();
            let content: Vec<Node> = node.children(&mut c).filter(|n| n.kind() == "string_content").collect();
            if let [only] = content.as_slice() {
                let t = text(*only, bytes);
                if t.len() < 200 && dotted.is_match(t) {
                    if strings < 400 {
                        strings += 1;
                        out.push(format!("str:{t}"));
                    } else if !capped {
                        // Past the cap later references would be dropped: reach everything instead.
                        capped = true;
                        out.push(ANY_SPEC.to_string());
                    }
                }
            }
        }
        // `importlib.import_module("helpers")`, `__import__("utils")`: a literal module name, dotted or not.
        // The adapter resolves it like any dotted string, and widens when no project file matches.
        "call" => {
            let callee = node.child_by_field_name("function").map(|f| text(f, bytes)).unwrap_or("");
            let loader = matches!(callee, "import_module" | "importlib.import_module" | "__import__" | "builtins.__import__");
            let first = node.child_by_field_name("arguments").and_then(|a| a.named_child(0));
            if let (true, Some(arg)) = (loader, first.filter(|a| a.kind() == "string")) {
                let mut c = arg.walk();
                let content: Vec<Node> = arg.children(&mut c).filter(|n| n.kind() == "string_content").collect();
                if let [only] = content.as_slice() {
                    let t = text(*only, bytes);
                    if t.len() < 200 && word.is_match(t) {
                        out.push(format!("load:{t}"));
                    }
                }
            }
        }
        // `pytest_plugins = ["pkg.plugin"]` loads modules by name.
        "assignment" => {
            if node.child_by_field_name("left").map(|l| text(l, bytes) == "pytest_plugins").unwrap_or(false) {
                if let Some(right) = node.child_by_field_name("right") {
                    walk(right, &mut |n| {
                        if n.kind() == "string_content" {
                            out.push(format!("abs:{}", text(n, bytes)));
                        }
                    });
                }
            }
        }
        "import_statement" => {
            let mut c = node.walk();
            for child in node.children_by_field_name("name", &mut c) {
                let name = if child.kind() == "aliased_import" { child.child_by_field_name("name") } else { Some(child) };
                if let Some(n) = name {
                    out.push(format!("abs:{}", text(n, bytes)));
                }
            }
        }
        "import_from_statement" => {
            let module = node.child_by_field_name("module_name").map(|m| text(m, bytes).to_string()).unwrap_or_default();
            let dots = module.chars().take_while(|c| *c == '.').count();
            let rest = module[dots..].to_string();
            let mk = |m: &str| {
                if dots > 0 {
                    format!("rel:{}:{}", dots, m)
                } else {
                    format!("abs:{}", m)
                }
            };
            out.push(mk(&rest));
            let mut c = node.walk();
            for child in node.children_by_field_name("name", &mut c) {
                let name = if child.kind() == "aliased_import" { child.child_by_field_name("name") } else { Some(child) };
                if let Some(n) = name {
                    let nm = text(n, bytes);
                    let joined = if rest.is_empty() { nm.to_string() } else { format!("{rest}.{nm}") };
                    out.push(mk(&joined));
                }
            }
        }
        _ => {}
    });
    out
}

fn is_main_guard(node: Node, src: &[u8]) -> bool {
    node.kind() == "if_statement"
        && node
            .child_by_field_name("condition")
            .map(|c| {
                let t = text(c, src);
                t.contains("__name__") && t.contains("__main__")
            })
            .unwrap_or(false)
}

fn bound_names(node: Node, src: &[u8]) -> Vec<String> {
    let Some(first) = (node.kind() == "expression_statement").then(|| node.named_child(0)).flatten() else { return vec![] };
    if !matches!(first.kind(), "assignment" | "augmented_assignment") {
        return vec![];
    }
    let Some(left) = first.child_by_field_name("left") else { return vec![] };
    match left.kind() {
        "identifier" => vec![text(left, src).to_string()],
        "pattern_list" | "tuple_pattern" | "list_pattern" => {
            let mut c = left.walk();
            let v: Vec<String> = left.named_children(&mut c).filter(|n| n.kind() == "identifier").map(|n| text(n, src).to_string()).collect();
            v
        }
        _ => vec![],
    }
}

/// Split a Python file into units that can be fingerprinted and tracked independently:
/// functions/methods (`f`, `Cls.m`), class headers (`class:Cls`) and module-level statements
/// (`n:NAME` for simple assignments, `x:#i` for everything else, including imports).
/// `if __name__ == "__main__":` blocks never run on import and are omitted.
/// Returns `None` when the file does not parse cleanly (callers fall back to file level).
pub fn python_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Python, src)?;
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
        match child.kind() {
            "comment" => {}
            "function_definition" | "class_definition" | "decorated_definition" => python_def(child, child, "", bytes, &mut units),
            _ if is_main_guard(child, bytes) => {}
            _ => {
                let mut tokens = String::new();
                let mut refs = Default::default();
                collect(child, bytes, &|_| false, &mut tokens, &mut refs);
                let names = bound_names(child, bytes);
                let key = if names.is_empty() {
                    positional += 1;
                    format!("x:#{positional}")
                } else {
                    let mut sorted = names.clone();
                    sorted.sort();
                    let base = format!("n:{}", sorted.join(","));
                    let n = used.entry(base.clone()).or_insert(0);
                    *n += 1;
                    if *n == 1 {
                        base
                    } else {
                        format!("{base}#{n}")
                    }
                };
                units.push(RawUnit { key, kind: RawKind::Stmt, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
            }
        }
    }
    Some(units)
}

fn python_def(node: Node, outer: Node, prefix: &str, src: &[u8], units: &mut Vec<RawUnit>) {
    // `outer` includes decorators; `node` is the def itself.
    let def = if node.kind() == "decorated_definition" { node.child_by_field_name("definition").unwrap_or(node) } else { node };
    let outer = if node.kind() == "decorated_definition" { node } else { outer };
    let name = def.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_default();
    let qual = if prefix.is_empty() { name.clone() } else { format!("{prefix}.{name}") };
    // Decorators, default values and annotations run at import time (route registration, caches,
    // `@dataclass`, `def f(x=compute())`), so a change there affects every importer even when the
    // function body never runs.
    let has_defaults = def.child_by_field_name("parameters").map(|p| {
        let mut c = p.walk();
        let r = p.children(&mut c).any(|x| matches!(x.kind(), "default_parameter" | "typed_default_parameter"));
        r
    });
    if def.kind() == "function_definition" && (node.kind() == "decorated_definition" || has_defaults == Some(true)) {
        let mut tokens = String::new();
        let mut refs: std::collections::BTreeSet<String> = Default::default();
        if node.kind() == "decorated_definition" {
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                if ch.kind() == "decorator" {
                    collect(ch, src, &|_| false, &mut tokens, &mut refs);
                }
            }
        }
        for f in ["parameters", "return_type"] {
            if let Some(h) = def.child_by_field_name(f) {
                collect(h, src, &|_| false, &mut tokens, &mut refs);
            }
        }
        units.push(RawUnit { key: format!("sig:{qual}"), kind: RawKind::Stmt, tokens, names: vec![], refs: refs.into_iter().collect(), body: (0, 0) });
    } else if node.kind() == "decorated_definition" {
        let mut tokens = String::new();
        let mut refs: std::collections::BTreeSet<String> = Default::default();
        let mut c = node.walk();
        for ch in node.children(&mut c) {
            if ch.kind() == "decorator" {
                collect(ch, src, &|_| false, &mut tokens, &mut refs);
            }
        }
        units.push(RawUnit { key: format!("sig:{qual}"), kind: RawKind::Stmt, tokens, names: vec![], refs: refs.into_iter().collect(), body: (0, 0) });
    }
    match def.kind() {
        "function_definition" => {
            let mut tokens = String::new();
            let mut refs = Default::default();
            collect(outer, src, &|_| false, &mut tokens, &mut refs);
            let body = def.child_by_field_name("body").map(|b| (b.start_position().row as u32 + 1, b.end_position().row as u32 + 1)).unwrap_or((0, 0));
            units.push(RawUnit { key: qual, kind: RawKind::Func, tokens, names: vec![], refs: refs.into_iter().collect(), body });
        }
        "class_definition" => {
            // Methods and nested classes become their own units; everything else is the header.
            let mut nested: Vec<(Node, Node)> = Vec::new();
            if let Some(body) = def.child_by_field_name("body") {
                let mut c = body.walk();
                for ch in body.named_children(&mut c) {
                    let inner = if ch.kind() == "decorated_definition" { ch.child_by_field_name("definition") } else { Some(ch) };
                    if matches!(inner.map(|n| n.kind()), Some("function_definition") | Some("class_definition")) {
                        nested.push((ch, ch));
                    }
                }
            }
            let skip_ids: Vec<usize> = nested.iter().map(|(n, _)| n.id()).collect();
            let mut tokens = String::new();
            let mut refs = Default::default();
            collect(outer, src, &|n| skip_ids.contains(&n.id()), &mut tokens, &mut refs);
            units.push(RawUnit { key: format!("class:{qual}"), kind: RawKind::Class, tokens, names: vec![name], refs: refs.into_iter().collect(), body: (0, 0) });
            for (n, o) in nested {
                python_def(n, o, &qual, src, units);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod load_tests {
    use super::python_imports;

    #[test]
    fn single_word_literal_loads_name_their_module() {
        // A one-word name is a module too: `helpers.py` or the `helpers` package.
        assert!(python_imports("import importlib\nimportlib.import_module(\"helpers\")\n").contains(&"load:helpers".to_string()));
        assert!(python_imports("mod = __import__('utils')\n").contains(&"load:utils".to_string()));
        assert!(python_imports("from importlib import import_module\nimport_module('helpers')\n").contains(&"load:helpers".to_string()));
        // A dotted literal keeps its load spec too.
        assert!(python_imports("importlib.import_module('pkg.a')\n").contains(&"load:pkg.a".to_string()));
        // A string that is not a load argument does not become a load (`mock.patch` is a plain reference).
        let plain = python_imports("x = mock.patch('helpers')\ny = 'helpers'\n");
        assert!(!plain.iter().any(|s| s.starts_with("load:")), "{plain:?}");
        // A computed name or an f-string is not a literal load.
        assert!(!python_imports("importlib.import_module(name)\n").iter().any(|s| s.starts_with("load:")));
        assert!(!python_imports("importlib.import_module(f'{name}')\n").iter().any(|s| s.starts_with("load:")));
    }
}
