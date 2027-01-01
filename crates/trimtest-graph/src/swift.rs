use super::*;
use crate::swift_at::{children, At};

const SWIFT_REFS: &[&str] = &["simple_identifier", "type_identifier"];
const SWIFT_TYPES: &[&str] = &["class_declaration", "protocol_declaration"];

#[derive(Clone, Copy)]
enum SwiftDirective {
    If,
    ElseIf,
    Else,
    EndIf,
}

fn swift_directive(node: Node, src: &[u8]) -> Option<SwiftDirective> {
    if node.kind() != "directive" {
        return None;
    }
    match text(node.child(0)?, src) {
        "#if" => Some(SwiftDirective::If),
        "#elseif" => Some(SwiftDirective::ElseIf),
        "#else" => Some(SwiftDirective::Else),
        "#endif" => Some(SwiftDirective::EndIf),
        _ => None,
    }
}

/// Split sibling nodes into conditional branches. Each declaration is visited with its branch key prefix
/// (`if#1.b0.`), and one whole-file skeleton unit is returned per `#if` run for the directive lines and conditions.
/// Nested, unpaired or unknown directives return `None`, which keeps the file at file level.
fn swift_fold_branches<'a>(nodes: &[Node<'a>], src: &[u8], next_if: &std::cell::Cell<usize>, mut visit: impl FnMut(Node<'a>, &str) -> bool) -> Option<Vec<RawUnit>> {
    struct Open {
        number: usize,
        branch: usize,
        else_seen: bool,
        skeleton: String,
    }
    let directive_tokens = |node: Node, out: &mut String| {
        let mut refs = std::collections::BTreeSet::new();
        collect_k(node, src, &|_| false, out, &mut refs, SWIFT_REFS);
    };
    let mut open: Option<Open> = None;
    let mut skeletons = Vec::new();
    for &node in nodes {
        if node.kind() == "directive" {
            let kind = swift_directive(node, src)?;
            match kind {
                SwiftDirective::If => {
                    if open.is_some() {
                        return None;
                    }
                    let number = next_if.get() + 1;
                    next_if.set(number);
                    let mut skeleton = String::new();
                    directive_tokens(node, &mut skeleton);
                    open = Some(Open { number, branch: 0, else_seen: false, skeleton });
                }
                SwiftDirective::ElseIf => {
                    let state = open.as_mut()?;
                    if state.else_seen {
                        return None;
                    }
                    state.branch += 1;
                    directive_tokens(node, &mut state.skeleton);
                }
                SwiftDirective::Else => {
                    let state = open.as_mut()?;
                    if state.else_seen {
                        return None;
                    }
                    state.else_seen = true;
                    state.branch += 1;
                    directive_tokens(node, &mut state.skeleton);
                }
                SwiftDirective::EndIf => {
                    let mut state = open.take()?;
                    directive_tokens(node, &mut state.skeleton);
                    skeletons.push(RawUnit { key: format!("if#{}.skeleton", state.number), kind: RawKind::Stmt, tokens: state.skeleton, names: vec![], refs: vec![], body: (0, 0) });
                }
            }
        } else {
            let prefix = open.as_ref().map(|s| format!("if#{}.b{}.", s.number, s.branch)).unwrap_or_default();
            if !visit(node, &prefix) {
                return None;
            }
        }
    }
    if open.is_some() {
        return None;
    }
    Some(skeletons)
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

/// Does this node only introduce a name (a binding, a parameter, a function being declared, a case) rather than use one?
pub(crate) fn swift_introduces(at: &At) -> bool {
    if !matches!(at.kind(), "pattern" | "simple_identifier" | "type_identifier") {
        return false;
    }
    let Some(p) = at.parent() else { return false };
    match at.kind() {
        "pattern" => matches!(p.kind(), "property_declaration" | "protocol_property_declaration"),
        "simple_identifier" => match p.kind() {
            "parameter" | "lambda_parameter" | "enum_entry" => true,
            "function_declaration" | "protocol_function_declaration" => at.prev_sibling().is_some_and(|s| s.kind() == "func"),
            _ => false,
        },
        _ => matches!(p.kind(), "class_declaration" | "protocol_declaration" | "typealias_declaration" | "associatedtype_declaration"),
    }
}

/// The name `n` spells, as other code spells it: `` `default` `` and the projected value `$flag` are the same names.
/// A name that is a keyword elsewhere (`copy`, `actor`) has the keyword as its child, or is the bare keyword after a dot
/// (`before` is the node in front of `n`). `await(x)` and `await { }` can also call a function of that name, and the
/// grammar cannot tell, so there the keyword is a name too.
pub(crate) fn swift_name(n: Node, before: Option<Node>, src: &[u8]) -> Option<String> {
    let word = |t: &str| t.starts_with(|c: char| c.is_alphabetic() || c == '_') && t.chars().all(|c| c.is_alphanumeric() || c == '_');
    let is = SWIFT_REFS.contains(&n.kind()) || (before.is_some_and(|p| p.kind() == ".") && n.child_count() == 0 && word(text(n, src)));
    let may_call = |at: usize| src[at..].trim_ascii_start().first().is_some_and(|c| matches!(c, b'(' | b'{' | b'/'));
    (is || n.kind() == "await" && may_call(n.end_byte())).then(|| swift_bare_name(n, src))
}

/// The text of an identifier without its backticks or `$`.
pub(crate) fn swift_bare_name(n: Node, src: &[u8]) -> String {
    text(n, src).trim_matches('`').trim_start_matches('$').to_string()
}

/// The names a unit uses: every identifier except the ones it only introduces, minus what `skip` leaves to other units.
fn swift_uses(node: Node, src: &[u8], skip: &dyn Fn(Node) -> bool, out: &mut std::collections::BTreeSet<String>) {
    swift_uses_at(&At::start(node), src, skip, out)
}

fn swift_uses_at(at: &At, src: &[u8], skip: &dyn Fn(Node) -> bool, out: &mut std::collections::BTreeSet<String>) {
    if is_ignorable_comment(at.node, src) || skip(at.node) || swift_introduces(at) {
        return;
    }
    if let Some(name) = swift_name(at.node, at.prev_sibling(), src) {
        out.insert(name);
        return;
    }
    let kids = children(at.node);
    for i in 0..kids.len() {
        swift_uses_at(&at.child(&kids, i), src, skip, out);
    }
}

/// A name in a unit's `names` that starts with this character is not a declared name but a fact about the unit
/// `\u{1}in:Type`: a function-like unit is a member of `Type` (the extended type for an extension).
pub const SWIFT_META_IN: &str = "\u{1}in:";
/// `\u{1}type:Type`: a type header unit declares or extends `Type`.
pub const SWIFT_META_TYPE: &str = "\u{1}type:";
/// The unit, or the type it is a member of, carries something that can make the compiler or a framework call it
/// without its name appearing: an attribute, a conformance, or it is an extension.
pub const SWIFT_META_RISKY: &str = "\u{1}risky";
/// Marks a declaration marked `private` or `fileprivate`: only its own file can name it.
pub const SWIFT_META_PRIVATE: &str = "\u{1}private";
/// The unit has an attribute this does not know to be harmless (`@objc`, `@main`, a property wrapper, ...).
pub const SWIFT_META_ATTR: &str = "\u{1}attr";
/// A protocol header: its requirements are not units, so a change to it can change any conforming type.
pub const SWIFT_META_PROTOCOL: &str = "\u{1}protocol";

/// Facts about how a value of a type travels, kept in a unit's `refs` (never a use of a name)
/// `\u{1}sig:X`: the signature of a function-like unit, or the part of a type header that belongs to no single member
/// (inheritance, generics, constraints, type aliases), mentions `X`.
pub const SWIFT_META_SIG: &str = "\u{1}sig:";
/// `\u{1}mem:name:X`: the stored property, enum case or protocol requirement `name` of a type header mentions `X`.
pub const SWIFT_META_MEM: &str = "\u{1}mem:";
/// `\u{1}has:name`: a type header has a stored property or enum case `name`, or a protocol requires `name`.
pub const SWIFT_META_HAS: &str = "\u{1}has:";
/// `\u{1}inh:X`: a type header inherits from or conforms to `X`.
pub const SWIFT_META_INH: &str = "\u{1}inh:";
/// The type header is an extension.
pub const SWIFT_META_EXT: &str = "\u{1}ext";
/// `\u{1}weak:X`: the unit spells `X` only as an argument label or a local of its own (see `swift_scope`).
pub const SWIFT_META_WEAK: &str = "\u{1}weak:";
/// `\u{1}stated:X`: the unit spells `X` only to state a type (`x: X`) or to name a member (`X.member`).
pub const SWIFT_META_STATED: &str = "\u{1}stated:";
/// `\u{1}initof:X`: the unit spells `X.init`.
pub const SWIFT_META_INIT_OF: &str = "\u{1}initof:";
/// A protocol header with associated types.
pub const SWIFT_META_ASSOC: &str = "\u{1}assoc";
/// The type carries an attribute that may add members or conformances this cannot see (a macro other than the ones known
/// to only observe or mark it).
pub const SWIFT_META_MACRO: &str = "\u{1}macro";
/// The header declares a struct, an enum, an actor or a final class: nothing can derive from it.
pub const SWIFT_META_SEALED: &str = "\u{1}sealed";

/// Attributes that change nothing about who can reach a declaration at run time.
const HARMLESS_ATTRIBUTES: &[&str] = &[
    "available",
    "MainActor",
    "discardableResult",
    "inlinable",
    "usableFromInline",
    "Sendable",
    "preconcurrency",
    "frozen",
    "inline",
    "_disfavoredOverload",
    "_spi",
    "unchecked",
    "nonisolated",
    "retroactive",
];

/// Attributes of a declaration that are not known to be harmless.
fn swift_odd_attributes(node: Node, src: &[u8]) -> bool {
    swift_attributes_beyond(node, src, &[])
}

/// Attributes of a declaration that are neither harmless nor in `known`.
fn swift_attributes_beyond(node: Node, src: &[u8], known: &[&str]) -> bool {
    let mut c = node.walk();
    let found = node.children(&mut c).filter(|k| k.kind() == "modifiers").any(|m| {
        let t = text(m, src);
        t.match_indices('@').any(|(at, _)| {
            let name: String = t[at + 1..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            !HARMLESS_ATTRIBUTES.contains(&name.as_str()) && !known.contains(&name.as_str())
        })
    });
    found
}

/// Collect the names a unit uses, marking the ones that cannot be a member or a declaration of another file.
fn swift_unit_refs(node: Node, src: &[u8], skip: &dyn Fn(Node) -> bool, out: &mut std::collections::BTreeSet<String>) {
    let mut uses = std::collections::BTreeSet::new();
    swift_uses(node, src, skip, &mut uses);
    let found = crate::swift_scope::uses(node, src, skip);
    out.extend(uses.difference(&found.free).map(|x| format!("{SWIFT_META_WEAK}{x}")));
    out.extend(found.free.difference(&found.makes).map(|x| format!("{SWIFT_META_STATED}{x}")));
    out.extend(found.inits.into_iter().map(|x| format!("{SWIFT_META_INIT_OF}{x}")));
    out.extend(uses);
}

/// What a member unit needs to know about the type around it.
struct SwiftOwner {
    /// The simple name of the type (of the extended type, for an extension).
    name: String,
    risky: bool,
}

fn swift_func(node: Node, key: String, src: &[u8], owner: Option<&SwiftOwner>) -> RawUnit {
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    collect_k(node, src, &|_| false, &mut tokens, &mut Default::default(), SWIFT_REFS);
    swift_unit_refs(node, src, &|_| false, &mut refs);
    let mut names: Vec<String> = swift_member_name(node, src).map(|n| n.strip_prefix("var:").unwrap_or(&n).to_string()).into_iter().collect();
    if let Some(o) = owner {
        names.push(format!("{SWIFT_META_IN}{}", o.name));
        if o.risky {
            names.push(SWIFT_META_RISKY.to_string());
        }
    }
    if swift_odd_attributes(node, src) {
        names.push(SWIFT_META_ATTR.to_string());
    }
    if swift_file_private(node, src) {
        names.push(SWIFT_META_PRIVATE.to_string());
    }
    let mut signature = Default::default();
    swift_uses(node, src, &|n| matches!(n.kind(), "function_body" | "computed_property"), &mut signature);
    refs.extend(signature.into_iter().map(|x| format!("{SWIFT_META_SIG}{x}")));
    RawUnit { key, kind: RawKind::Func, tokens, names, refs: refs.into_iter().collect(), body: (node.start_position().row as u32 + 1, node.end_position().row as u32 + 1) }
}

/// Split a Swift file into units: functions, initializers, `deinit`, subscripts and computed properties are
/// `Func`s whose range is the whole declaration (attributes and modifiers included); every `class`, `struct`,
/// `enum`, `actor`, `extension` and `protocol` is a `Class` header (`class:Name`, `class:ext Name`) holding the
/// rest (stored properties and their observers, enum cases, protocol requirements, inheritance, and the set of
/// member keys); imports, top-level properties and type aliases are statements that always count. Top-level and
/// type-body `#if` branches get their own units with branch-qualified keys, while one skeleton statement unit
/// holds the directives and conditions. `None` when the file does not parse cleanly or has a directive the splitter
/// cannot pair, which callers treat as file level.
pub fn swift_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Swift, src)?;
    let broken = swift_broken_declarations(tree.root_node(), src)?;
    let bytes = src.as_bytes();
    let mut units: Vec<RawUnit> = Vec::new();
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    let mut positional = 0usize;
    let next_if = std::cell::Cell::new(0usize);
    let mut c = tree.root_node().walk();
    let top: Vec<Node> = tree.root_node().named_children(&mut c).filter(|n| !is_ignorable_comment(*n, bytes)).collect();
    let skeletons = swift_fold_branches(&top, bytes, &next_if, |node, prefix| {
        if node.kind() == "function_declaration" {
            if let Some(name) = swift_member_name(node, bytes) {
                units.push(swift_func(node, unique_key(&mut used, format!("{prefix}{name}")), bytes, None));
                return true;
            }
        }
        if SWIFT_TYPES.contains(&node.kind()) {
            return swift_type(node, prefix, bytes, &mut units, &mut used, &next_if).is_some();
        }
        let mut tokens = String::new();
        let mut refs: std::collections::BTreeSet<String> = Default::default();
        collect_k(node, bytes, &|_| false, &mut tokens, &mut Default::default(), SWIFT_REFS);
        swift_unit_refs(node, bytes, &|_| false, &mut refs);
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
            format!("{prefix}x:#{positional}")
        } else {
            unique_key(&mut used, format!("{prefix}n:{}", names.join(",")))
        };
        units.push(RawUnit { key, kind: RawKind::Stmt, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
        true
    })?;
    units.extend(skeletons);
    for (row, end, code) in broken {
        // What the grammar could not read still counts as text: every word of it may be a use.
        let unit = units.iter_mut().find(|u| u.kind == RawKind::Func && u.body == (row, end))?;
        unit.tokens.push('\u{3}');
        unit.tokens.push_str(&code);
        let words = code.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty() && !w.starts_with(|c: char| c.is_ascii_digit()));
        let mut refs: std::collections::BTreeSet<String> = std::mem::take(&mut unit.refs).into_iter().filter(|r| ![SWIFT_META_WEAK, SWIFT_META_STATED].iter().any(|p| r.starts_with(p))).collect();
        refs.extend(words.map(String::from));
        unit.refs = refs.into_iter().collect();
    }
    // `static let `default`` is used as `.default`.
    for u in &mut units {
        u.key.retain(|c| c != '`');
        u.names.iter_mut().chain(&mut u.refs).for_each(|n| n.retain(|c| c != '`'));
    }
    Some(units)
}

