use super::*;

const SWIFT_REFS: &[&str] = &["simple_identifier", "type_identifier"];
const SWIFT_TYPES: &[&str] = &["class_declaration", "protocol_declaration"];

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
fn swift_introduces(n: Node) -> bool {
    let Some(p) = n.parent() else { return false };
    match n.kind() {
        "pattern" => matches!(p.kind(), "property_declaration" | "protocol_property_declaration"),
        "simple_identifier" => match p.kind() {
            "parameter" | "lambda_parameter" | "enum_entry" => true,
            "function_declaration" | "protocol_function_declaration" => n.prev_sibling().is_some_and(|s| s.kind() == "func"),
            _ => false,
        },
        "type_identifier" => matches!(p.kind(), "class_declaration" | "protocol_declaration" | "typealias_declaration" | "associatedtype_declaration"),
        _ => false,
    }
}

/// The names a unit uses: every identifier except the ones it only introduces, minus what `skip` leaves to other units.
fn swift_uses(node: Node, src: &[u8], skip: &dyn Fn(Node) -> bool, out: &mut std::collections::BTreeSet<String>) {
    if is_ignorable_comment(node, src) || skip(node) || swift_introduces(node) {
        return;
    }
    if node.child_count() == 0 {
        if SWIFT_REFS.contains(&node.kind()) {
            out.insert(text(node, src).to_string());
        }
        return;
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        swift_uses(ch, src, skip, out);
    }
}

/// A name in a unit's `names` that starts with this character is not a declared name but a fact about the unit
/// (see [`SWIFT_META_IN`] and the other `SWIFT_META_*`), for the declaration-level reach of the Swift adapter.
pub const SWIFT_META: char = '\u{1}';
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
    let mut c = node.walk();
    let found = node.children(&mut c).filter(|k| k.kind() == "modifiers").any(|m| {
        let t = text(m, src);
        t.match_indices('@').any(|(at, _)| {
            let name: String = t[at + 1..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            !HARMLESS_ATTRIBUTES.contains(&name.as_str())
        })
    });
    found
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
    swift_uses(node, src, &|_| false, &mut refs);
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
    RawUnit { key, kind: RawKind::Func, tokens, names, refs: refs.into_iter().collect(), body: (node.start_position().row as u32 + 1, node.end_position().row as u32 + 1) }
}

