//! tree-sitter backed parsing helpers: semantic fingerprints and import extraction.

use tree_sitter::{Language, Node, Parser, Tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Python,
    JavaScript,
    TypeScript,
    Tsx,
}

impl Lang {
    pub fn from_path(path: &str) -> Option<Lang> {
        let ext = path.rsplit('.').next()?;
        match ext {
            "py" | "pyi" => Some(Lang::Python),
            "js" | "jsx" | "mjs" | "cjs" => Some(Lang::JavaScript),
            "ts" | "mts" | "cts" => Some(Lang::TypeScript),
            "tsx" => Some(Lang::Tsx),
            _ => None,
        }
    }

    fn language(self) -> Language {
        match self {
            Lang::Python => tree_sitter_python::LANGUAGE.into(),
            Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        }
    }
}

fn parse(lang: Lang, src: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.language()).ok()?;
    parser.parse(src, None)
}

fn leaves(node: Node, src: &[u8], out: &mut String) {
    if node.kind() == "comment" {
        return;
    }
    if node.child_count() == 0 {
        out.push_str(node.utf8_text(src).unwrap_or(""));
        out.push('\u{1}');
    } else {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            leaves(child, src, out);
        }
    }
}

/// Token stream with comments and whitespace removed, so formatting-only edits
/// do not change the fingerprint. `None` when the file does not parse cleanly
/// (the caller must fall back to a raw hash, never to "unchanged").
pub fn token_stream(lang: Lang, src: &str) -> Option<String> {
    let tree = parse(lang, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let mut out = String::new();
    leaves(tree.root_node(), src.as_bytes(), &mut out);
    Some(out)
}

fn text<'a>(node: Node, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

fn string_value(node: Node, src: &[u8]) -> Option<String> {
    let t = text(node, src);
    let first = t.chars().next()?;
    if matches!(first, '\'' | '"' | '`') && t.len() >= 2 {
        Some(t[1..t.len() - 1].to_string())
    } else {
        None
    }
}

/// Import specs for Python: `abs:a.b.c` or `rel:<dots>:<module>`.
pub fn python_imports(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(tree) = parse(Lang::Python, src) else { return out };
    let bytes = src.as_bytes();
    walk(tree.root_node(), &mut |node| match node.kind() {
        "import_statement" => {
            let mut c = node.walk();
            for child in node.children_by_field_name("name", &mut c) {
                let name = if child.kind() == "aliased_import" {
                    child.child_by_field_name("name")
                } else {
                    Some(child)
                };
                if let Some(n) = name {
                    out.push(format!("abs:{}", text(n, bytes)));
                }
            }
        }
        "import_from_statement" => {
            let module = node
                .child_by_field_name("module_name")
                .map(|m| text(m, bytes).to_string())
                .unwrap_or_default();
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
                let name = if child.kind() == "aliased_import" {
                    child.child_by_field_name("name")
                } else {
                    Some(child)
                };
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
];

/// Module specifiers imported by a JS/TS file (static imports, re-exports,
/// `require`, dynamic `import()`, and `jest.mock`/`vi.mock` targets).
pub fn js_imports(lang: Lang, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(tree) = parse(lang, src) else { return out };
    let bytes = src.as_bytes();
    walk(tree.root_node(), &mut |node| match node.kind() {
        "import_statement" | "export_statement" => {
            if let Some(s) = node.child_by_field_name("source") {
                if let Some(v) = string_value(s, bytes) {
                    out.push(v);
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

fn walk(node: Node, f: &mut dyn FnMut(Node)) {
    f(node);
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk(child, f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_import_forms() {
        let src = "import os.path\nimport a.b as c\nfrom x.y import z, w as q\nfrom . import sib\nfrom ..up import thing\n";
        let got = python_imports(src);
        for want in ["abs:os.path", "abs:a.b", "abs:x.y", "abs:x.y.z", "abs:x.y.w", "rel:1:", "rel:1:sib", "rel:2:up", "rel:2:up.thing"] {
            assert!(got.contains(&want.to_string()), "missing {want} in {got:?}");
        }
    }

    #[test]
    fn js_import_forms() {
        let src = "import a from './a';\nexport * from \"./b\";\nconst c = require('./c');\nconst d = await import('./d');\nvi.mock('./e');\njest.mock('../f');\n";
        let got = js_imports(Lang::TypeScript, src);
        for want in ["./a", "./b", "./c", "./d", "./e", "../f"] {
            assert!(got.contains(&want.to_string()), "missing {want} in {got:?}");
        }
    }

    #[test]
    fn fingerprint_ignores_comments_and_format() {
        let a = token_stream(Lang::Python, "def f(x):\n    return x+1  # hi\n").unwrap();
        let b = token_stream(Lang::Python, "def f(x):\n    # note\n    return x + 1\n").unwrap();
        let c = token_stream(Lang::Python, "def f(x):\n    return x+2\n").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