/// A one-line property the parser completed with a token of its own (`let lock = Mutex(())`): everything in it was read,
/// and its brackets confirm that it ends with its line.
fn swift_only_lacks_a_token(n: Node, src: &str, mask: &[u8]) -> bool {
    if n.kind() != "property_declaration" {
        return false;
    }
    let range = n.byte_range();
    let count = |any: &[u8]| mask[range.clone()].iter().filter(|b| any.contains(b)).count();
    let rest = &mask[range.end..];
    let ends_its_line = rest.iter().take_while(|b| **b != b'\n').all(|b| b.is_ascii_whitespace());
    let mut stack = vec![n];
    while let Some(k) = stack.pop() {
        if k.is_error() {
            return false;
        }
        let mut c = k.walk();
        stack.extend(k.children(&mut c).filter(|x| x.has_error()));
    }
    ends_its_line && !src[range.clone()].contains('\n') && count(b"(") == count(b")") && count(b"[") == count(b"]") && count(b"{") == count(b"}")
}

/// The functions whose bodies hold everything the grammar could not read: `(first line, last line, code)`. `None` when
/// an error is anywhere else, or when the braces do not confirm where such a function ends: an error may then have
/// swallowed the declarations after it.
fn swift_broken_declarations(root: Node, src: &str) -> Option<Vec<(u32, u32, String)>> {
    if !root.has_error() {
        return Some(Vec::new());
    }
    let mask = swift_code_mask(src)?;
    let (mut found, mut stack) = (Vec::new(), vec![root]);
    while let Some(n) = stack.pop() {
        if n.is_error() || n.is_missing() {
            return None;
        }
        if !n.has_error() || swift_only_lacks_a_token(n, src, &mask) {
            continue;
        }
        let body = matches!(n.kind(), "function_declaration" | "init_declaration").then(|| n.child_by_field_name("body")).flatten().filter(|b| b.has_error());
        let Some(body) = body else {
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
            continue;
        };
        let mut c = n.walk();
        if n.children(&mut c).any(|k| k.id() != body.id() && k.has_error()) {
            return None;
        }
        // The first brace of the body closes at its last byte, and nowhere before.
        let range = body.byte_range();
        let mut depth = 0i32;
        let closes = mask[range.clone()].iter().position(|b| {
            depth += (*b == b'{') as i32 - (*b == b'}') as i32;
            depth == 0
        });
        if mask[range.start] != b'{' || closes != Some(range.len() - 1) {
            return None;
        }
        found.push((n.start_position().row as u32 + 1, n.end_position().row as u32 + 1, src[n.byte_range()].to_string()));
    }
    Some(found)
}