/// Split a Swift file into units: functions, initializers, `deinit`, subscripts and computed properties are
/// `Func`s whose range is the whole declaration (attributes and modifiers included); every `class`, `struct`,
/// `enum`, `actor`, `extension` and `protocol` is a `Class` header (`class:Name`, `class:ext Name`) holding the
/// rest (stored properties and their observers, enum cases, protocol requirements, inheritance, and the set of
/// member keys); imports, top-level properties and type aliases are statements that always count. Conditional
/// compilation (`#if` ... `#endif`, at the top level or in a type's body) is one statement (`region:#n`) with no names,
/// so that a change to it counts for the whole file: what is compiled depends on the build, not on what ran. `None`
/// when the file does not parse cleanly, which callers treat as file level.
pub fn swift_units(src: &str) -> Option<Vec<RawUnit>> {
    let tree = parse(Lang::Swift, src)?;
    if tree.root_node().has_error() {
        return None;
    }
    let bytes = src.as_bytes();
    let mut units: Vec<RawUnit> = Vec::new();
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    let mut positional = 0usize;
    let mut c = tree.root_node().walk();
    let top: Vec<Node> = tree.root_node().named_children(&mut c).filter(|n| !is_ignorable_comment(*n, bytes)).collect();
    let mut regions = 0usize;
    let mut at = 0;
    while at < top.len() {
        let node = top[at];
        at += 1;
        // `#if` ... `#endif` (nested ones included) or a type whose body holds one.
        let region: Option<Vec<Node>> = if swift_directive(node, bytes) == Some("#if") {
            let (mut depth, mut end) = (0usize, None);
            for (i, n) in top[at - 1..].iter().enumerate() {
                match swift_directive(*n, bytes) {
                    Some("#if") => depth += 1,
                    Some("#endif") => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(at - 1 + i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let end = end?;
            let nodes = top[at - 1..=end].to_vec();
            at = end + 1;
            Some(nodes)
        } else if swift_directive(node, bytes).is_some() {
            return None;
        } else if swift_body_has_directive(node) {
            Some(vec![node])
        } else {
            None
        };
        if let Some(nodes) = region {
            regions += 1;
            units.push(swift_region(&nodes, bytes, format!("region:#{regions}")));
            continue;
        }
        if node.kind() == "function_declaration" {
            if let Some(name) = swift_member_name(node, bytes) {
                units.push(swift_func(node, unique_key(&mut used, name), bytes, None));
                continue;
            }
        }
        if SWIFT_TYPES.contains(&node.kind()) {
            swift_type(node, "", bytes, &mut units, &mut used);
            continue;
        }
        let mut tokens = String::new();
        let mut refs: std::collections::BTreeSet<String> = Default::default();
        collect_k(node, bytes, &|_| false, &mut tokens, &mut Default::default(), SWIFT_REFS);
        swift_uses(node, bytes, &|_| false, &mut refs);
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
            format!("x:#{positional}")
        } else {
            unique_key(&mut used, format!("n:{}", names.join(",")))
        };
        units.push(RawUnit { key, kind: RawKind::Stmt, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
    }
    Some(units)
}

/// `#if`, `#elseif`, `#else` or `#endif` when the node is one of them.
fn swift_directive<'a>(node: Node, src: &'a [u8]) -> Option<&'a str> {
    if node.kind() != "directive" {
        return None;
    }
    let mut c = node.walk();
    let first = node.children(&mut c).next().map(|k| text(k, src))?;
    ["#if", "#elseif", "#else", "#endif"].into_iter().find(|d| first == *d)
}

/// Does a type's body (or one nested in it) hold a conditional-compilation directive between its members?
fn swift_body_has_directive(node: Node) -> bool {
    let mut c = node.walk();
    for child in node.children(&mut c) {
        if matches!(child.kind(), "function_body" | "computed_property" | "lambda_literal" | "statements") {
            continue;
        }
        if child.kind() == "directive" || swift_body_has_directive(child) {
            return true;
        }
    }
    false
}

/// Prefix of a name a region declares, kept among its `refs` (its `names` stay empty, so that a change to it counts for the
/// whole file where function-level tracking is used).
pub const SWIFT_REGION_DECL: &str = "\u{1}decl:";
/// Prefix of a name a region declares inside a type (a member of one of its `SWIFT_REGION_TYPE`s).
pub const SWIFT_REGION_MEMBER: &str = "\u{1}member:";
/// Prefix of a type a region declares or extends.
pub const SWIFT_REGION_TYPE: &str = "\u{1}rtype:";
/// The region holds something other than plain declarations (code, an operator, a protocol, an attribute): a change to
/// it cannot be followed by name.
pub const SWIFT_REGION_OPAQUE: &str = "\u{1}opaque";

/// Every name declared by the nodes of a region: top-level declarations and, inside types, members.
fn swift_region_decls(node: Node, src: &[u8], top: bool, out: &mut std::collections::BTreeSet<String>) {
    let decl = if top { SWIFT_REGION_DECL } else { SWIFT_REGION_MEMBER };
    if swift_odd_attributes(node, src) {
        out.insert(SWIFT_REGION_OPAQUE.to_string());
    }
    match node.kind() {
        "function_declaration" | "protocol_function_declaration" => {
            let names = swift_decl_names(node, src);
            if names.is_empty() || names.iter().any(|n| IMPLICIT_MEMBERS.contains(&n.as_str()) || !n.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '`')) {
                out.insert(SWIFT_REGION_OPAQUE.to_string());
            }
            out.extend(names.into_iter().map(|n| format!("{decl}{n}")));
        }
        "init_declaration" => {
            out.insert(format!("{decl}init"));
        }
        "deinit_declaration" | "subscript_declaration" | "precedence_group_declaration" | "operator_declaration" | "macro_declaration" => {
            out.insert(SWIFT_REGION_OPAQUE.to_string());
        }
        "property_declaration" | "protocol_property_declaration" => {
            let mut names = Vec::new();
            swift_bound_names(node, src, &mut names);
            out.extend(names.into_iter().map(|n| format!("{decl}{n}")));
        }
        "typealias_declaration" | "associatedtype_declaration" => {
            let mut c = node.walk();
            let name = node.children(&mut c).find(|n| n.kind() == "type_identifier").map(|n| text(n, src).to_string());
            out.extend(name.map(|n| format!("{decl}{n}")));
        }
        "enum_entry" => {
            let mut names = Vec::new();
            swift_bound_names(node, src, &mut names);
            out.extend(names.into_iter().map(|n| format!("{decl}{n}")));
        }
        "class_declaration" | "protocol_declaration" => {
            if node.kind() == "protocol_declaration" {
                out.insert(SWIFT_REGION_OPAQUE.to_string());
            }
            let mut c = node.walk();
            let kids: Vec<Node> = node.children(&mut c).collect();
            let is_ext = kids.iter().any(|k| k.kind() == "extension");
            let named = kids.iter().find(|k| if is_ext { k.kind() == "user_type" } else { k.kind() == "type_identifier" });
            if let Some(n) = named {
                let mut uc = n.walk();
                let last = n.children(&mut uc).filter(|c| c.kind() == "type_identifier").last().map(|c| text(c, src).to_string()).unwrap_or_else(|| text(*n, src).to_string());
                out.insert(format!("{SWIFT_REGION_DECL}{last}"));
                out.insert(format!("{SWIFT_REGION_TYPE}{last}"));
            }
            for k in kids.iter().filter(|k| k.kind() == "inheritance_specifier") {
                let mut protocols = std::collections::BTreeSet::new();
                swift_refs(*k, src, &mut protocols);
                out.extend(protocols.into_iter().map(|p| format!("{SWIFT_REGION_DECL}{p}")));
            }
            for k in kids.iter().filter(|k| matches!(k.kind(), "class_body" | "enum_class_body" | "protocol_body")) {
                let mut bc = k.walk();
                for m in k.named_children(&mut bc) {
                    swift_region_decls(m, src, false, out);
                }
            }
        }
        "import_declaration" | "directive" | "comment" | "multiline_comment" => {}
        _ if top => {
            out.insert(SWIFT_REGION_OPAQUE.to_string());
        }
        _ => {}
    }
}

/// A conditional-compilation region as one statement unit.
fn swift_region(nodes: &[Node], src: &[u8], key: String) -> RawUnit {
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    for n in nodes {
        collect_k(*n, src, &|_| false, &mut tokens, &mut Default::default(), SWIFT_REFS);
        swift_uses(*n, src, &|_| false, &mut refs);
        let mut decls = std::collections::BTreeSet::new();
        swift_region_decls(*n, src, true, &mut decls);
        refs.extend(decls);
    }
    RawUnit { key, kind: RawKind::Stmt, tokens, names: vec![], refs: refs.into_iter().collect(), body: (0, 0) }
}

fn swift_type(node: Node, prefix: &str, src: &[u8], units: &mut Vec<RawUnit>, used: &mut std::collections::BTreeMap<String, usize>) {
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
    let mut nested: Vec<Node> = Vec::new();
    let body = kids.iter().find(|k| matches!(k.kind(), "class_body" | "enum_class_body" | "protocol_body"));
    if let Some(body) = body {
        let mut bc = body.walk();
        for m in body.named_children(&mut bc) {
            if is_ignorable_comment(m, src) {
                continue;
            }
            if let Some(name) = swift_member_name(m, src) {
                skip.push(m.id());
                let key = unique_key(used, format!("{path}.{name}"));
                funcs.push((m, key));
            } else if SWIFT_TYPES.contains(&m.kind()) {
                skip.push(m.id());
                nested.push(m);
            } else {
                swift_bound_names(m, src, &mut names);
                if matches!(m.kind(), "typealias_declaration" | "associatedtype_declaration") {
                    let mut mc = m.walk();
                    names.extend(m.children(&mut mc).find(|n| n.kind() == "type_identifier").map(|n| text(n, src).to_string()));
                }
            }
        }
    }
    let mut tokens = String::new();
    let mut refs: std::collections::BTreeSet<String> = Default::default();
    collect_k(node, src, &|n| skip.contains(&n.id()), &mut tokens, &mut Default::default(), SWIFT_REFS);
    swift_uses(node, src, &|n| skip.contains(&n.id()), &mut refs);
    // The member set is part of the header: an added overload or override can capture calls that ran another one.
    for (_, key) in &funcs {
        tokens.push('\u{2}');
        tokens.push_str(key);
    }
    names.sort();
    names.dedup();
    let key = unique_key(used, format!("class:{path}"));
    units.push(RawUnit { key, kind: RawKind::Class, tokens, names, refs: refs.into_iter().collect(), body: (0, 0) });
    for (m, key) in funcs {
        units.push(swift_func(m, key, src, Some(&owner)));
    }
    for n in nested {
        swift_type(n, &format!("{path}."), src, units, used);
    }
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
    match node.kind() {
        "simple_identifier" | "type_identifier" | "custom_operator" => {
            out.insert(text(node, src).trim_matches('`').trim_start_matches('$').to_string());
            return;
        }
        "value_argument_label" => return,
        _ => {}
    }
    let declares_func = matches!(node.kind(), "function_declaration" | "protocol_function_declaration");
    let mut after_func = false;
    let mut c = node.walk();
    for (i, child) in (0u32..).zip(node.children(&mut c)) {
        let field = node.field_name_for_child(i);
        if matches!(field, Some("op" | "operation")) {
            out.insert(text(child, src).to_string());
        }
        let skip = (declares_func && after_func)
            || (node.kind() == "parameter" && child.kind() == "simple_identifier")
            || (node.kind() == "enum_entry" && child.kind() == "simple_identifier")
            || (node.kind() == "property_declaration" && child.kind() == "pattern");
        after_func = child.kind() == "func";
        if !skip {
            swift_refs(child, src, out);
        }
    }
}

/// For each word of `code`, whether it sits inside a function or initializer body. `None` when the braces cannot be
/// followed, which keeps every declaration. Words are split as `swift_scan_text` splits them.
fn swift_local_words(code: &str) -> Option<Vec<bool>> {
    // Raw strings and block comments can hold braces this does not track.
    if code.contains("#\"") || code.contains("/*") || code.contains("\"\"\"") {
        return None;
    }
    let mut bodies: Vec<bool> = Vec::new();
    let (mut out, mut word, mut header) = (Vec::new(), String::new(), false);
    let (mut quoted, mut comment, mut chars) = (false, false, code.chars().peekable());
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            out.push(bodies.last() == Some(&true));
            header |= !quoted && matches!(word.as_str(), "func" | "init" | "deinit");
            word.clear();
        }
        // Words in a trailing comment still count as words; its quotes and braces do not.
        comment = c != '\n' && (comment || (!quoted && c == '/' && chars.peek() == Some(&'/')));
        if comment {
            continue;
        }
        match c {
            // Only a quote or backslash is consumed: an escaped letter starts a word, as the word list has it.
            '\\' if quoted => {
                // An interpolation holding quotes or braces of its own is not followed.
                if chars.next_if_eq(&'(').is_some() && chars.clone().take_while(|c| *c != ')').any(|c| matches!(c, '"' | '{' | '}' | '(')) {
                    return None;
                }
                chars.next_if(|c| matches!(c, '"' | '\\'));
            }
            '"' => quoted = !quoted,
            '{' if !quoted => {
                bodies.push(header || bodies.last() == Some(&true));
                header = false;
            }
            '}' if !quoted => {
                bodies.pop()?;
                header = false;
            }
            _ => {}
        }
    }
    if !word.is_empty() {
        out.push(bodies.last() == Some(&true));
    }
    (bodies.is_empty() && !quoted).then_some(out)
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
            "class" | "struct" | "enum" | "actor" | "protocol" => {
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
