//! Which of the names a Swift declaration spells can be a member or a declaration of another file.
//!
//! `name` in `func f(name: String) { print(name) }` is the parameter, whatever has a member called `name`, and an
//! argument label never runs anything. Only what is certainly local is left out: a name is kept wherever a scope is in
//! doubt (`else` branches, tuple and enum-case patterns).

use super::*;
use crate::swift::{swift_bare_name, swift_introduces, swift_name};
use crate::swift_at::{children, At};
use std::collections::BTreeSet;

/// What a declaration does with the names it spells.
#[derive(Default)]
pub(crate) struct Uses {
    /// The names it uses that nothing around the use binds.
    pub free: BTreeSet<String>,
    /// The ones of them that may make a value: `T(...)`, `T.self`, a superclass, but not `T.member` or `x: T`.
    pub makes: BTreeSet<String>,
    /// `X` for each `X.init`: whoever spells `X` uses its initializers already.
    pub inits: BTreeSet<String>,
}

/// The uses in `node`. `skip` leaves nodes to other units.
pub(crate) fn uses(node: Node, src: &[u8], skip: &dyn Fn(Node) -> bool) -> Uses {
    let mut w = Scopes { src, skip, scopes: Vec::new(), out: Uses::default() };
    w.visit(&At::start(node));
    w.out
}

struct Scopes<'a> {
    src: &'a [u8],
    skip: &'a dyn Fn(Node) -> bool,
    scopes: Vec<Vec<String>>,
    out: Uses,
}

/// Does a type spelled here only state what something is? Stating a type runs none of its initializers.
fn states_a_type(n: &At) -> bool {
    let mut p = n.parent();
    while let Some(k) = p {
        match k.kind() {
            "user_type" | "optional_type" | "array_type" | "dictionary_type" | "tuple_type" | "tuple_type_item" | "type_arguments" | "function_type" | "opaque_type" | "existential_type"
            | "type_modifiers" => p = k.parent(),
            "type_annotation"
            | "parameter"
            | "lambda_parameter"
            | "lambda_function_type"
            | "function_declaration"
            | "protocol_function_declaration"
            | "subscript_declaration"
            | "enum_type_parameters"
            | "check_expression"
            | "as_expression"
            | "class_declaration" => return true,
            _ => return false,
        }
    }
    false
}

/// Is this the `X` of `X.member`? `X.init`, `X.self` and `X.Type` may still make an `X`.
fn only_names_a_member(n: &At, src: &[u8]) -> bool {
    let end = match n.parent() {
        Some(p) if p.kind() == "navigation_suffix" => p.parent(),
        _ => Some(*n),
    };
    let next = end.and_then(|e| e.next_named_sibling()).filter(|s| s.kind() == "navigation_suffix");
    next.and_then(|s| s.named_child(0)).is_some_and(|m| !matches!(text(m, src), "init" | "self" | "Type"))
}