/// What a type header says about how values travel (`SWIFT_META_SIG` and the constants after it).
fn swift_header_flow(node: Node, body: Option<Node>, is_ext: bool, src: &[u8], funcs: &[usize], out: &mut std::collections::BTreeSet<String>) {
    let mut c = node.walk();
    for k in node.children(&mut c).filter(|k| k.kind() == "inheritance_specifier") {
        // `Outer.Inner<T>` inherits from `Inner`; the arguments are not what it inherits from.
        let mut from = k.child(0);
        while let Some(n) = from.filter(|n| n.kind() != "user_type") {
            from = n.child(0);
        }
        let mut kc = k.walk();
        let last = from.and_then(|n| n.children(&mut kc).filter(|n| n.kind() == "type_identifier").last());
        out.insert(format!("{SWIFT_META_INH}{}", last.map(|n| text(n, src)).unwrap_or("?")));
    }
    if is_ext {
        out.insert(SWIFT_META_EXT.to_string());
    }
    if swift_attributes_beyond(node, src, &["Observable", "Suite", "main"]) {
        out.insert(SWIFT_META_MACRO.to_string());
    }
    let mut c = node.walk();
    let sealed = node.children(&mut c).any(|k| matches!(k.kind(), "struct" | "enum" | "actor") || k.kind() == "modifiers" && text(k, src).split_whitespace().any(|w| w == "final"));
    if sealed {
        out.insert(SWIFT_META_SEALED.to_string());
    }
    let mut signature = std::collections::BTreeSet::new();
    swift_uses(node, src, &|n| body.is_some_and(|b| b.id() == n.id()), &mut signature);
    if let Some(body) = body {
        let mut bc = body.walk();
        for m in body.named_children(&mut bc).filter(|m| m.kind() != "directive" && !funcs.contains(&m.id()) && !SWIFT_TYPES.contains(&m.kind())) {
            let mut uses = std::collections::BTreeSet::new();
            // A property that states its type exposes that type; any other, whatever its initializer names.
            let parts = children(m);
            let stated = m.kind() == "property_declaration" && parts.iter().any(|k| k.kind() == "type_annotation");
            let hidden: Vec<usize> = parts.iter().filter(|k| stated && !matches!(k.kind(), "type_annotation" | "modifiers")).map(|k| k.id()).collect();
            swift_uses(m, src, &|n| hidden.contains(&n.id()), &mut uses);
            let mut names = Vec::new();
            match m.kind() {
                "protocol_function_declaration" => names.extend(swift_decl_names(m, src)),
                "init_declaration" => names.push("init".to_string()),
                "subscript_declaration" => names.push("subscript".to_string()),
                _ => swift_bound_names(m, src, &mut names),
            }
            if m.kind() == "associatedtype_declaration" {
                out.insert(SWIFT_META_ASSOC.to_string());
            }
            if names.is_empty() {
                // A type alias counts for the type around it and, by its own name, for whoever spells that; so does an
                // associated type.
                signature.extend(uses.iter().cloned());
                let mut mc = m.walk();
                names.extend(
                    m.children(&mut mc).find(|n| matches!(m.kind(), "typealias_declaration" | "associatedtype_declaration") && n.kind() == "type_identifier").map(|n| text(n, src).to_string()),
                );
            }
            for name in names {
                out.extend(uses.iter().map(|x| format!("{SWIFT_META_MEM}{name}:{x}")));
                out.insert(format!("{SWIFT_META_HAS}{name}"));
            }
        }
    }
    out.extend(signature.into_iter().map(|x| format!("{SWIFT_META_SIG}{x}")));
}

fn swift_type(node: Node, prefix: &str, src: &[u8], units: &mut Vec<RawUnit>, used: &mut std::collections::BTreeMap<String, usize>, next_if: &std::cell::Cell<usize>) -> Option<()> {
    let mut c = node.walk();
    let kids: Vec<Node> = node.children(&mut c).collect();
    let is_ext = kids.iter().any(|k| k.kind() == "extension");
    let type_name = kids.iter().find(|k| if is_ext { k.kind() == "user_type" } else { k.kind() == "type_identifier" }).map(|k| text(*k, src).to_string()).unwrap_or_default();
    let path = format!("{prefix}{}{type_name}", if is_ext { "ext " } else { "" });
    // `extension Outer.Inner<T>` extends `Inner`: the name a use of it spells.
    let simple = kids
        .iter()
        .find(|k| k.kind() == "user_type")
        .filter(|_| is_ext)
        .and_then(|u| {
            let mut uc = u.walk();
            let last = u.children(&mut uc).filter(|n| n.kind() == "type_identifier").last();
            last.map(|n| text(n, src).to_string())
        })
        .unwrap_or_else(|| type_name.clone());
    let inherits = kids.iter().any(|k| k.kind() == "inheritance_specifier");
    let attributes = swift_odd_attributes(node, src);
    let owner = SwiftOwner { name: simple.clone(), risky: is_ext || inherits || attributes };
    let mut names: Vec<String> = vec![simple.clone(), format!("{SWIFT_META_TYPE}{simple}")];
    if node.kind() == "protocol_declaration" {
        names.push(SWIFT_META_PROTOCOL.to_string());
    }
    if attributes {
        names.push(SWIFT_META_ATTR.to_string());
    }
    if swift_file_private(node, src) {
        names.push(SWIFT_META_PRIVATE.to_string());
    }
    if is_ext {
        // A conformance an extension adds is reached through the protocol, as well as through the type.
        for k in kids.iter().filter(|k| k.kind() == "inheritance_specifier") {
            let mut protocols = std::collections::BTreeSet::new();
            swift_refs(*k, src, &mut protocols);
            names.extend(protocols);
        }
    }
    let mut skip: Vec<usize> = Vec::new();
    let mut funcs: Vec<(Node, String)> = Vec::new();
    let mut nested: Vec<(Node, String)> = Vec::new();
    let body = kids.iter().find(|k| matches!(k.kind(), "class_body" | "enum_class_body" | "protocol_body"));
    let skeletons = if let Some(body) = body {
        let mut bc = body.walk();
        let members: Vec<Node> = body.named_children(&mut bc).filter(|m| !is_ignorable_comment(*m, src)).collect();
        swift_fold_branches(&members, src, next_if, |m, branch_prefix| {
            if let Some(name) = swift_member_name(m, src) {
                skip.push(m.id());
                let key = unique_key(used, format!("{path}.{branch_prefix}{name}"));
                funcs.push((m, key));
            } else if SWIFT_TYPES.contains(&m.kind()) {
                skip.push(m.id());
                nested.push((m, format!("{path}.{branch_prefix}")));
            } else {
                swift_bound_names(m, src, &mut names);
                if matches!(m.kind(), "typealias_declaration" | "associatedtype_declaration") {
                    let mut mc = m.walk();
                    names.extend(m.children(&mut mc).find(|n| n.kind() == "type_identifier").map(|n| text(n, src).to_string()));
                }
            }
            true
        })?
    } else {
        Vec::new()
    };
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    collect_k(node, src, &|n| skip.contains(&n.id()) || n.kind() == "directive", &mut tokens, &mut Default::default(), SWIFT_REFS);
    swift_unit_refs(node, src, &|n| skip.contains(&n.id()), &mut refs);
    swift_header_flow(node, body.copied(), is_ext, src, &skip, &mut refs);
    // The member set is part of the header: an added overload or override can capture calls that ran another one.
    for (_, key) in &funcs {
        tokens.push('\u{2}');
        tokens.push_str(key);
    }
    names.sort();
    names.dedup();
    let key = unique_key(used, format!("class:{path}"));
    units.push(RawUnit { key, kind: RawKind::Class, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
    units.extend(skeletons);
    for (m, key) in funcs {
        units.push(swift_func(m, key, src, Some(&owner)));
    }
    for (n, nested_prefix) in nested {
        swift_type(n, &nested_prefix, src, units, used, next_if)?;
    }
    Some(())
}

/// What a Swift file declares and names, for file-to-file edges.
///
/// `declares` keys: `n:X` (a name other files reach this file by), `type:X` (a type of the project), `own:X` (declares
/// the top-level non-protocol type X), `member:m:X` (an extension of X has a member m),
/// `ext:X` (extends X; counts for references to X when X is a project type), `xref:X` (counts for references
/// to X when X is *not* a project type: an initializer), `conf:P:X` (conforms X to P; counts for references to P
/// when X is not a project type), `xconf:X:P` (the same, for references to X when neither X nor P is ours), `implicit:X` (has members of X the compiler calls without naming them).
#[derive(Debug, Default)]
pub struct SwiftSymbols {
    pub declares: std::collections::BTreeSet<String>,
    pub references: std::collections::BTreeSet<String>,
    /// Looks types or selectors up by a computed string, so it may reach anything.
    pub dynamic: bool,
    /// Class names looked up by a literal string. The runtime finds them whatever the targets' dependencies say.
    pub looked_up: std::collections::BTreeSet<String>,
}

/// Extension members that run without their name appearing at the use site.
const IMPLICIT_MEMBERS: &[&str] = &[
    "subscript",
    "callAsFunction",
    "dynamicallyCall",
    "appendInterpolation",
    "makeIterator",
    "next",
    "buildBlock",
    "buildExpression",
    "buildOptional",
    "buildEither",
    "buildArray",
    "buildPartialBlock",
    "buildFinalResult",
];

/// `src` with comments and the text of string literals blanked, so braces and words that are left are code.
/// Interpolations stay. `None` when a string or comment never ends, or a regex literal may hide where one starts.
fn swift_code_mask(src: &str) -> Option<Vec<u8>> {
    // `#///#` and `/\//` hold slashes and quotes that are not comments or strings.
    if src.contains("#/") || src.contains("\\/") {
        return None;
    }
    let b = src.as_bytes();
    let mut out = b.to_vec();
    // (number of `#`, multi-line) of the open string; interpolations push the parenthesis depth to return at.
    let mut strings: Vec<(usize, bool, i32)> = Vec::new();
    let (mut i, mut comment, mut line_comment, mut in_string, mut depth) = (0, 0usize, false, false, 0i32);
    let blank = |out: &mut Vec<u8>, from: usize, n: usize| out[from..from + n].iter_mut().filter(|c| **c != b'\n').for_each(|c| *c = b' ');
    while i < b.len() {
        let rest = &b[i..];
        let mut n = 1;
        if line_comment {
            line_comment = b[i] != b'\n';
            blank(&mut out, i, 1);
        } else if comment > 0 {
            if rest.starts_with(b"*/") {
                comment -= 1;
                n = 2;
            } else if rest.starts_with(b"/*") {
                comment += 1;
                n = 2;
            }
            blank(&mut out, i, n);
        } else if in_string {
            let &(hashes, multi, _) = strings.last()?;
            let quotes = if multi { 3 } else { 1 };
            let closes = rest.len() >= quotes + hashes && rest[..quotes].iter().all(|c| *c == b'"') && rest[quotes..quotes + hashes].iter().all(|c| *c == b'#');
            let escape = rest[0] == b'\\' && rest.len() > hashes + 1 && rest[1..=hashes].iter().all(|c| *c == b'#');
            if closes {
                strings.pop();
                in_string = false;
                n = quotes + hashes;
                blank(&mut out, i, n);
            } else if escape && rest[hashes + 1] == b'(' {
                strings.last_mut()?.2 = depth;
                depth += 1;
                in_string = false;
                n = hashes + 2;
                blank(&mut out, i, n - 1);
            } else {
                n = if escape { hashes + 2 } else { 1 };
                blank(&mut out, i, n);
            }
        } else if rest.starts_with(b"//") {
            line_comment = true;
            blank(&mut out, i, 1);
        } else if rest.starts_with(b"/*") {
            comment = 1;
            n = 2;
            blank(&mut out, i, n);
        } else {
            let hashes = rest.iter().take_while(|c| **c == b'#').count();
            if rest.get(hashes) == Some(&b'"') {
                let multi = rest[hashes..].starts_with(b"\"\"\"");
                strings.push((hashes, multi, -1));
                in_string = true;
                n = hashes + if multi { 3 } else { 1 };
                blank(&mut out, i, n);
            } else if b[i] == b'(' {
                depth += 1;
            } else if b[i] == b')' {
                depth -= 1;
                if strings.last().is_some_and(|s| s.2 == depth) {
                    in_string = true;
                }
            }
        }
        i += n;
    }
    (strings.is_empty() && comment == 0).then_some(out)
}

/// The contents of every outermost function, initializer and `deinit` body. `None` when braces do not pair up.
fn swift_bodies(mask: &[u8]) -> Option<Vec<std::ops::Range<usize>>> {
    let mut bodies = Vec::new();
    // For each open brace, where the body it starts begins; `body` is the depth of the one being skipped.
    let (mut depth, mut body, mut header, mut parens) = (0usize, None::<(usize, usize)>, false, 0i32);
    let mut word_start = None;
    for (i, &c) in mask.iter().enumerate() {
        if c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80 {
            word_start.get_or_insert(i);
            continue;
        }
        if let Some(s) = word_start.take() {
            // `String . init` is a member, however it is spaced (comments are blank in the mask).
            let member = mask[..s].iter().rev().find(|c| !c.is_ascii_whitespace()) == Some(&b'.');
            header |= matches!(&mask[s..i], b"func" | b"init" | b"deinit") && !member && (s == 0 || mask[s - 1] != b'`');
        }
        match c {
            b'(' => parens += 1,
            b')' => parens -= 1,
            b'{' => {
                depth += 1;
                if header && parens == 0 {
                    body.get_or_insert((depth, i + 1));
                    header = false;
                }
            }
            b'}' => {
                if let Some((d, from)) = body {
                    if d == depth {
                        bodies.push(from..i);
                        body = None;
                    }
                }
                depth = depth.checked_sub(1)?;
                header = false;
            }
            _ => {}
        }
    }
    (depth == 0).then_some(bodies)
}

/// Words that cannot name a declaration, so they are never a use of one.
const KEYWORDS: &[&str] = &[
    "associatedtype",
    "class",
    "deinit",
    "enum",
    "extension",
    "fileprivate",
    "func",
    "import",
    "init",
    "inout",
    "internal",
    "let",
    "operator",
    "private",
    "protocol",
    "public",
    "static",
    "struct",
    "subscript",
    "typealias",
    "var",
    "break",
    "case",
    "catch",
    "continue",
    "default",
    "defer",
    "do",
    "else",
    "fallthrough",
    "for",
    "guard",
    "if",
    "in",
    "repeat",
    "return",
    "switch",
    "throw",
    "where",
    "while",
    "as",
    "false",
    "is",
    "nil",
    "rethrows",
    "self",
    "super",
    "throws",
    "true",
    "try",
];

/// The grammar rejects some valid Swift, almost always inside a function body, where nothing is visible to other
/// files. Parse again with the bodies emptied (and `(())`, which it also rejects, rewritten), so declarations follow
/// the same rules as in any other file; every word of an emptied body counts as a use.
fn swift_repaired(src: &str, out: &mut SwiftSymbols) -> bool {
    let Some(mask) = swift_code_mask(src) else { return false };
    let Some(bodies) = swift_bodies(&mask) else { return false };
    let mut text = src.replace("(())", "(_0)").into_bytes();
    // The rewrite keeps every offset, so the ranges still apply.
    for r in &bodies {
        text[r.clone()].iter_mut().filter(|c| **c != b'\n').for_each(|c| *c = b' ');
    }
    let Ok(text) = String::from_utf8(text) else { return false };
    let Some(tree) = parse(Lang::Swift, &text).filter(|t| !t.root_node().has_error()) else { return false };
    let bytes = text.as_bytes();
    let mut c = tree.root_node().walk();
    for node in tree.root_node().named_children(&mut c) {
        swift_declare(node, bytes, out);
    }
    swift_refs(tree.root_node(), bytes, &mut out.references);
    for r in bodies {
        let code = String::from_utf8_lossy(&mask[r]).into_owned();
        out.references.extend(code.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| w.starts_with(|c: char| !c.is_ascii_digit()) && !KEYWORDS.contains(w)).map(String::from));
        // Between backticks even a keyword is a name.
        out.references.extend(code.split('`').skip(1).step_by(2).filter(|w| !w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || c == '_')).map(String::from));
        out.references.extend(code.split(|c: char| !"=-+!*%<>&|^~?.".contains(c)).filter(|w| !w.is_empty()).map(String::from));
    }
    true
}