impl Scopes<'_> {
    fn text(&self, n: Node) -> String {
        if matches!(n.kind(), "simple_identifier" | "type_identifier") {
            swift_bare_name(n, self.src)
        } else {
            text(n, self.src).to_string()
        }
    }

    fn bind(&mut self, names: Vec<String>) {
        if let Some(s) = self.scopes.last_mut() {
            s.extend(names);
        }
    }

    /// Visit in a scope of its own, where `names` are bound from the start.
    fn scoped(&mut self, names: Vec<String>, f: impl FnOnce(&mut Self)) {
        self.scopes.push(names);
        f(self);
        self.scopes.pop();
    }

    /// The names a parameter list binds: the last identifier of each parameter (`by amount: Int` binds `amount`).
    fn parameters(&self, n: Node, kind: &str) -> Vec<String> {
        children(n).into_iter().filter(|p| p.kind() == kind).filter_map(|p| children(p).into_iter().rfind(|k| k.kind() == "simple_identifier")).map(|k| self.text(k)).collect()
    }

    /// The names a plain pattern binds (`x`, `(a, b)`), or `None` when it may also spell an enum case or a value.
    fn plain_pattern(&self, n: Node) -> Option<Vec<String>> {
        let mut out = Vec::new();
        let mut stack = vec![n];
        while let Some(k) = stack.pop() {
            match k.kind() {
                "simple_identifier" => out.push(self.text(k)),
                "pattern" | "value_binding_pattern" | "(" | ")" | "," | "let" | "var" | "wildcard_pattern" => stack.extend(children(k)),
                _ => return None,
            }
        }
        Some(out)
    }

    /// `let x` directly before: `if let x = y`, `case .a(let x)`. The shorthand `if let x {` uses `x` and is not one.
    fn is_binding(n: &At) -> bool {
        n.kind() == "simple_identifier"
            && n.prev_sibling().is_some_and(|p| p.kind() == "value_binding_pattern")
            && (n.next_sibling().is_some_and(|s| matches!(s.kind(), "=" | "type_annotation" | ":")) || n.parent().is_some_and(|p| p.kind() == "pattern" && p.node.child_count() == 2))
    }

    fn bindings(&self, n: Node) -> Vec<String> {
        let (mut out, mut stack) = (Vec::new(), vec![n]);
        while let Some(k) = stack.pop() {
            let (around, kids) = (At::start(k), children(k));
            for (i, kid) in kids.iter().enumerate() {
                if Self::is_binding(&around.child(&kids, i)) {
                    out.push(self.text(*kid));
                }
                if matches!(kid.kind(), "pattern" | "switch_pattern") {
                    stack.push(*kid);
                }
            }
        }
        out
    }

    /// The type `.init` constructs where the declaration states it: `var x: T = .init()`, `func f(x: T = .init())`.
    fn stated_type(&self, init: &At) -> Option<String> {
        let mut n = init.parent().filter(|p| p.kind() == "prefix_expression")?;
        if let Some(p) = n.parent().filter(|p| p.kind() == "call_expression") {
            n = p;
        }
        let around = n.parent()?;
        let of = match around.kind() {
            "property_declaration" => children(around.node).into_iter().filter(|k| k.kind() == "type_annotation").collect::<Vec<_>>(),
            "function_declaration" | "init_declaration" => n.prev_sibling().filter(|e| e.kind() == "=").and_then(|e| e.prev_sibling()).filter(|p| p.kind() == "parameter").into_iter().collect(),
            _ => return None,
        };
        let [of] = of.as_slice() else { return None };
        let stated = children(*of).into_iter().find(|k| k.kind() == "user_type")?;
        children(stated).into_iter().rfind(|k| k.kind() == "type_identifier").map(|k| self.text(k))
    }

    fn leaf(&mut self, n: &At) {
        if n.kind() == "type_identifier" {
            let name = self.text(n.node);
            if !states_a_type(n) {
                self.out.makes.insert(name.clone());
            }
            self.out.free.insert(name);
        }
        if n.kind() == "type_identifier" || Self::is_binding(n) {
            return;
        }
        let Some(name) = swift_name(n.node, n.prev_sibling(), self.src) else { return };
        let parent = n.parent();
        let after_dot = n.prev_sibling().is_some_and(|p| p.kind() == ".") || parent.is_some_and(|p| matches!(p.kind(), "navigation_suffix" | "prefix_expression" | "key_path_expression"));
        if name == "init" {
            let target = parent.filter(|p| p.kind() == "navigation_suffix").and_then(|p| p.prev_named_sibling());
            let spelled = target.filter(|t| matches!(t.kind(), "simple_identifier" | "self_expression" | "super_expression")).map(|t| self.text(t));
            let spelled = spelled.or_else(|| self.stated_type(n));
            if let Some(t) = spelled.filter(|t| t == "self" || t == "super" || t.starts_with(char::is_uppercase)) {
                self.out.inits.insert(t);
                return;
            }
        }
        if after_dot || !self.scopes.iter().flatten().any(|s| *s == name) {
            if !only_names_a_member(n, self.src) {
                self.out.makes.insert(name.clone());
            }
            self.out.free.insert(name);
        }
    }

    fn visit_all(&mut self, n: &At) {
        let kids = children(n.node);
        for i in 0..kids.len() {
            self.visit(&n.child(&kids, i));
        }
    }

    fn visit(&mut self, n: &At) {
        if is_ignorable_comment(n.node, self.src) || (self.skip)(n.node) || swift_introduces(n) || n.kind() == "value_argument_label" {
            return;
        }
        match n.kind() {
            _ if n.node.child_count() == 0 || swift_name(n.node, n.prev_sibling(), self.src).is_some() => self.leaf(n),
            "function_declaration" | "init_declaration" | "subscript_declaration" => {
                let names = self.parameters(n.node, "parameter");
                self.scoped(names, |w| w.visit_all(n));
            }
            "lambda_literal" => {
                let list = children(n.node).into_iter().find(|k| k.kind() == "lambda_function_type").and_then(|t| children(t).into_iter().find(|k| k.kind() == "lambda_function_type_parameters"));
                let names = list.map(|l| self.parameters(l, "lambda_parameter")).unwrap_or_default();
                self.scoped(names, |w| w.visit_all(n));
            }
            // A type declared in a function cannot use the function's locals, only what is outside it.
            "class_declaration" | "protocol_declaration" => {
                let outer = std::mem::take(&mut self.scopes);
                self.visit_all(n);
                self.scopes = outer;
            }
            "statements" => self.scoped(Vec::new(), |w| {
                let kids = children(n.node);
                for (i, k) in kids.iter().enumerate() {
                    w.visit(&n.child(&kids, i));
                    match k.kind() {
                        "property_declaration" => {
                            let names = children(*k).into_iter().filter(|p| p.kind() == "pattern").filter_map(|p| w.plain_pattern(p)).flatten().collect();
                            w.bind(names);
                        }
                        "guard_statement" => {
                            let names = w.bindings(*k);
                            w.bind(names);
                        }
                        _ => {}
                    }
                }
            }),
            "if_statement" | "while_statement" | "switch_entry" | "catch_block" => {
                // What the condition binds holds for the first block only, not for `else`.
                let names = self.bindings(n.node);
                let mut first = true;
                let kids = children(n.node);
                for i in 0..kids.len() {
                    let k = n.child(&kids, i);
                    if k.kind() == "statements" && std::mem::take(&mut first) {
                        self.scoped(names.clone(), |w| w.visit(&k));
                    } else {
                        self.visit(&k);
                    }
                }
            }
            "for_statement" => {
                let kids = children(n.node);
                let names = kids.iter().find(|k| k.kind() == "pattern").and_then(|p| self.plain_pattern(*p));
                for i in 0..kids.len() {
                    let k = n.child(&kids, i);
                    match (&names, k.kind()) {
                        (Some(_), "pattern") => {}
                        (Some(names), "statements" | "where_clause") => self.scoped(names.clone(), |w| w.visit(&k)),
                        _ => self.visit(&k),
                    }
                }
            }
            _ => self.visit_all(n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of `body` that are free, among `names`.
    fn free(body: &str, names: &[&str]) -> Vec<String> {
        let src = format!("func f(first: Int, label second: Int) {{\n{body}\n}}\n");
        let tree = parse(Lang::Swift, &src).unwrap();
        assert!(!tree.root_node().has_error(), "{src}");
        let got = uses(tree.root_node(), src.as_bytes(), &|_| false).free;
        names.iter().filter(|n| got.contains(**n)).map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_name_bound_around_its_use_is_not_a_use() {
        for body in [
            "print(best)\nlet best = 1",
            "let best = 1\nprint(best)",
            "var best = 1\nbest += 1",
            "guard let best = maybe else { return }\nprint(best)",
            "if let best = maybe { print(best) }",
            "for best in list { print(best) }",
            "list.map { best in best + 1 }",
            "g(best: 1)",
        ] {
            let want: &[&str] = if body.starts_with("print") { &["best"] } else { &[] };
            assert_eq!(free(body, &["best"]), want, "{body}");
        }
        assert_eq!(free("print(first, second, label)", &["first", "second", "label"]), ["label"]);
    }

    #[test]
    fn a_name_out_of_scope_or_behind_a_dot_is_a_use() {
        for body in [
            "if let best = maybe { print(best) }\nprint(best)",
            "for best in list { print(best) }\nprint(best)",
            "list.map { best in best + 1 }\nprint(best)",
            "let best = value.best()",
            "let best = best",
            "print(value.best)",
            "g(best: best)",
            "do { let best = 1; print(best) }\nprint(best)",
        ] {
            assert_eq!(free(body, &["best"]), ["best"], "{body}");
        }
    }

    #[test]
    fn a_name_that_is_a_keyword_elsewhere_or_is_escaped_is_a_name() {
        for name in ["copy", "consume", "async", "actor", "each", "lazy", "package", "isolated", "sending", "get", "open", "best"] {
            assert_eq!(free(&format!("value.{name}(from: 1)"), &[name]), [name]);
            assert_eq!(free(&format!("g(.{name})"), &[name]), [name]);
        }
        assert_eq!(free("value.`default`()", &["default"]), ["default"]);
        assert_eq!(free("let `default` = 1\nprint(`default`)", &["default"]), Vec::<String>::new());
        assert_eq!(free("g($flag)", &["flag"]), ["flag"]);
    }

    #[test]
    fn a_type_that_is_only_named_makes_no_value() {
        let src = "func f(a: Held) -> Out {\n    Shared.current.go()\n    let m = Made()\n    let n = Generic<Inner>()\n    decode(Decoded.self)\n    return .init(m)\n}\n";
        let tree = parse(Lang::Swift, src).unwrap();
        let got = uses(tree.root_node(), src.as_bytes(), &|_| false);
        for made in ["Made", "Generic", "Decoded"] {
            assert!(got.makes.contains(made), "{made}: {:?}", got.makes);
        }
        for named in ["Held", "Shared"] {
            assert!(!got.makes.contains(named) && got.free.contains(named), "{named}: {:?}", got.makes);
        }
    }
}