/// Functions that find a class or selector by its name at run time.
const LOOKUPS: &[&str] = &["NSClassFromString", "objc_getClass", "NSSelectorFromString"];

/// The class a lookup call spells out: a lone plain string literal, `Module.Name` or `Name`.
fn swift_literal_class(call: Node, src: &[u8]) -> Option<String> {
    let args: String = text(call, src).split_once('(')?.1.strip_suffix(')')?.trim().to_string();
    let name = args.strip_prefix('"')?.strip_suffix('"')?;
    let plain = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
    // A mangled name hides the type name inside it.
    if !plain || name.starts_with("_Tt") {
        return None;
    }
    name.rsplit('.').next().map(String::from)
}

fn swift_lookups(node: Node, src: &[u8], out: &mut SwiftSymbols) {
    if node.kind() == "simple_identifier" && LOOKUPS.contains(&text(node, src)) {
        let literal = node.parent().filter(|p| p.kind() == "call_expression" && p.named_child(0).map(|n| n.id()) == Some(node.id()));
        match literal.filter(|_| text(node, src) != "NSSelectorFromString").and_then(|call| swift_literal_class(call, src)) {
            Some(name) => {
                out.looked_up.insert(name);
            }
            None => out.dynamic = true,
        }
    }
    let mut c = node.walk();
    for child in node.children(&mut c) {
        swift_lookups(child, src, out);
    }
}

pub fn swift_symbols(src: &str) -> SwiftSymbols {
    let mut out = SwiftSymbols::default();
    match parse(Lang::Swift, src) {
        Some(tree) if !tree.root_node().has_error() => {
            let bytes = src.as_bytes();
            let mut c = tree.root_node().walk();
            for node in tree.root_node().named_children(&mut c) {
                swift_declare(node, bytes, &mut out);
            }
            swift_refs(tree.root_node(), bytes, &mut out.references);
            swift_lookups(tree.root_node(), bytes, &mut out);
        }
        _ => {
            out.dynamic = LOOKUPS.iter().any(|s| src.contains(s));
            if !swift_repaired(src, &mut out) {
                swift_scan_text(src, &mut out);
            }
        }
    }
    // The runtime knows such a class by this name, however private it is to Swift.
    static OBJC_NAME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let objc = OBJC_NAME.get_or_init(|| regex::Regex::new(r"@(?:objc|_objcRuntimeName)\s*\(\s*(\w+)\s*\)").unwrap());
    // Not one written in a comment or a string. Without a readable mask, every match counts.
    let mask = swift_code_mask(src);
    let in_code = |at: usize| mask.as_ref().is_none_or(|m| m[at] == b'@');
    let runtime: Vec<String> = objc.captures_iter(src).filter(|c| in_code(c.get(0).unwrap().start())).map(|c| c[1].to_string()).collect();
    out.declares.extend(runtime.iter().map(|n| format!("n:{n}")));
    // `@objc(Worker) class InternalWorker`: a lookup of `Worker` also means what extends `InternalWorker`. Any type of
    // the file may be the renamed one, which is more than needed and so still sound.
    let types: Vec<String> = out.declares.iter().filter_map(|d| d.strip_prefix("type:").map(String::from)).collect();
    for n in &runtime {
        out.declares.extend(types.iter().map(|t| format!("rtalias:{n}:{t}")));
    }
    out
}

/// The name of a declaration that is neither a type nor an extension (an operator function's name is its operator).
fn swift_decl_names(node: Node, src: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    match node.kind() {
        "function_declaration" | "protocol_function_declaration" => names.extend(swift_member_name(node, src).or_else(|| {
            let mut c = node.walk();
            let kids: Vec<Node> = node.children(&mut c).collect();
            kids.iter().position(|k| k.kind() == "func").and_then(|at| kids.get(at + 1)).map(|n| text(*n, src).to_string())
        })),
        "property_declaration" => swift_bound_names(node, src, &mut names),
        "typealias_declaration" | "macro_declaration" | "operator_declaration" => {
            let mut c = node.walk();
            let found = node.children(&mut c).find(|n| matches!(n.kind(), "type_identifier" | "simple_identifier" | "custom_operator"));
            names.extend(found.map(|n| text(n, src).to_string()));
        }
        _ => {}
    }
    names
}

/// Marked `private` or `fileprivate` (`private(set)` only restricts the setter): no other file can name it.
fn swift_file_private(node: Node, src: &[u8]) -> bool {
    let mut c = node.walk();
    let found = node.children(&mut c).filter(|n| n.kind() == "modifiers").any(|m| {
        let mut mc = m.walk();
        let hidden = m.children(&mut mc).any(|v| v.kind() == "visibility_modifier" && matches!(text(v, src), "private" | "fileprivate"));
        hidden
    });
    found
}

fn swift_declare(node: Node, src: &[u8], out: &mut SwiftSymbols) {
    if node.kind() == "precedence_group_declaration" {
        out.declares.insert("implicit:".into());
    }
    if !SWIFT_TYPES.contains(&node.kind()) {
        let names = if swift_file_private(node, src) { Vec::new() } else { swift_decl_names(node, src) };
        for n in names {
            out.declares.insert(format!("n:{n}"));
        }
        return;
    }
    let mut c = node.walk();
    let kids: Vec<Node> = node.children(&mut c).collect();
    if kids.iter().any(|k| k.kind() == "extension") {
        swift_declare_extension(node, &kids, src, out);
    } else if let Some(name) = kids.iter().find(|k| k.kind() == "type_identifier").map(|k| text(*k, src)) {
        let private = swift_file_private(node, src);
        if !private {
            out.declares.insert(format!("n:{name}"));
        }
        out.declares.insert(format!("type:{name}"));
        if !private && kids.iter().any(|k| matches!(k.kind(), "class" | "struct" | "enum" | "actor")) {
            out.declares.insert(format!("own:{name}"));
        }
        swift_nested_types(node, src, out);
    }
}

/// Types declared inside a type are named through it, but an `extension Outer.Inner` must know `Inner` is ours.
fn swift_nested_types(node: Node, src: &[u8], out: &mut SwiftSymbols) {
    let mut c = node.walk();
    for child in node.children(&mut c) {
        if SWIFT_TYPES.contains(&child.kind()) {
            let mut cc = child.walk();
            let name = child.children(&mut cc).find(|k| k.kind() == "type_identifier");
            if let Some(n) = name {
                out.declares.insert(format!("type:{}", text(n, src)));
            }
        }
        swift_nested_types(child, src, out);
    }
}

fn swift_declare_extension(node: Node, kids: &[Node], src: &[u8], out: &mut SwiftSymbols) {
    // `extension Foo.Bar` extends `Bar`; `extension [Int]` has no name and is treated as external.
    let target = kids
        .iter()
        .find(|k| k.kind() == "user_type")
        .and_then(|u| {
            let mut c = u.walk();
            let last = u.children(&mut c).filter(|n| n.kind() == "type_identifier").last();
            last.map(|n| text(n, src).to_string())
        })
        .unwrap_or_default();
    out.declares.insert(format!("ext:{target}"));
    // `extension Other.Name` need not mean our `Name`, so its members stay reachable by name alone.
    let qualified = kids.iter().find(|k| k.kind() == "user_type").is_none_or(|u| text(*u, src).contains('.'));
    let hidden_extension = swift_file_private(node, src);
    for k in kids.iter().filter(|k| k.kind() == "inheritance_specifier") {
        let mut protocols = std::collections::BTreeSet::new();
        swift_refs(*k, src, &mut protocols);
        for p in protocols {
            out.declares.insert(format!("conf:{p}:{target}"));
            out.declares.insert(format!("xconf:{target}:{p}"));
        }
    }
    let mut c = node.walk();
    let Some(body) = node.children(&mut c).find(|k| matches!(k.kind(), "class_body" | "enum_class_body")) else { return };
    let mut bc = body.walk();
    for m in body.named_children(&mut bc) {
        match m.kind() {
            "init_declaration" => {
                out.declares.insert(format!("xref:{target}"));
            }
            "subscript_declaration" => {
                out.declares.insert(format!("implicit:{target}"));
            }
            k if SWIFT_TYPES.contains(&k) => {
                let mut cc = m.walk();
                let name = m.children(&mut cc).find(|k| k.kind() == "type_identifier");
                if let Some(n) = name {
                    out.declares.insert(format!("n:{}", text(n, src)));
                    out.declares.insert(format!("type:{}", text(n, src)));
                }
            }
            _ => {
                for n in swift_decl_names(m, src) {
                    let operator = !n.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '`');
                    if operator || IMPLICIT_MEMBERS.contains(&n.as_str()) {
                        out.declares.insert(format!("implicit:{target}"));
                    } else if !hidden_extension && !swift_file_private(m, src) {
                        out.declares.insert(if qualified { format!("n:{n}") } else { format!("member:{n}:{target}") });
                    }
                }
            }
        }
    }
}

/// Every name a file uses. Names it only introduces (a function or property being declared, a parameter or argument
/// label) are left out, or every `var id` would depend on every extension that declares an `id`.
fn swift_refs(node: Node, src: &[u8], out: &mut std::collections::BTreeSet<String>) {
    swift_refs_after(node, node.prev_sibling(), src, out)
}

/// [`swift_refs`] of a node that follows `before`.
fn swift_refs_after(node: Node, before: Option<Node>, src: &[u8], out: &mut std::collections::BTreeSet<String>) {
    if let Some(name) = swift_name(node, before, src) {
        out.insert(name);
        return;
    }
    match node.kind() {
        "custom_operator" => {
            out.insert(text(node, src).to_string());
            return;
        }
        "value_argument_label" => return,
        _ => {}
    }
    let declares_func = matches!(node.kind(), "function_declaration" | "protocol_function_declaration");
    let mut previous: Option<Node> = None;
    let mut c = node.walk();
    let mut more = c.goto_first_child();
    while more {
        let child = c.node();
        if matches!(c.field_name(), Some("op" | "operation")) {
            out.insert(text(child, src).to_string());
        }
        let skip = (declares_func && previous.is_some_and(|p| p.kind() == "func"))
            || (node.kind() == "parameter" && child.kind() == "simple_identifier")
            || (node.kind() == "enum_entry" && child.kind() == "simple_identifier")
            || (node.kind() == "property_declaration" && child.kind() == "pattern");
        if !skip {
            swift_refs_after(child, previous, src, out);
        }
        previous = Some(child);
        more = c.goto_next_sibling();
    }
}

/// For each word of `code`, whether it sits inside a function or initializer body, or directly in the body of a type
/// it declares (an `extension` is not one: its members are named on their own). What a type holds is reached through
/// the type's name, as in a parsed file. `None` when the braces cannot be followed, which keeps every declaration. Words are split as `swift_scan_text` splits them.
///
/// Strings are followed: single-line, multi-line (`"""`) and raw (`#"`), with interpolations that hold strings of
/// their own, and block comments, which nest.
fn swift_local_words(code: &str) -> Option<Vec<bool>> {
    enum Ctx {
        /// Text of a string: closed by `"` (`"""` when multi-line) and this many `#`.
        Str { triple: bool, hashes: usize },
        /// Code inside an interpolation, with its open parentheses.
        Code(usize),
    }
    let mut block = 0usize;
    // What each open brace holds: a function body, a type's body, or anything else.
    #[derive(PartialEq)]
    enum Body {
        Func,
        Type,
        Other,
    }
    let mut bodies: Vec<Body> = Vec::new();
    let (mut out, mut word, mut header) = (Vec::new(), String::new(), false);
    // The keyword of a type whose brace has not come yet, and the word before the current one.
    let (mut pending, mut prev) = (false, String::new());
    let (mut ctx, mut comment, mut chars, mut pound) = (Vec::<Ctx>::new(), false, code.chars().peekable(), 0usize);
    while let Some(c) = chars.next() {
        let in_string = matches!(ctx.last(), Some(Ctx::Str { .. }));
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            pound = 0;
            continue;
        }
        if !word.is_empty() {
            out.push(matches!(bodies.last(), Some(Body::Func | Body::Type)));
            if !in_string {
                // `class func`, `class var` and the like name a member, not a type.
                const MODIFIERS: &[&str] = &[
                    "func",
                    "var",
                    "let",
                    "final",
                    "override",
                    "static",
                    "private",
                    "fileprivate",
                    "internal",
                    "public",
                    "open",
                    "subscript",
                    "convenience",
                    "required",
                    "dynamic",
                    "lazy",
                    "weak",
                    "unowned",
                    "mutating",
                    "nonisolated",
                    "indirect",
                    "init",
                    "deinit",
                ];
                if prev == "class" && MODIFIERS.contains(&word.as_str()) {
                    pending = false;
                }
                match word.as_str() {
                    "func" | "init" | "deinit" => header = true,
                    "class" | "struct" | "enum" | "actor" | "protocol" => pending = true,
                    "extension" => pending = false,
                    _ => {}
                }
            }
            prev = std::mem::take(&mut word);
        }
        // Words in a block comment still count as words; its quotes and braces do not.
        if block > 0 {
            if c == '*' && chars.next_if_eq(&'/').is_some() {
                block -= 1;
            } else if c == '/' && chars.next_if_eq(&'*').is_some() {
                block += 1;
            }
            pound = 0;
            continue;
        }
        // Words in a trailing comment still count as words; its quotes and braces do not.
        comment = c != '\n' && (comment || (!in_string && c == '/' && chars.peek() == Some(&'/')));
        if comment {
            continue;
        }
        match (ctx.last_mut(), c) {
            (Some(Ctx::Str { hashes, .. }), '\\') => {
                // In a raw string only a backslash followed by its `#`s escapes.
                let hashes = *hashes;
                if chars.clone().take(hashes).filter(|c| *c == '#').count() == hashes {
                    for _ in 0..hashes {
                        chars.next();
                    }
                    if chars.next_if_eq(&'(').is_some() {
                        ctx.push(Ctx::Code(1));
                    } else {
                        chars.next_if(|c| matches!(c, '"' | '\\'));
                    }
                }
            }
            (Some(&mut Ctx::Str { triple, hashes }), '"') => {
                // The closing quote has the `"""` and the `#`s the opening one had.
                let quotes = if triple { 2 } else { 0 };
                let rest: Vec<char> = chars.clone().take(quotes + hashes).collect();
                if rest.len() == quotes + hashes && rest[..quotes].iter().all(|c| *c == '"') && rest[quotes..].iter().all(|c| *c == '#') {
                    for _ in 0..quotes + hashes {
                        chars.next();
                    }
                    ctx.pop();
                }
            }
            (Some(Ctx::Str { .. }), _) => {}
            (_, '/') if chars.next_if_eq(&'*').is_some() => block += 1,
            (_, '"') => {
                let triple = chars.clone().take(2).eq(['"', '"']);
                if triple {
                    chars.next();
                    chars.next();
                }
                ctx.push(Ctx::Str { triple, hashes: pound });
            }
            (Some(Ctx::Code(open)), '(') => *open += 1,
            (_, '(') => {}
            (Some(Ctx::Code(open)), ')') => {
                *open -= 1;
                if *open == 0 {
                    ctx.pop();
                }
            }
            (_, ')') => {}
            (_, '{') => {
                // A brace in a type's body that opens neither a function nor a type is an accessor or a closure.
                let kind = if header || bodies.last() == Some(&Body::Func) || (bodies.last() == Some(&Body::Type) && !pending) {
                    Body::Func
                } else if pending {
                    Body::Type
                } else {
                    Body::Other
                };
                bodies.push(kind);
                header = false;
                pending = false;
            }
            (_, '}') => {
                bodies.pop()?;
                header = false;
            }
            _ => {}
        }
        pound = if c == '#' { pound + 1 } else { 0 };
    }
    if !word.is_empty() {
        out.push(matches!(bodies.last(), Some(Body::Func | Body::Type)));
    }
    (bodies.is_empty() && ctx.is_empty() && block == 0).then_some(out)
}

/// A file that does not parse: every word is a reference and every word after a declaring keyword is declared.
fn swift_scan_text(src: &str, out: &mut SwiftSymbols) {
    let code: String = src.lines().map(|l| if l.trim_start().starts_with("//") { "" } else { l }).collect::<Vec<_>>().join("\n");
    let words: Vec<&str> = code.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
    out.references.extend(words.iter().map(|w| w.to_string()));
    out.references.extend(code.split(|c: char| !"=-+!*%<>&|^~?.".contains(c)).filter(|w| !w.is_empty()).map(String::from));
    // An operator function's name is not a word. Without a parse, treat the file as holding one that is not named.
    // Any whitespace may separate `func` from the name.
    let operator = |rest: &str| rest.starts_with(char::is_whitespace) && rest.trim_start().starts_with(|c: char| "=-+!*%<>&|^~?./".contains(c));
    if code.split("func").skip(1).any(operator) {
        out.declares.insert("implicit:".into());
    }
    let locals = swift_local_words(&code);
    for (at, pair) in words.windows(2).enumerate() {
        let name = pair[1];
        if matches!(pair[0], "func" | "var" | "let" | "case") && locals.as_ref().is_some_and(|l| l.get(at) == Some(&true)) {
            continue;
        }
        match pair[0] {
            // `class func` and `class var` name a member: the word after `class` is a keyword.
            "class" | "struct" | "enum" | "actor" | "protocol" if !KEYWORDS.contains(&name) => {
                out.declares.insert(format!("n:{name}"));
                out.declares.insert(format!("type:{name}"));
            }
            "extension" => {
                out.declares.insert(format!("ext:{name}"));
                out.declares.insert(format!("xref:{name}"));
                out.declares.insert("implicit:".into());
            }
            "func" | "var" | "let" | "case" | "typealias" | "macro" => {
                out.declares.insert(format!("n:{name}"));
            }
            "operator" => {
                out.declares.insert("implicit:".into());
            }
            _ => {}
        }
    }
}

/// The type names `swift test --filter` can name the tests of a file by. `None` when naming types could leave a test
/// out (a Swift Testing function outside any type), so the whole target must be selected.
pub fn swift_suites(src: &str) -> Option<Vec<String>> {
    let tree = parse(Lang::Swift, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut c = tree.root_node().walk();
    let free_test = tree.root_node().named_children(&mut c).any(|n| {
        let mut m = n.walk();
        n.kind() == "function_declaration" && n.children(&mut m).any(|k| k.kind() == "modifiers" && text(k, bytes).contains("@Test"))
    });
    if free_test {
        return None;
    }
    let mut names = std::collections::BTreeSet::new();
    walk(tree.root_node(), &mut |n| {
        if n.kind() == "class_declaration" {
            let mut c = n.walk();
            let name = n.children(&mut c).find(|k| matches!(k.kind(), "type_identifier" | "user_type"));
            if let Some(k) = name {
                names.insert(text(k, bytes).split('<').next().unwrap_or("").rsplit('.').next().unwrap_or("").to_string());
            }
        }
    });
    Some(names.into_iter().filter(|n| !n.is_empty()).collect())
}

/// The names `xctest -XCTest` runs a file's tests by: its top-level classes and the classes it adds `test` methods
/// to. `None` unless that is certainly every test in the file: it parses, holds no Swift Testing and no nested class,
/// and declares at least one `test` method.
pub fn swift_xctest_names(src: &str) -> Option<Vec<String>> {
    if ["@Test", "@Suite", "import Testing"].iter().any(|m| src.contains(m)) {
        return None;
    }
    let tree = parse(Lang::Swift, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let is = |n: Node, keyword: &str| {
        let mut c = n.walk();
        let found = n.kind() == "class_declaration" && n.children(&mut c).any(|k| k.kind() == keyword);
        found
    };
    let mut classes = 0;
    walk(tree.root_node(), &mut |n| classes += usize::from(is(n, "class")));
    let mut names = std::collections::BTreeSet::new();
    let mut has_test = false;
    let mut c = tree.root_node().walk();
    for node in tree.root_node().named_children(&mut c) {
        let (class, extension) = (is(node, "class"), is(node, "extension"));
        if !class && !extension {
            continue;
        }
        classes -= usize::from(class);
        let mut tests = false;
        walk(node, &mut |m| tests |= m.kind() == "function_declaration" && swift_member_name(m, bytes).is_some_and(|n| n.starts_with("test")));
        has_test |= tests;
        let mut cc = node.walk();
        let name = node.children(&mut cc).find(|k| matches!(k.kind(), "type_identifier" | "user_type")).map(|k| text(k, bytes).to_string())?;
        if class || tests {
            names.insert(name);
        }
    }
    (classes == 0 && has_test && !names.contains("XCTestCase")).then(|| names.into_iter().collect())
}
