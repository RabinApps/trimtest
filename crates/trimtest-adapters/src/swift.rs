use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use trimtest_core::adapter::{join, strip_root, under_root};
use trimtest_core::map::CacheEntry;
use trimtest_core::{Adapter, Command, CoverageRun, Covered, Extracted, Index, Unit};
use trimtest_graph::{swift_suites, swift_symbols, swift_units, swift_xctest_names};

mod holders;
mod reach;

pub(crate) const SWIFT_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: true,
    backtick_strings: false,
    triple_quotes: true,
    rust_raw: false,
    zig_multiline: false,
    single_quote: SingleQuote::Char,
    keep_comment: keep_nothing,
};

/// C, Objective-C and C++ sources: comments are `//` and `/* */`, a character literal is `'x'`.
const C_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: false,
    backtick_strings: false,
    triple_quotes: false,
    rust_raw: false,
    zig_multiline: false,
    single_quote: SingleQuote::Char,
    keep_comment: keep_nothing,
};

/// Extensions of the C family a SwiftPM target can hold next to Swift (`.modulemap` is module metadata, not code).
pub(crate) const NATIVE: &[&str] = &["c", "h", "m", "mm", "cpp", "hpp", "cc", "hh", "cxx", "hxx", "modulemap"];
/// C++ family: raw string literals (`R"(..)"`) can hide a `//` or a quote, which the C scanner would misread.
const CXX: &[&str] = &["mm", "cpp", "hpp", "cc", "hh", "cxx", "hxx"];

/// Preprocessor directives end at the newline, so that newline is part of the program: `#define X 1` followed by a
/// line `foo()` is not `#define X 1 foo()`. A sentinel after every directive (continued lines `\` included) keeps
/// the line structure visible to a scanner that otherwise treats newlines as plain whitespace.
fn mark_directives(src: &str) -> String {
    let mut out = String::with_capacity(src.len() + 16);
    let mut continued = false;
    for line in src.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let directive = continued || body.trim_start().starts_with('#');
        out.push_str(line);
        continued = directive && body.ends_with('\\');
        if directive && !continued {
            if !line.ends_with('\n') {
                out.push('\n');
            }
            out.push('\u{1}');
        }
    }
    out
}

/// Fingerprint of a C-family file: comments and formatting do not count; strings, macros and line structure do.
pub(crate) fn fp_native(rel: &str, src: &str) -> String {
    if CXX.contains(&ext(rel)) && src.contains("R\"") {
        return trimtest_core::hash_str(src);
    }
    fp_clike(&mark_directives(src), &C_STYLE)
}

/// A target declared in `Package.swift`.
#[derive(Clone, Debug, Default)]
pub struct SwiftTarget {
    pub name: String,
    /// Directory relative to the package root.
    pub path: String,
    pub test: bool,
    /// An `.executableTarget`: tests run its code in a process only through the built binary.
    pub exec: bool,
    /// A `.macro` target: its uses expand to code that names nothing, so importers depend on all of it.
    pub is_macro: bool,
    pub deps: Vec<String>,
    /// The dependencies could not be read from the manifest, so this target may depend on any other.
    pub open_deps: bool,
    /// Paths (relative to the target directory) the manifest declares as `resources:`; `""` is the whole directory.
    pub resources: Vec<String>,
}

/// SwiftPM processes these without a `resources:` declaration, so they are in the bundle wherever they sit.
const AUTO_RESOURCE_DIRS: &[&str] = &["xcassets", "xcdatamodeld", "xcdatamodel", "xcmappingmodel", "lproj", "xcstrings"];
const AUTO_RESOURCE_FILES: &[&str] = &["storyboard", "xib", "strings", "stringsdict", "xcstrings", "metal", "xcprivacy"];

/// `.process("x")` / `.copy("x")` / `.embedInCode("x")` paths of a `resources:` list. A `resources:` that is not a
/// literal list of those means any file of the target may be one: `""`.
fn declared_resources(args: &str) -> Vec<String> {
    static CALL: OnceLock<Regex> = OnceLock::new();
    static LABEL: OnceLock<Regex> = OnceLock::new();
    let label = LABEL.get_or_init(|| Regex::new(r"\bresources\s*:\s*").unwrap());
    let Some(m) = label.find(args) else { return vec![] };
    let rest = &args[m.end()..];
    if !rest.starts_with('[') {
        return vec![String::new()];
    }
    let Some(close) = matching(rest, 0) else { return vec![String::new()] };
    let list = &rest[1..close];
    let call = CALL.get_or_init(|| Regex::new(r#"\.(?:process|copy|embedInCode)\s*\(\s*"([^"\\]*)"\s*[,)]"#).unwrap());
    let found: Vec<String> = call.captures_iter(list).map(|c| c[1].trim_start_matches("./").trim_matches('/').to_string()).collect();
    let calls = list.matches(".process(").count() + list.matches(".copy(").count() + list.matches(".embedInCode(").count();
    if found.len() != calls || (found.is_empty() && !list.trim().is_empty()) {
        return vec![String::new()];
    }
    found
}

/// Directories of the packages a manifest depends on by path (`.package(path:)`), repo-relative to `root`. `None`
/// entries are paths the manifest computes: they may name anything.
fn local_package_paths(text: &str) -> Vec<Option<String>> {
    static CALL: OnceLock<Regex> = OnceLock::new();
    let call = CALL.get_or_init(|| Regex::new(r"\.package\s*\(").unwrap());
    static PATH: OnceLock<Regex> = OnceLock::new();
    let path = PATH.get_or_init(|| Regex::new(r#"(?:^|,)\s*path\s*:\s*("[^"\\]*")?"#).unwrap());
    let code = blank_c_comments(text);
    let mut out = Vec::new();
    for m in call.find_iter(&code) {
        let open = m.end() - 1;
        let Some(close) = matching(&code, open) else { continue };
        let args = &code[open + 1..close];
        let Some(c) = path.captures(args) else { continue };
        out.push(c.get(1).map(|q| q.as_str().trim_matches('"').to_string()));
    }
    out
}

/// Index of the `)` / `]` matching the opener at `open`, skipping string literals.
fn matching(text: &str, open: usize) -> Option<usize> {
    let b = text.as_bytes();
    let (o, c) = match b[open] {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        _ => return None,
    };
    let (mut depth, mut i, mut in_str) = (0i32, open, false);
    while i < b.len() {
        match b[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            x if !in_str && x == o => depth += 1,
            x if !in_str && x == c => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Is a `dependencies:` value a literal list this parser reads completely? A variable, a helper call or `+ more`
/// means it may name targets that are not seen here.
fn literal_dependencies(args: &str) -> bool {
    static LABEL: OnceLock<Regex> = OnceLock::new();
    static ENTRY: OnceLock<Regex> = OnceLock::new();
    static COMMENT: OnceLock<Regex> = OnceLock::new();
    let label = LABEL.get_or_init(|| Regex::new(r"\bdependencies\s*:\s*").unwrap());
    let Some(m) = label.find(args) else { return true };
    let open = m.end();
    if !args[open..].starts_with('[') {
        return false;
    }
    let Some(close) = matching(args, open) else { return false };
    let after = args[close + 1..].trim_start();
    if !(after.is_empty() || after.starts_with(',') || after.starts_with("//")) {
        return false;
    }
    let comment = COMMENT.get_or_init(|| Regex::new(r"(?m)(^|\s)//.*$").unwrap());
    let list = comment.replace_all(&args[open + 1..close], "$1");
    let entry = ENTRY.get_or_init(|| Regex::new(r#"(?s)^(?:"[^"\\]*"|\.(?:target|product|byName)\s*\(\s*name\s*:\s*"[^"\\]*".*\))$"#).unwrap());
    let (mut depth, mut start, mut quoted) = (0i32, 0, false);
    let mut entries = Vec::new();
    for (i, c) in list.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                entries.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    entries.push(&list[start..]);
    // A call must end the entry: nothing may follow its closing parenthesis.
    let whole = |e: &str| e.starts_with('"') || e.find('(').and_then(|open| matching(e, open)) == Some(e.len() - 1);
    entries.iter().map(|e| e.trim()).all(|e| e.is_empty() || (entry.is_match(e) && whole(e)))
}

/// The names in a list of plain string literals, `"A", "B"`; anything else (a variable, an escape, an interpolation,
/// a trailing comma) is not read, so `None`.
fn literal_names(args: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for part in args.split(',') {
        let inner = part.trim().strip_prefix('"')?.strip_suffix('"')?;
        if inner.is_empty() || inner.contains(['\\', '"', '(']) {
            return None;
        }
        out.push(inner.to_string());
    }
    Some(out)
}

/// The target a receiver `package.targets[N]` names, read from the one literal `targets:` list when its count is exact:
/// no `#if` anywhere, no comments, and every entry a whole plain declaration. Otherwise `None`, and the edit opens everything.
fn target_at_index(text: &str, receiver: &str) -> Option<String> {
    static POSITION: OnceLock<Regex> = OnceLock::new();
    static CONDITIONAL: OnceLock<Regex> = OnceLock::new();
    static LABEL: OnceLock<Regex> = OnceLock::new();
    static DECL: OnceLock<Regex> = OnceLock::new();
    let position = POSITION.get_or_init(|| Regex::new(r"(?:^|[^\w.])package\s*\.\s*targets\s*\[\s*(\d+)\s*\]$").unwrap());
    let n: usize = position.captures(receiver)?[1].parse().ok()?;
    if CONDITIONAL.get_or_init(|| Regex::new(r"(?m)^[ \t]*#if\b").unwrap()).is_match(text) || text.contains("//") || text.contains("/*") {
        return None;
    }
    // Any change to the list itself, or to one of its positions, moves the declarations the count reads.
    static CHANGED: OnceLock<Regex> = OnceLock::new();
    let changed = CHANGED.get_or_init(|| {
        Regex::new(r"\btargets\s*(?:\[[^\]\n]*\]\s*)?(?:\+=|=[^=]|\.\s*(?:insert|append|remove\w*|sort\w*|reverse\w*|swap\w*|replace\w*|pop\w*|move\w*|shuffle\w*|modify)\b)").unwrap()
    });
    if changed.is_match(text) {
        return None;
    }
    let labels: Vec<_> = LABEL.get_or_init(|| Regex::new(r"\btargets\s*:").unwrap()).find_iter(text).collect();
    let [label] = labels.as_slice() else { return None };
    let after = text[label.end()..].trim_start();
    if !after.starts_with('[') {
        return None;
    }
    let open = text.len() - after.len();
    let close = matching(text, open)?;
    let body = &text[open + 1..close];
    // Split the list at its top-level commas, as `literal_dependencies` does.
    let (mut depth, mut start, mut quoted) = (0i32, 0, false);
    let mut entries: Vec<&str> = Vec::new();
    for (i, c) in body.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                entries.push(body[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    entries.push(body[start..].trim());
    // A trailing comma leaves one empty entry; any other empty entry is not a declaration and fails below.
    if entries.last() == Some(&"") {
        entries.pop();
    }
    let decl = DECL.get_or_init(|| Regex::new(r#"^\.(?:target|executableTarget|testTarget|macro|plugin|systemLibrary)\s*\(\s*name\s*:\s*"([^"\\]+)"\s*(?:,|\))"#).unwrap());
    // Every entry must be one whole declaration, or the position of each cannot be trusted.
    let whole = |e: &str| e.find('(').and_then(|o| matching(e, o)) == Some(e.len() - 1);
    if !entries.iter().all(|e| decl.is_match(e) && whole(e)) {
        return None;
    }
    let name = decl.captures(entries.get(n)?)?[1].to_string();
    Some(name)
}

/// Why `parse_package` opens every target: one note per manifest construct that does so, naming its line in
/// `Package.swift`. It runs the same tests as `parse_package` (which it does not call, and which keeps its result),
/// so the two must be changed together.
pub fn visibility_notes(text: &str) -> Vec<String> {
    let line_of = |at: usize| text[..at].matches('\n').count() + 1;
    // The statement's text from the start of its line, which names the receiver of an edit.
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut out = Vec::new();
    let edit = Regex::new(r"\.dependencies\s*(?:\[[^\]\n]*\]\s*)?(?:\.\s*(?:append|insert)|\+=|=[^=])").unwrap();
    for e in edit.find_iter(text) {
        let shown = text[line_start(e.start())..e.start()].trim().trim_end_matches(['?', '!']).trim();
        match classify_edit(text, e.start(), e.end(), e.as_str()) {
            EditEffect::Package | EditEffect::Known(..) => {}
            EditEffect::Named(name) => out.push(format!("Package.swift:{}: a dependency edit on `{shown}` opens target `{name}`, which may then reach any target", line_of(e.start()))),
            EditEffect::Any => out.push(format!("Package.swift:{}: a dependency edit on `{shown}` that is not traced to one named target opens every target", line_of(e.start()))),
        }
    }
    if let Some(at) = opaque_target_list(text) {
        let shown = text[line_start(at)..].lines().next().unwrap_or("").trim();
        out.push(format!(
            "Package.swift:{}: `{shown}` declares or adds a target that is not a literal `.target(name:)` declaration, so the targets it names are not known; opens every target",
            line_of(at)
        ));
    }
    let assign = Regex::new(r"\.(?:path|name)\s*(?:=[^=]|\+=)").unwrap();
    for a in assign.find_iter(text) {
        let shown = text[line_start(a.start())..].lines().next().unwrap_or("").trim();
        out.push(format!("Package.swift:{}: `{shown}` sets a target's path or name after it is declared, so its files are not known; opens every target", line_of(a.start())));
    }
    let kind = Regex::new(r"\.(target|executableTarget|testTarget|macro|plugin|systemLibrary)\s*\(").unwrap();
    let name_re = Regex::new(r#"^\s*name\s*:\s*"([^"\\]+)"\s*(?:,|$)"#).unwrap();
    let path_re = Regex::new(r#"\bpath\s*:\s*"([^"]+)""#).unwrap();
    let path_label = Regex::new(r"\bpath\s*:").unwrap();
    let literal_path = Regex::new(r#"\bpath\s*:\s*"[^"\\]*"\s*(?:,|$)"#).unwrap();
    for m in kind.captures_iter(text) {
        let whole = m.get(0).unwrap();
        let at = whole.start();
        let open = whole.end() - 1;
        let Some(close) = matching(text, open) else { continue };
        let args = &text[open + 1..close];
        let Some(name) = name_re.captures(&blank_c_comments(args)).map(|c| c[1].to_string()) else {
            out.push(format!("Package.swift:{}: a `.{}` declaration whose name is not a string literal opens every target", line_of(at), &m[1]));
            continue;
        };
        if path_label.find_iter(args).count() != literal_path.find_iter(args).count() {
            out.push(format!("Package.swift:{}: target `{name}` has a computed `path:`, so its files are not known; opens every target", line_of(at)));
        }
        let path = path_re
            .captures(args)
            .map(|c| c[1].trim_start_matches("./").trim_matches('/').to_string())
            .unwrap_or_else(|| format!("{}/{}", if &m[1] == "testTarget" { "Tests" } else { "Sources" }, name));
        if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            out.push(format!("Package.swift:{}: target `{name}` has path `{path}` with a `.`, `..` or empty part, which no file path matches; opens every target", line_of(at)));
        }
    }
    out
}

/// What one dependency edit does to visibility. `parse_package` and `visibility_notes` both use it, so a note always
/// says what the parse did.
enum EditEffect {
    /// The package's own dependencies (`package.dependencies`), which are not a target's.
    Package,
    /// A literal list of names added to the target `.0`: those edges are known exactly.
    Known(String, Vec<String>),
    /// An edit of the target `.0` that may connect it to anything.
    Named(String),
    /// An edit that cannot be traced to one target.
    Any,
}

/// Does the statement end here? Only then is a literal list the whole of what an edit adds: `["B"] + shared` is not.
fn ends_statement(rest: &str) -> bool {
    let t = rest.trim_start_matches([' ', '\t']);
    t.is_empty() || t.starts_with(['\n', '\r', ';', '}']) || t.starts_with("//")
}

/// Is the argument at `at` inside a product (`.executable(...)`, `.library(...)`, `.plugin(...)`), whose `targets:` names
/// existing targets rather than declaring any?
fn in_product(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    let (mut depth, mut i) = (0i32, at);
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' => depth += 1,
            b'(' if depth == 0 => {
                let head = text[..i].trim_end();
                let word: String = head.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
                return matches!(word.as_str(), "executable" | "library" | "plugin" | "product");
            }
            b'(' => depth -= 1,
            _ => {}
        }
    }
    false
}

/// Is some target list (`targets: [...]`, `package.targets += [...]`, `.append(...)`, `.insert(...)`) given an entry
/// that is not a whole literal declaration? Then the names it declares are not all read, so every target is open.
fn opaque_target_list(text: &str) -> Option<usize> {
    static LIST: OnceLock<Regex> = OnceLock::new();
    static DECL: OnceLock<Regex> = OnceLock::new();
    let decl = DECL.get_or_init(|| Regex::new(r#"^\.(?:target|executableTarget|testTarget|macro|plugin|systemLibrary)\s*\(\s*name\s*:\s*"([^"\\]+)"\s*(?:,|\))"#).unwrap());
    let whole = |e: &str| e.find('(').and_then(|o| matching(e, o)) == Some(e.len() - 1);
    static DIRECTIVE: OnceLock<Regex> = OnceLock::new();
    let directive = DIRECTIVE.get_or_init(|| Regex::new(r"(?m)^[ \t]*#(?:if|elseif|else|endif)\b[^\n]*").unwrap());
    let literal = |body: &str| {
        // Comments and `#if` lines are not entries: the branches are read as one list (see `parse_package`).
        let body = directive.replace_all(&blank_c_comments(body), "").into_owned();
        let mut entries: Vec<&str> = Vec::new();
        let (mut depth, mut start, mut quoted) = (0i32, 0, false);
        for (i, c) in body.char_indices() {
            match c {
                '"' => quoted = !quoted,
                '(' | '[' if !quoted => depth += 1,
                ')' | ']' if !quoted => depth -= 1,
                ',' if !quoted && depth == 0 => {
                    entries.push(body[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        entries.push(body[start..].trim());
        if entries.last() == Some(&"") {
            entries.pop();
        }
        entries.iter().all(|e| decl.is_match(e) && whole(e))
    };
    let list = LIST.get_or_init(|| Regex::new(r"\btargets\s*(?::\s*\[|\+=\s*\[|\.\s*(?:append|insert)\s*\()").unwrap());
    list.find_iter(text)
        .filter(|m| !in_product(text, m.start()))
        .find(|m| {
            let open = m.end() - 1;
            match matching(text, open) {
                Some(close) => !literal(&text[open + 1..close]),
                None => true,
            }
        })
        .map(|m| m.start())
}

fn classify_edit(text: &str, at: usize, end: usize, op: &str) -> EditEffect {
    let package_receiver = Regex::new(r"(?:^|[^\w.])package$").unwrap();
    let looked_up = Regex::new(r#"\.\s*targets\s*\.\s*first\s*(?:\{\s*\$0\.name\s*==\s*"([^"\\]+)"\s*\}|\(\s*where\s*:\s*\{\s*\$0\.name\s*==\s*"([^"\\]+)"\s*\}\s*\))$"#).unwrap();
    let receiver = text[..at].trim_end().trim_end_matches(['?', '!']).trim_end();
    if package_receiver.is_match(receiver) {
        return EditEffect::Package;
    }
    // An indexed edit, `t.dependencies[0] = "X"` or `package.targets[1].dependencies += [...]`, opens the target it
    // names and is never a literal add: it is not traced to a known edge.
    let positional = target_at_index(text, receiver);
    let indexed = op.contains('[') || positional.is_some();
    let name = looked_up.captures(receiver).and_then(|c| c.get(1).or(c.get(2))).map(|m| m.as_str().to_string()).or(positional);
    // `.append(...)` of a literal list, or `+= [...]`, adds exactly those names.
    let rest = text[end..].trim_start();
    let known = if indexed {
        None
    } else if op.ends_with("append") {
        rest.strip_prefix('(').and_then(|r| r.find(')').and_then(|i| ends_statement(&r[i + 1..]).then(|| literal_names(&r[..i])).flatten()))
    } else if op.ends_with("+=") {
        rest.strip_prefix('[').and_then(|r| r.find(']').and_then(|i| ends_statement(&r[i + 1..]).then(|| literal_names(&r[..i])).flatten()))
    } else {
        None
    };
    match (name, known) {
        (Some(name), Some(names)) => EditEffect::Known(name, names),
        (Some(name), None) => EditEffect::Named(name),
        (None, _) => EditEffect::Any,
    }
}

/// Targets, their directories (default `Sources/<name>`, `Tests/<name>`) and dependencies.
pub fn parse_package(text: &str) -> Vec<SwiftTarget> {
    let kind = Regex::new(r"\.(target|executableTarget|testTarget|macro|plugin|systemLibrary)\s*\(").unwrap();
    // The target's own name is its first argument; a `name:` further in belongs to a dependency or a product.
    let name_re = Regex::new(r#"^\s*name\s*:\s*"([^"\\]+)"\s*(?:,|$)"#).unwrap();
    let path_re = Regex::new(r#"\bpath\s*:\s*"([^"]+)""#).unwrap();
    let str_re = Regex::new(r#""([^"]+)""#).unwrap();
    let path_label = Regex::new(r"\bpath\s*:").unwrap();
    let literal_path = Regex::new(r#"\bpath\s*:\s*"[^"\\]*"\s*(?:,|$)"#).unwrap();
    let mut by_name: BTreeMap<String, SwiftTarget> = BTreeMap::new();
    // A dependency added after the fact can connect any two targets, unless its receiver is the package itself
    // (`package.dependencies`, which is not a target's) or a target named by a literal lookup, which opens only that one.
    // An indexed edit, `t.dependencies[0] = "X"`, is an edit of the same kind.
    let edit = Regex::new(r"\.dependencies\s*(?:\[[^\]\n]*\]\s*)?(?:\.\s*(?:append|insert)|\+=|=[^=])").unwrap();
    // A target list given an entry that is not a literal declaration declares targets this reading cannot see.
    let mut all_open = opaque_target_list(text).is_some();
    let mut named_open: BTreeSet<String> = BTreeSet::new();
    let mut named_added: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in edit.find_iter(text) {
        match classify_edit(text, e.start(), e.end(), e.as_str()) {
            EditEffect::Package => {}
            EditEffect::Known(name, names) => named_added.entry(name).or_default().extend(names),
            EditEffect::Named(name) => {
                named_open.insert(name);
            }
            EditEffect::Any => all_open = true,
        }
    }
    // So can a path or name set on a target after it is declared.
    all_open |= Regex::new(r"\.(?:path|name)\s*(?:=[^=]|\+=)").unwrap().is_match(text);
    // Under `#if` a target may be declared once per branch, each somewhere else: every place is kept.
    let conditional = Regex::new(r"(?m)^[ \t]*#if\b").unwrap().is_match(text);
    let mut declared: Vec<SwiftTarget> = Vec::new();
    for m in kind.captures_iter(text) {
        let whole = m.get(0).unwrap();
        let open = whole.end() - 1;
        let Some(close) = matching(text, open) else { continue };
        let args = &text[open + 1..close];
        // A comment may come before the name: `.testTarget(/* tests */ name: "T")`.
        let Some(name) = name_re.captures(&blank_c_comments(args)).map(|c| c[1].to_string()) else {
            all_open = true;
            continue;
        };
        // A computed path leaves that target's files unknown, and with them what is outside every target.
        all_open |= path_label.find_iter(args).count() != literal_path.find_iter(args).count();
        let is_test = &m[1] == "testTarget";
        let path = path_re.captures(args).map(|c| c[1].trim_start_matches("./").trim_matches('/').to_string()).unwrap_or_else(|| format!("{}/{}", if is_test { "Tests" } else { "Sources" }, name));
        // The package root, `.` and `..` cannot be matched against file paths, so such a layout is not complete.
        all_open |= path.split('/').any(|part| matches!(part, "" | "." | ".."));
        let mut deps = Vec::new();
        if let Some(di) = args.find("dependencies") {
            if let Some(rel_open) = args[di..].find('[') {
                let open_idx = di + rel_open;
                if let Some(end) = matching(args, open_idx) {
                    deps.extend(str_re.captures_iter(&args[open_idx..end]).map(|c| c[1].to_string()));
                }
            }
        }
        let t = SwiftTarget {
            name: name.clone(),
            path,
            test: is_test,
            exec: &m[1] == "executableTarget",
            is_macro: &m[1] == "macro",
            deps: deps.clone(),
            open_deps: !literal_dependencies(args),
            resources: declared_resources(args),
        };
        if conditional {
            declared.push(t.clone());
        }
        // `.target(name: "Foo")` inside a `dependencies:` list repeats a name without a body: keep the
        // declaration that carries the most information.
        let open_deps = t.open_deps || by_name.get(&name).is_some_and(|old| old.open_deps);
        match by_name.get(&name) {
            Some(old) if !old.deps.is_empty() || old.path != format!("Sources/{name}") => {}
            _ => {
                by_name.insert(name.clone(), t);
            }
        }
        if let Some(kept) = by_name.get_mut(&name) {
            kept.open_deps = open_deps;
        }
    }
    let mut out: Vec<SwiftTarget> = by_name.into_values().collect();
    // The same declaration in two branches is one target: its edges are those of both.
    for t in declared {
        match out.iter_mut().find(|o| o.name == t.name && o.path == t.path) {
            Some(o) => {
                let new: Vec<String> = t.deps.into_iter().filter(|d| !o.deps.contains(d)).collect();
                o.deps.extend(new);
                o.open_deps |= t.open_deps;
            }
            None => out.push(t),
        }
    }
    // `.target(name:)` in a dependency list reads as a plain target: it must not hide what the declaration says.
    let named = |flag: fn(&SwiftTarget) -> bool| -> BTreeSet<String> {
        let kinds = kind.captures_iter(text).filter_map(|m| {
            let open = m.get(0)?.end() - 1;
            let name = name_re.captures(&blank_c_comments(&text[open + 1..matching(text, open)?]))?[1].to_string();
            Some((name, m[1].to_string()))
        });
        kinds
            .filter(|(name, k)| {
                flag(&SwiftTarget {
                    name: name.clone(),
                    path: String::new(),
                    test: k == "testTarget",
                    exec: k == "executableTarget",
                    is_macro: k == "macro",
                    deps: Vec::new(),
                    open_deps: false,
                    resources: Vec::new(),
                })
            })
            .map(|(name, _)| name)
            .collect()
    };
    let (tests, execs, macros) = (named(|t| t.test), named(|t| t.exec), named(|t| t.is_macro));
    out.into_iter()
        .map(|t| SwiftTarget {
            deps: t.deps.iter().chain(named_added.get(&t.name).into_iter().flatten()).cloned().collect(),
            test: t.test || tests.contains(&t.name),
            exec: t.exec || execs.contains(&t.name),
            is_macro: t.is_macro || macros.contains(&t.name),
            open_deps: t.open_deps || all_open || named_open.contains(&t.name),
            ..t
        })
        .collect()
}

/// The c99 module name SwiftPM gives a target: `Feature-Tests` is `Feature_Tests`.
/// `Package@swift-5.9.swift`: a manifest SwiftPM picks for a newer toolchain, not a source file.
fn is_versioned_manifest(name: &str) -> bool {
    name.starts_with("Package@swift-") && name.ends_with(".swift")
}

fn module_name(target: &str) -> String {
    let mut s: String = target.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        s.insert(0, '_');
    }
    s
}

/// The most characters one filtered command carries, runner included. Windows stops at 32,767.
const MAX_COMMAND_CHARS: usize = 30_000;

/// An argument's length on a Windows command line, at worst: a space, two quotes and every `"` or `\` escaped.
fn quoted_len(arg: &str) -> usize {
    arg.len() + arg.matches(['"', '\\']).count() + 3
}

/// How long building the test bundles may take. The per-measurement timeout does not cover it.
const BUILD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The output of a command that succeeded before `limit`.
fn succeed_within(argv: &[&str], dir: &Path, limit: Duration) -> Option<std::process::Output> {
    let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    trimtest_core::proc::output_with_timeout(&mut trimtest_core::proc::command(&argv, dir), limit).ok().filter(|o| o.status.success())
}

pub struct Swift {
    pub root: String,
    pub abs: PathBuf,
    pub targets: Vec<SwiftTarget>,
    /// Why visibility is open for the whole package, from `visibility_notes`, read at discovery.
    pub notes: Vec<String>,
    /// The command filters are appended to: `swift test`, or `[runner] swift`.
    pub test_cmd: Vec<String>,
    /// Where the coverage-instrumented test bundles are, once built; `None` when they cannot be launched directly.
    pub bundles: OnceLock<Option<PathBuf>>,
    pub complete: OnceLock<bool>,
    /// Directories (relative to the root) that hold their own `Package.swift`, as the files under them are asked about.
    pub manifests: Mutex<BTreeMap<String, bool>>,
    /// Directories of the packages the root manifest builds from a path; `None` when it computes one.
    pub linked: OnceLock<Option<Vec<String>>>,
}

/// How code says where a package's build output is, or has SwiftPM run it. A process cannot run a freshly built
/// test bundle or executable without one of these, short of a path handed in from outside the repository.
fn build_output() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(concat!(
            "(?m)",
            r#"\bBundle\s*\(\s*for\s*:|\bBundle\.all(?:Bundles|Frameworks)\b|\bBundle\.(?:main|module)\.(?:bundle|executable)(?:URL|Path)\b"#,
            r#"|\bproductsDirectory\b|\bBUILT_PRODUCTS_DIR\b|--show-bin-path"#,
            // `.build` in a relative or interpolated path: a hard-coded absolute one is not this checkout.
            r#"|(?:^|[\s=])\.build/|["'](?:[^/"'\s][^"'\n]*)?/?\.build\b|\bswift["']?(?:\s*,\s*["']|\s+)(?:run|build)\b|bin/swift["']"#,
            // The running test binary's own path, which leads to what was built beside it: element 0 of the arguments, or the
            // whole array handed on. Reading a flag (`.contains`) is not that.
            r#"|\b(?:CommandLine|[pP]rocessInfo(?:\(\))?)\.arguments\b\s*(?:\[0\]|\.first\b|[),;}]|$)"#,
            r#"|\bprocessInfo\]\s*arguments\b|\bCommandLine\.unsafeArgv\b|\b_NSGetExecutablePath\b|/proc/self/exe\b"#,
            r#"|\bprocessInfo\.environment\[\s*"[A-Z0-9_]*(?:BIN|BINARY|EXECUTABLE)[A-Z0-9_]*"\s*\]"#,
        ))
        .unwrap()
    })
}

/// Does `text` look for build output? Advice in a message, such as a skip reason ending in `(swift build)`, names the
/// command without running it, so it is left out (issue #106).
fn looks_for_build_output(text: &str) -> bool {
    static ADVICE: OnceLock<Regex> = OnceLock::new();
    let advice = ADVICE.get_or_init(|| Regex::new(r"\(\s*swift\s+(?:build|run)\s*\)").unwrap());
    build_output().is_match(&advice.replace_all(text, ""))
}

/// Objective-C test methods: `- (void)testSomething`, in any spacing.
pub(crate) fn objc_test_method() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?m)^\s*-\s*\(\s*void\s*\)\s*test\w*").unwrap())
}

/// A direct `XCTestCase` subclass whose name says it is a test (a base class is not).
pub(crate) fn objc_named_test_case() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"@interface\s+\w*Tests?\s*:\s*XCTestCase\b").unwrap())
}

/// The classes an Objective-C file implements (categories, `@implementation Foo (Bar)`, are not classes).
pub(crate) fn objc_classes(src: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"(?m)^\s*@implementation\s+(\w+)\s*(?:\{|$|//|/\*)").unwrap());
    r.captures_iter(src).map(|c| c[1].to_string()).collect()
}

/// `src` with every comment turned into whitespace (a line comment keeps its newline), strings and characters kept
/// whole: the preprocessor does the same, so `@implementation /* note */ Worker` is the class `Worker`.
pub(crate) fn blank_c_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let (mut i, mut start) = (0, 0);
    while i < b.len() {
        match b[i] {
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q && b[i] != b'\n' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(b.len());
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                out.push_str(&src[start..i]);
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                start = i;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                out.push_str(&src[start..i]);
                out.push(' ');
                i = src[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2);
                start = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&src[start.min(b.len())..]);
    out
}

/// What a literal runtime lookup may find a C-family file by. `rt:X` is a class it implements, extends with a category
/// or names with `objc_runtime_name`; `rt:*` is a name that cannot be read, so any lookup may mean it. A macro may
/// spell a class name (`rtname:X` is that class if some file provides `macro:X`) or write whole classes (`rtmaker:`).
fn objc_runtime_names(src: &str) -> BTreeSet<String> {
    // Read the text as written and as the preprocessor sees it (lines spliced, comments gone). A scanner slip, such
    // as a C++ raw string or an unterminated comment, can only add names this way, never hide one.
    let mut out = objc_runtime_names_in(src);
    out.extend(objc_runtime_names_in(&blank_c_comments(&src.replace("\\\r\n", "").replace("\\\n", ""))));
    out
}

fn objc_runtime_names_in(src: &str) -> BTreeSet<String> {
    static IMPL: OnceLock<Regex> = OnceLock::new();
    static ALIAS: OnceLock<Regex> = OnceLock::new();
    static DEFINE: OnceLock<Regex> = OnceLock::new();
    let implementation = IMPL.get_or_init(|| Regex::new(r"@implementation\s+(\w+)").unwrap());
    let alias = ALIAS.get_or_init(|| Regex::new(r#"\bobjc_runtime_name\s*\(\s*(?:"([^"\\]*)"\s*\))?"#).unwrap());
    let define = DEFINE.get_or_init(|| Regex::new(r"(?m)^[ \t]*#[ \t]*define[ \t]+(\w+)((?:.*\\\r?\n)*.*)").unwrap());
    let mut out = BTreeSet::from(["native:".to_string()]);
    for c in define.captures_iter(src) {
        out.insert(format!("macro:{}", &c[1]));
        if c[2].contains("@implementation") || c[2].contains("objc_runtime_name") {
            out.insert("rtmaker:".into());
        }
    }
    // Definitions are not uses.
    let code = define.replace_all(src, "");
    for c in implementation.captures_iter(&code) {
        let name = &c[1];
        out.insert(format!("rt:{name}"));
        out.insert(format!("rtname:{name}"));
        // Any class name may come from a build setting (`-DWorkerImpl=Worker`, an xcconfig), which no source file
        // shows, so a class implementation answers every literal lookup.
        out.insert("rt:*".into());
    }
    for c in alias.captures_iter(&code) {
        // A lookup keeps the part after the last dot, and so does this.
        let name = c.get(1).and_then(|m| m.as_str().rsplit('.').next());
        out.insert(format!("rt:{}", name.unwrap_or("*")));
    }
    out
}

/// Import specs of a C-family file: `mod:<Module>` for `@import M;` and `<M/Header.h>`, `hdr:<path>` for a header named
/// by path (resolved against the including file and, by suffix, every header the package owns). The Swift-generated
/// `<M>-Swift.h` is the module `M`.
pub(crate) fn native_imports(src: &str) -> BTreeSet<String> {
    static INC: OnceLock<Regex> = OnceLock::new();
    static AT: OnceLock<Regex> = OnceLock::new();
    let inc = INC.get_or_init(|| Regex::new(r#"(?m)^[ \t]*#[ \t]*(?:import|include|include_next)[ \t]+(?:<([^>\n]+)>|"([^"\n]+)")"#).unwrap());
    let at = AT.get_or_init(|| Regex::new(r"(?m)^[ \t]*@import[ \t]+([A-Za-z_]\w*)").unwrap());
    let mut out = BTreeSet::new();
    for c in inc.captures_iter(src) {
        let angle = c.get(1).is_some();
        let path = c.get(1).or(c.get(2)).map(|m| m.as_str().trim()).unwrap_or("");
        if let Some(stem) = path.rsplit('/').next().and_then(|n| n.strip_suffix("-Swift.h")) {
            out.insert(format!("mod:{stem}"));
        }
        if angle {
            if let Some((module, _)) = path.split_once('/') {
                out.insert(format!("mod:{module}"));
            }
        }
        out.insert(format!("hdr:{path}"));
    }
    out.extend(at.captures_iter(src).map(|c| format!("mod:{}", &c[1])));
    out
}

/// Modules a Swift file imports (`mod:<Module>`), plus the target-wide `self:` visibility inside a SwiftPM target.
/// `@testable`, `@_exported`, `@preconcurrency`, `public`/`package` access modifiers and `import struct Foo.Bar` forms count.
pub(crate) fn swift_imports(src: &str) -> BTreeSet<String> {
    static IMP: OnceLock<Regex> = OnceLock::new();
    static MACRO: OnceLock<Regex> = OnceLock::new();
    let imp = IMP.get_or_init(|| Regex::new(r"(?m)^[ \t]*(?:@\w+(?:\([^)]*\))?[ \t]+)*(?:(?:public|internal|package|private|fileprivate)[ \t]+)?import[ \t]+(?:(?:class|struct|enum|protocol|typealias|func|var|let)[ \t]+)?([A-Za-z_]\w*)").unwrap());
    let mac = MACRO.get_or_init(|| Regex::new(r#"#externalMacro\(\s*module:\s*"([^"]+)""#).unwrap());
    let mut imports: BTreeSet<String> = imp.captures_iter(src).map(|c| format!("mod:{}", &c[1])).collect();
    imports.extend(mac.captures_iter(src).map(|c| format!("mod:{}", &c[1])));
    // Everything inside a SwiftPM target sees the rest of the target without imports.
    imports.insert("self:".into());
    imports
}

/// Does a Swift file declare XCTest or Swift Testing tests?
pub(crate) fn swift_is_test(src: &str) -> bool {
    static TEST: OnceLock<Regex> = OnceLock::new();
    TEST.get_or_init(|| Regex::new(r"XCTestCase|@Test\b|@Suite\b|import\s+Testing").unwrap()).is_match(src)
}

/// What `--filter` / `-only-testing` name the tests of a Swift file by; empty means the whole target.
pub(crate) fn swift_types(src: &str) -> Vec<String> {
    swift_suites(src).unwrap_or_default()
}

/// Files a `#import "path.h"` / `<Module/path.h>` may name: relative to the including file first, then any owned file
/// that ends in the written path (how a dependency's public headers are found).
pub(crate) fn resolve_header(from: &str, path: &str, idx: &Index) -> Vec<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    if let Some(p) = trimtest_core::adapter::normalize(&join(trimtest_core::adapter::parent(from), path)) {
        if idx.has(&p) {
            out.insert(p);
        }
    }
    let tail = format!("/{}", path.trim_start_matches("./"));
    out.extend(idx.files.iter().filter(|f| f.ends_with(&tail) || f.as_str() == path).cloned());
    out.into_iter().collect()
}

impl Swift {
    /// The declared target containing a file.
    fn target_of(&self, rel: &str) -> Option<&SwiftTarget> {
        let r = strip_root(&self.root, rel);
        self.targets.iter().filter(|t| r.starts_with(&format!("{}/", t.path))).max_by_key(|t| t.path.len())
    }

    /// Is the file part of the tests: in a test target, or in a helper that only tests use, directly or through
    /// other such helpers?
    fn in_tests(&self, rel: &str) -> bool {
        let Some(target) = self.target_of(rel) else { return matches!(self.target_info(rel), Some((_, _, true))) };
        let mut tests: BTreeSet<&str> = self.targets.iter().filter(|t| t.test).map(|t| t.name.as_str()).collect();
        loop {
            let found: Vec<&str> = self
                .targets
                .iter()
                .filter(|t| !t.exec && !tests.contains(t.name.as_str()))
                .filter(|t| {
                    let mut users = self.targets.iter().filter(|u| u.deps.contains(&t.name)).peekable();
                    users.peek().is_some() && users.all(|u| tests.contains(u.name.as_str()))
                })
                .map(|t| t.name.as_str())
                .collect();
            if found.is_empty() {
                return tests.contains(target.name.as_str());
            }
            tests.extend(found);
        }
    }

    /// Is the file a resource of the target holding it: processed without a declaration (asset catalogs, strings,
    /// Core Data models, storyboards) or named by the target's `resources:`?
    fn is_resource(&self, rel: &str) -> bool {
        let Some(t) = self.target_of(rel) else { return false };
        let inside = strip_root(&self.root, rel).strip_prefix(&format!("{}/", t.path)).unwrap_or("");
        let parts: Vec<&str> = inside.split('/').collect();
        if parts.iter().any(|p| p.rsplit_once('.').is_some_and(|(_, e)| AUTO_RESOURCE_DIRS.contains(&e))) || AUTO_RESOURCE_FILES.contains(&ext(inside)) {
            return true;
        }
        t.resources.iter().any(|r| r.is_empty() || inside == r || inside.starts_with(&format!("{r}/")))
    }

    /// Does `src` name a script in the package that itself looks for build output (`swift run`, `.build/`)?
    fn names_launch_script(&self, src: &str) -> bool {
        static NAME: OnceLock<Regex> = OnceLock::new();
        let name = NAME.get_or_init(|| Regex::new(r#""([^"\\\n]*\.(?:sh|bash|zsh|py|rb))""#).unwrap());
        name.captures_iter(src).any(|c| {
            let script = c[1].trim_start_matches('/');
            [script.to_string(), format!("scripts/{script}")].iter().any(|p| std::fs::read_to_string(self.abs.join(p)).is_ok_and(|text| looks_for_build_output(&text)))
        })
    }

    /// (directory repo-relative, target name, is test target) of the target containing a file. With
    /// no parsable `Package.swift` the default `Sources/<t>` / `Tests/<t>` layout is assumed.
    fn target_info(&self, rel: &str) -> Option<(String, String, bool)> {
        let r = strip_root(&self.root, rel);
        if !self.targets.is_empty() {
            return self.target_of(rel).map(|t| (join(&self.root, &t.path), t.name.clone(), t.test));
        }
        let mut it = r.split('/');
        let (kind, test) = match it.next()? {
            "Sources" => ("Sources", false),
            "Tests" => ("Tests", true),
            _ => return None,
        };
        let target = it.next()?;
        if !r[kind.len() + 1 + target.len()..].starts_with('/') {
            return None;
        }
        Some((join(&self.root, &format!("{kind}/{target}")), target.to_string(), test))
    }

    /// `--filter Target.Type` arguments selecting the XCTest classes and Swift Testing suites declared in `tests`.
    /// A file with no recognisable type selects its whole target, which is more than needed and so still sound.
    fn filter_args(&self, tests: &[String]) -> Vec<String> {
        let mut filters: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for t in tests {
            let Some((_, target, _)) = self.target_info(t) else { continue };
            let src = std::fs::read_to_string(self.abs.join(strip_root(&self.root, t))).unwrap_or_default();
            let names: Vec<String> = if matches!(ext(t), "m" | "mm") { objc_classes(&src) } else { swift_types(&src) };
            let e = filters.entry(target).or_default();
            if names.is_empty() {
                e.insert(String::new());
            } else {
                e.extend(names);
            }
        }
        let mut argv = Vec::new();
        for (target, names) in filters {
            // SwiftPM matches the compiled module's name, in which every non-identifier character is `_`.
            let target = module_name(&target);
            for n in names {
                argv.push("--filter".into());
                argv.push(if n.is_empty() { format!("{target}.") } else { format!("{target}.{n}") });
            }
        }
        argv
    }

    /// Can code in `from` use a declaration of `to`? Only its own target and the targets that one depends on, directly
    /// or not. A file outside every known target, or unreadable dependencies, rule nothing out.
    fn visible(&self, from: &str, to: &str) -> bool {
        let (f, t) = (self.target_info(from), self.target_info(to));
        // A script beside the package is compiled into no target, so nothing can name what is in it, or it in them.
        // Only when the manifest was read in full: otherwise the file may belong to a target it did not show.
        if from != to && (f.is_none() || t.is_none()) && self.complete() {
            return false;
        }
        // Two packages that do not build each other share no names.
        if from != to && self.separate_package(from) != self.separate_package(to) {
            return false;
        }
        let (Some((_, from_target, from_test)), Some((_, to_target, to_test))) = (f, t) else { return true };
        if from_target == to_target || self.targets.is_empty() {
            return true;
        }
        if self.test_code_unreachable(from, to, from_test, to_test) {
            return false;
        }
        let (from, to) = (from_target, to_target);
        let mut seen = BTreeSet::new();
        let mut queue = vec![from.as_str()];
        while let Some(name) = queue.pop() {
            // A name declared more than once (once per `#if` branch, say) has every declaration's edges.
            let declared: Vec<&SwiftTarget> = self.targets.iter().filter(|t| t.name == name).collect();
            if declared.iter().any(|t| t.open_deps || t.deps.contains(&to)) {
                return true;
            }
            queue.extend(declared.iter().flat_map(|t| t.deps.iter().map(String::as_str)).filter(|d| seen.insert(*d)));
        }
        false
    }

    /// Can code of a non-test target never name a test target's file? SwiftPM never lets a non-test target depend on a
    /// test target. Only when each file is under exactly one declared target path: where they overlap, the file may
    /// belong to either, so nothing is ruled out.
    fn test_code_unreachable(&self, from: &str, to: &str, from_test: bool, to_test: bool) -> bool {
        let owners = |rel: &str| {
            let r = strip_root(&self.root, rel);
            self.targets.iter().filter(|t| r.starts_with(&format!("{}/", t.path))).count()
        };
        !from_test && to_test && owners(from) == 1 && owners(to) == 1
    }

    /// Can a literal runtime lookup in `from` reach the class in `to`? Not when `to` is a test target's file and `from`
    /// is not. Code under `Tests/` is exempt, since test support may look up a test class while a test runs.
    fn runtime_cannot_reach(&self, from: &str, to: &str) -> bool {
        let (Some((_, _, from_test)), Some((_, _, to_test))) = (self.target_info(from), self.target_info(to)) else { return false };
        !strip_root(&self.root, from).starts_with("Tests/") && self.test_code_unreachable(from, to, from_test, to_test)
    }

    /// The nested package a file belongs to when that package is not part of this one: its nearest ancestor directory
    /// (below the root) holding a `Package.swift`, unless the root manifest builds a package from that path. Its files
    /// are in no target here, and nothing in this package can name them (or they it) without a `.package(path:)`,
    /// which `full_run_triggers` already turns into a full run. `None` for the package's own files, and wherever the
    /// manifest computes a path.
    fn separate_package(&self, rel: &str) -> Option<String> {
        let linked = self.linked.get_or_init(|| {
            let manifest = std::fs::read_to_string(self.abs.join("Package.swift")).ok()?;
            local_package_paths(&manifest).into_iter().collect()
        });
        let linked = linked.as_ref()?;
        let r = strip_root(&self.root, rel);
        let mut dir = Path::new(r).parent()?;
        while !dir.as_os_str().is_empty() {
            let d = dir.to_string_lossy().into_owned();
            let has = *self.manifests.lock().ok()?.entry(d.clone()).or_insert_with(|| self.abs.join(&d).join("Package.swift").is_file());
            if has {
                let inside = |p: &String| {
                    let p = p.trim_start_matches("./").trim_end_matches('/');
                    p == "." || d == p || d.starts_with(&format!("{p}/")) || p.starts_with(&format!("{d}/"))
                };
                return if linked.iter().any(inside) { None } else { Some(d) };
            }
            dir = dir.parent()?;
        }
        None
    }

    /// Is every target of the manifest known, with nothing computed? A target whose directory is absent here (one
    /// declared under `#if os(Linux)`, on a Mac) holds no file, so it does not make the reading incomplete; a manifest
    /// the scan could not read to the end (`notes`) does.
    fn complete(&self) -> bool {
        *self.complete.get_or_init(|| !self.targets.is_empty() && self.notes.is_empty() && self.targets.iter().all(|t| !t.open_deps))
    }

    /// Files that declare what a literal runtime lookup of `name` spells.
    fn looked_up_by_name(&self, name: &str, idx: &Index) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = [format!("n:{name}"), format!("rt:{name}"), format!("ext:{name}")].iter().flat_map(|k| idx.provided(k)).collect();
        // A class renamed with `@objc(name)` is extended under its Swift name.
        let alias = format!("rtalias:{name}:");
        for key in idx.provides.range(alias.clone()..).take_while(|(k, _)| k.starts_with(&alias)).map(|(k, _)| k) {
            out.extend(idx.provided(&format!("ext:{}", &key[alias.len()..])));
        }
        out
    }

    /// Files a literal runtime lookup of `name` may reach: also those whose class names no source file shows.
    fn looked_up(&self, name: &str, idx: &Index) -> Vec<String> {
        let mut out = self.looked_up_by_name(name, idx);
        out.extend(idx.provided("rt:*"));
        for spelled in idx.provides.keys().filter_map(|k| k.strip_prefix("rtname:")) {
            if idx.provides.contains_key(&format!("macro:{spelled}")) {
                out.extend(idx.provided(&format!("rtname:{spelled}")));
            }
        }
        // Where a macro writes classes, its users show neither the class nor its name.
        if idx.provides.contains_key("rtmaker:") {
            out.extend(idx.provided("native:"));
        }
        out.into_iter().collect()
    }

    /// Files a name used in `from` may refer to (see `SwiftSymbols::declares`).
    fn named(&self, from: &str, name: &str, idx: &Index) -> Vec<String> {
        let ours = |t: &str| idx.provides.contains_key(&format!("type:{t}"));
        let mut out = idx.provided(&format!("n:{name}"));
        if ours(name) {
            out.extend(idx.provided(&format!("ext:{name}")));
        } else {
            out.extend(idx.provided(&format!("xref:{name}")));
        }
        let prefix = format!("conf:{name}:");
        for (key, files) in idx.provides.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)) {
            if !ours(&key[prefix.len()..]) {
                out.extend(files.iter().cloned());
            }
        }
        // Neither side of the conformance is ours: only the extended type's name can lead to it.
        if !ours(name) {
            let prefix = format!("xconf:{name}:");
            for (key, files) in idx.provides.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)) {
                if !ours(&key[prefix.len()..]) {
                    out.extend(files.iter().cloned());
                }
            }
        }
        // A member of an extension of one of our own types is reached through that type's name, which whoever holds
        // such a value names, directly or through the file that hands it over.
        let prefix = format!("member:{name}:");
        for (key, files) in idx.provides.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)) {
            let own = idx.provided(&format!("own:{}", &key[prefix.len()..]));
            out.extend(files.iter().filter(|f| !own.iter().any(|o| self.visible(f, o))).cloned());
        }
        out.retain(|f| self.visible(from, f));
        out
    }

    /// Extensions of types we do not own whose members run without being named (subscripts, operators).
    fn unnameable(&self, from: &str, idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
        for (key, files) in idx.provides.range("implicit:".to_string()..).take_while(|(k, _)| k.starts_with("implicit:")) {
            if !idx.provides.contains_key(&format!("type:{}", &key["implicit:".len()..])) {
                out.extend(files.iter().filter(|f| self.visible(from, f)).cloned());
            }
        }
        out
    }

    /// Everything a module import or target membership could mean: the whole directory.
    fn module_level(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if spec == "self:" {
            let Some((dir, _, _)) = self.target_info(from) else { return vec![] };
            return idx.under(&dir);
        }
        if let Some(path) = spec.strip_prefix("hdr:") {
            return resolve_header(from, path, idx);
        }
        let Some(m) = spec.strip_prefix("mod:") else { return vec![] };
        self.dirs_of_target(m).iter().flat_map(|d| idx.under(d)).collect()
    }

    /// Build the test bundles once, with coverage, and return their directory. Only for the plain `swift test`
    /// command (plus `--build-system` / `--parallel`): anything else may set up an environment a direct launch would
    /// lack.
    fn built_bundles(&self, proj: &Path) -> Option<&PathBuf> {
        self.bundles
            .get_or_init(|| {
                if !cfg!(target_os = "macos") || self.test_cmd.len() < 2 || self.test_cmd[..2] != ["swift", "test"] {
                    return None;
                }
                let mut build: Vec<&str> = vec!["swift", "build", "--build-tests", "--enable-code-coverage"];
                let mut rest = self.test_cmd[2..].iter();
                while let Some(arg) = rest.next() {
                    match arg.as_str() {
                        "--parallel" | "--no-parallel" => {}
                        "--build-system" => build.extend(["--build-system", rest.next()?.as_str()]),
                        _ => return None,
                    }
                }
                let run = |argv: &[&str]| succeed_within(argv, proj, BUILD_TIMEOUT);
                run(&build)?;
                build.push("--show-bin-path");
                let out = run(&build)?;
                Some(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
            })
            .as_ref()
    }

    /// Measure an XCTest file by launching its built bundle, which skips what `swift test` does around each run.
    fn direct_coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let (_, target, _) = self.target_info(test)?;
        let src = std::fs::read_to_string(abs_root.join(test)).ok()?;
        let names = swift_xctest_names(&src)?;
        let proj = abs_root.join(&self.root);
        let bin = self.built_bundles(&proj)?;
        // One bundle per target (swiftbuild), or one for the whole package (the older build system).
        let own = bin.join(format!("{target}.xctest"));
        let bundle = if own.is_dir() {
            own
        } else {
            let mut all = std::fs::read_dir(bin).ok()?.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with("PackageTests.xctest"));
            let first = all.next()?;
            if all.next().is_some() {
                return None;
            }
            first
        };
        let binary = bundle_binary(&bundle)?;
        let module = module_name(&target);
        let filter = names.iter().map(|n| format!("{module}.{n}")).collect::<Vec<_>>().join(",");
        let argv = vec!["xcrun".into(), "xctest".into(), "-XCTest".into(), filter, bundle.to_str()?.to_string()];
        let env = vec![("LLVM_PROFILE_FILE".to_string(), scratch.join("%m-%p.profraw").to_str()?.to_string())];
        let (root, scratch, test) = (abs_root.to_path_buf(), scratch.to_path_buf(), test.to_string());
        let swift = self.test_cmd.first().cloned().unwrap_or_else(|| "swift".into());
        Some(CoverageRun {
            before: Box::new(|| {}),
            steps: vec![(Command { cwd: self.root.clone(), argv }, env)],
            parse: Box::new(move || {
                let profile = scratch.join("merged.profdata");
                let mut merge = std::process::Command::new("xcrun");
                merge.args(["llvm-profdata", "merge", "-sparse", "-o"]).arg(&profile);
                merge.args(std::fs::read_dir(&scratch)?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "profraw")));
                anyhow::ensure!(merge.status()?.success(), "llvm-profdata could not merge the profile of {test}");
                let mut cov = Covered::default();
                add_covered(&mut cov, &root, &export(&profile, &binary, &swift)?)?;
                // `xctest` exits 0 when a filter matches nothing. A test file that did not run was not measured.
                cov.unmapped = !cov.files.contains(&test);
                // A profile per measurement adds up to hundreds of megabytes over a large suite.
                let _ = std::fs::remove_dir_all(&scratch);
                Ok(cov)
            }),
        })
    }

    fn swift_test_coverage(&self, test: &str, abs_root: &Path) -> Option<CoverageRun> {
        let mut argv = self.test_cmd.clone();
        argv.push("--enable-code-coverage".into());
        argv.extend(self.filter_args(&[test.to_string()]));
        let proj = abs_root.join(&self.root);
        let (root, build) = (abs_root.to_path_buf(), proj.join(".build"));
        let swift = self.test_cmd.first().cloned().unwrap_or_else(|| "swift".into());
        let clean = build.clone();
        // With several test targets there can be a bundle each, and `swift test` writes a report about only one of
        // them. Its merged profile covers them all, so export every bundle from it.
        let test_targets: BTreeSet<String> = self.targets.iter().filter(|t| t.test).map(|t| t.name.clone()).collect();
        let several = cfg!(target_os = "macos") && test_targets.len() > 1;
        let binaries: Vec<PathBuf> = if several { self.built_bundles(&proj).map(|bin| bundle_binaries(bin)).unwrap_or_default() } else { Vec::new() };
        // Linux: SwiftPM 6.4 builds one `<target>.so` per test target next to the codecov directory, and its report
        // describes only one of them. Every target's library is exported from the same merged profile instead.
        let split = !cfg!(target_os = "macos") && test_targets.len() > 1;
        Some(CoverageRun {
            // Profiles of earlier runs would be merged into this one.
            before: Box::new(move || {
                for d in codecov_dirs(&clean) {
                    let _ = std::fs::remove_dir_all(d);
                }
            }),
            steps: vec![(Command { cwd: self.root.clone(), argv }, vec![])],
            parse: Box::new(move || {
                let mut cov = Covered::default();
                let mut found = false;
                let mut missing_library = false;
                for d in codecov_dirs(&build) {
                    for e in std::fs::read_dir(&d)?.flatten() {
                        let p = e.path();
                        if p.extension().is_some_and(|x| x == "json") {
                            found = true;
                            add_covered(&mut cov, &root, &std::fs::read_to_string(&p)?)?;
                        }
                    }
                    let profile = d.join("default.profdata");
                    if profile.is_file() {
                        let libraries = if split { test_libraries(&d, &test_targets) } else { Vec::new() };
                        // Some targets' libraries are there and some are not: a layout this code does not know.
                        missing_library |= !libraries.is_empty() && libraries.len() < test_targets.len();
                        for binary in binaries.iter().chain(&libraries) {
                            add_covered(&mut cov, &root, &export(&profile, binary, &swift)?)?;
                        }
                    }
                }
                anyhow::ensure!(found, "swift test produced no coverage report");
                // Bundles we cannot find: what the one report leaves out is unknown.
                // That holds even more when the report does not include the test file.
                cov.unmapped = (several && binaries.is_empty()) || missing_library;
                Ok(cov)
            }),
        })
    }

    fn measurable(&self, test: &str) -> bool {
        matches!(self.target_info(test), Some((_, _, true))) && matches!(ext(test), "swift" | "m" | "mm")
    }

    fn dirs_of_target(&self, name: &str) -> Vec<String> {
        let dirs: Vec<String> = self.targets.iter().filter(|t| t.name == name).map(|t| join(&self.root, &t.path)).collect();
        if dirs.is_empty() {
            return vec![join(&join(&self.root, "Sources"), name)];
        }
        dirs
    }
}

impl Adapter for Swift {
    fn notes(&self) -> Vec<String> {
        self.notes.clone()
    }

    fn name(&self) -> String {
        if self.root.is_empty() {
            "swiftpm".into()
        } else {
            format!("swiftpm@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        let name = file_name(rel);
        if !under_root(&self.root, rel) || name == "Package.swift" || is_versioned_manifest(name) {
            return false;
        }
        match ext(rel) {
            "swift" => true,
            e if NATIVE.contains(&e) => self.target_info(rel).is_some(),
            _ => self.is_resource(rel),
        }
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        match ext(rel) {
            "swift" => fp_clike(src, &SWIFT_STYLE),
            "modulemap" => trimtest_core::hash_str(src),
            e if NATIVE.contains(&e) => fp_native(rel, src),
            _ => trimtest_core::hash_str(src),
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        if ext(rel) != "swift" && !NATIVE.contains(&ext(rel)) {
            // A resource is data: the bundle's tests reach it through the target, it reaches nothing.
            return Extracted { imports: vec![], provides: vec![], is_test: false, reads: vec![] };
        }
        if ext(rel) != "swift" {
            // Every file of a target shares its module (`self:`); beyond that, what it imports from other targets.
            let mut imports = native_imports(src);
            imports.insert("self:".into());
            // An Objective-C XCTest class: `- (void)testX` methods, in a test target.
            let in_tests = matches!(self.target_info(rel), Some((_, _, true)));
            let is_test = in_tests && matches!(ext(rel), "m" | "mm") && (objc_test_method().is_match(src) || objc_named_test_case().is_match(src));
            let mut provides = objc_runtime_names(src);
            // A class can be written where no scanner sees it: by a macro from a build setting or a header outside the
            // index, or behind text a scanner misreads. Any Objective-C file may be the class a literal lookup names.
            if matches!(ext(rel), "m" | "mm") {
                provides.insert("rt:*".into());
            }
            let provides = provides.into_iter().collect();
            return Extracted { imports: imports.into_iter().collect(), provides, is_test, reads: vec![] };
        }
        let mut imports = swift_imports(src);
        let symbols = swift_symbols(src);
        imports.extend(symbols.references.iter().map(|n| format!("sym:{n}")));
        imports.extend(symbols.looked_up.iter().map(|n| format!("rt:{n}")));
        if symbols.dynamic {
            imports.insert(trimtest_core::adapter::ANY_SPEC.into());
        }
        let is_test = matches!(self.target_info(rel), Some((_, _, true))) && swift_is_test(src);
        Extracted { imports: imports.into_iter().collect(), provides: symbols.declares.into_iter().collect(), is_test, reads: vec![] }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if let Some(name) = spec.strip_prefix("sym:") {
            return self.named(from, name, idx);
        }
        if let Some(name) = spec.strip_prefix("rt:") {
            let mut out = self.looked_up(name, idx);
            out.retain(|f| !self.runtime_cannot_reach(from, f));
            return out;
        }
        // C-family code is not read for names: it depends, and is depended on, by module.
        if ext(from) != "swift" || spec.starts_with("hdr:") {
            return self.module_level(from, spec, idx);
        }
        let whole = spec.strip_prefix("mod:").is_some_and(|m| self.targets.iter().any(|t| t.name == m && t.is_macro));
        let mut out = self.module_level(from, spec, idx);
        if !whole {
            out.retain(|f| ext(f) != "swift");
        }
        if spec == "self:" {
            out.extend(self.unnameable(from, idx));
        }
        out
    }
    fn resolve_named(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        match spec.strip_prefix("rt:") {
            Some(name) => self.looked_up_by_name(name, idx).into_iter().filter(|f| !self.runtime_cannot_reach(from, f)).collect(),
            None => self.resolve(from, spec, idx),
        }
    }
    fn resolves_by_name(&self) -> bool {
        true
    }
    fn reach_units(&self, seeds: &[(&str, Option<&CacheEntry>)], graph: &BTreeMap<String, CacheEntry>) -> BTreeMap<String, Vec<(String, String)>> {
        self.reach_units_of(seeds, graph)
    }
    fn coarse_resolve(&self, from: &str, spec: &str, idx: &Index) -> Option<Vec<String>> {
        Some(self.module_level(from, spec, idx))
    }
    fn discovery_key(&self) -> String {
        "swift-symbols-12".into()
    }
    fn full_selection_is_unfiltered(&self) -> bool {
        true
    }
    fn batch_size(&self) -> Option<usize> {
        Some(usize::MAX)
    }
    fn path_dependencies(&self, repo: &Path) -> Vec<String> {
        // A package built from a path is compiled into this one, but its files are in no target here.
        let paths = |d: &str| local_package_paths(&std::fs::read_to_string(repo.join(d).join("Package.swift")).unwrap_or_default());
        // Beyond the repo nothing can change in a package.
        let mut dirs = crate::pathdeps::closure([self.root.clone()], |d| paths(d).into_iter().flatten().filter_map(|p| trimtest_core::adapter::normalize(&join(d, &p))).collect());
        // A path the manifest computes may name anything.
        if dirs.iter().chain([&self.root]).any(|d| paths(d).contains(&None)) {
            dirs.push(String::new());
        }
        dirs
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let mut t: Vec<String> = ["Package.swift", "Package@swift-*.swift", "Package.resolved", "*.xcconfig", ".swift-version"].iter().map(|s| s.to_string()).collect();
        // A package built from a path is compiled into this one, but its files are in no target here.
        let manifest = std::fs::read_to_string(self.abs.join(&self.root).join("Package.swift")).unwrap_or_default();
        for p in local_package_paths(&manifest) {
            // A path the manifest computes may name anything.
            let Some(p) = p else {
                t.push("**".into());
                continue;
            };
            // Beyond the repository nothing can change in it.
            match trimtest_core::adapter::normalize(&join(&self.root, &p)) {
                Some(dir) if dir.is_empty() => t.push("**".into()),
                Some(dir) => t.push(format!("{dir}/**")),
                None => {}
            }
        }
        t
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let command = |filters: &[String]| {
            let mut argv = self.test_cmd.clone();
            argv.extend_from_slice(filters);
            Command { cwd: self.root.clone(), argv }
        };
        let filters = if all { Vec::new() } else { self.filter_args(tests) };
        // Windows caps a command line near 32,767 characters, so a very long selection takes several commands.
        let mut out = Vec::new();
        let runner: usize = self.test_cmd.iter().map(|a| quoted_len(a)).sum();
        let (mut start, mut length) = (0, runner);
        for (i, pair) in filters.chunks(2).enumerate() {
            let size: usize = pair.iter().map(|a| quoted_len(a)).sum();
            // At least one filter per command, however long the runner is.
            if length + size > MAX_COMMAND_CHARS && i * 2 > start {
                out.push(command(&filters[start..i * 2]));
                (start, length) = (i * 2, runner);
            }
            length += size;
        }
        out.push(command(&filters[start..]));
        out
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        if ext(rel) != "swift" {
            return None;
        }
        Some(swift_units(src)?.into_iter().map(crate::util::raw_unit).collect())
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        crate::util::re(&RE, r"\bProcess\(\)|\bNSTask\b|posix_spawn|\bPipe\(\)|\bNSPipe\b|\bpopen\(|\bsystem\(|\bfork\(|\bexecv[pe]?\(").is_match(src)
    }
    /// Every file of a target counts, library code too: a test that starts a process may run anything built, but
    /// what it runs from a library is reached by the names it uses (and by what it records), not by starting a process.
    fn runs_only_when_built(&self, rel: &str) -> bool {
        match self.target_of(rel) {
            Some(_) => true,
            None => matches!(self.target_info(rel), Some((_, _, true))),
        }
    }
    fn test_side(&self, rel: &str) -> bool {
        self.in_tests(rel)
    }
    fn finds_build_output(&self, _rel: &str, src: &str) -> bool {
        let code = blank_c_comments(src);
        looks_for_build_output(&code) || self.names_launch_script(&code)
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        // Recordings made before every test bundle (and, on Linux, every test target's library) was exported can miss
        // files: the suffix retires them.
        format!("{} (all bundles, every test target)", tool_output(&["swift", "--version"], &abs_root.join(&self.root)))
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        if !self.measurable(test) {
            return None;
        }
        let direct = if ext(test) == "swift" { self.direct_coverage(test, abs_root, scratch) } else { None };
        direct.or_else(|| self.swift_test_coverage(test, abs_root))
    }
    fn coverage_fallback(&self, test: &str, abs_root: &Path, _scratch: &Path) -> Option<CoverageRun> {
        self.measurable(test).then(|| self.swift_test_coverage(test, abs_root)).flatten()
    }
}

/// Add what one llvm-cov JSON export says was executed.
fn add_covered(cov: &mut Covered, root: &Path, json: &str) -> anyhow::Result<()> {
    for (f, lines, covered, count) in crate::cov::llvm_cov_segments(json)? {
        let Some(rel) = crate::cov::to_repo_rel(root, root, &f) else { continue };
        if covered > 0 {
            cov.files.insert(rel.clone());
            cov.lines.entry(rel.clone()).or_default().extend(lines);
        }
        if count == 0 {
            cov.opaque.insert(rel);
        }
    }
    Ok(())
}

/// The executable inside a `.xctest` bundle.
fn bundle_binary(bundle: &Path) -> Option<PathBuf> {
    Some(bundle.join("Contents/MacOS").join(bundle.file_stem()?)).filter(|b| b.is_file())
}

fn bundle_binaries(bin: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(bin).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "xctest")).filter_map(|p| bundle_binary(&p)).collect()
}

fn llvm_cov_name() -> &'static str {
    if cfg!(windows) {
        "llvm-cov.exe"
    } else {
        "llvm-cov"
    }
}

/// The llvm-cov that goes with the Swift command the tests run with: the one beside that `swift` (following symlinks),
/// since the report format changes between LLVM versions. A bare command name is looked up on PATH, as the spawn
/// itself does. Otherwise whatever `llvm-cov` is on PATH.
fn llvm_cov_for(swift: &str) -> PathBuf {
    let resolved = if Path::new(swift).components().count() > 1 {
        Some(PathBuf::from(swift))
    } else {
        std::env::var_os("PATH").iter().flat_map(std::env::split_paths).map(|dir| dir.join(swift)).find(|p| p.is_file())
    };
    resolved.and_then(|s| llvm_cov_beside(&s)).unwrap_or_else(|| PathBuf::from(llvm_cov_name()))
}

fn llvm_cov_beside(swift: &Path) -> Option<PathBuf> {
    let candidate = swift.canonicalize().ok()?.parent()?.join(llvm_cov_name());
    candidate.is_file().then_some(candidate)
}

/// llvm-cov's JSON report of one binary under a merged profile.
fn export(profile: &Path, binary: &Path, swift: &str) -> anyhow::Result<String> {
    // macOS ships llvm-cov behind `xcrun`; elsewhere it comes with the Swift toolchain that ran the tests.
    let mut cov = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("xcrun");
        c.arg("llvm-cov");
        c
    } else {
        std::process::Command::new(llvm_cov_for(swift))
    };
    let out = cov.args(["export", "-instr-profile"]).arg(profile).arg(binary).output().map_err(|e| anyhow::anyhow!("could not run llvm-cov: {e}"))?;
    anyhow::ensure!(out.status.success(), "llvm-cov could not export {}: {}", binary.display(), String::from_utf8_lossy(&out.stderr));
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The `<target>.so` library of each test target that SwiftPM built beside a `codecov` directory.
fn test_libraries(codecov: &Path, targets: &BTreeSet<String>) -> Vec<PathBuf> {
    let Some(dir) = codecov.parent() else { return Vec::new() };
    targets.iter().map(|t| dir.join(format!("{t}.so"))).filter(|p| p.is_file()).collect()
}

/// Every `codecov` directory under SwiftPM's build directory (its location depends on the build system in use).
fn codecov_dirs(build: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if depth > 6 {
            return;
        }
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            if p.file_name().is_some_and(|n| n == "codecov") {
                out.push(p);
            } else {
                walk(&p, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(build, 0, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A toolchain's llvm-cov is found beside its swift even when that directory is not on PATH.
    #[test]
    fn llvm_cov_comes_from_the_swift_toolchain_beside_swift() {
        let dir = tempfile::tempdir().unwrap();
        let (bin, other) = (dir.path().join("bin"), dir.path().join("other"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(bin.join("swift"), "").unwrap();
        std::fs::write(bin.join(llvm_cov_name()), "").unwrap();
        std::fs::write(other.join("swift"), "").unwrap();
        assert_eq!(llvm_cov_beside(&bin.join("swift")), Some(bin.join(llvm_cov_name()).canonicalize().unwrap()));
        assert_eq!(llvm_cov_beside(&other.join("swift")), None);
        // The configured command decides, even when another toolchain's llvm-cov is elsewhere.
        std::fs::write(other.join(llvm_cov_name()), "").unwrap();
        let configured = bin.join("swift");
        assert_eq!(llvm_cov_for(configured.to_str().unwrap()), bin.join(llvm_cov_name()).canonicalize().unwrap());
        assert_eq!(llvm_cov_for(other.join("swift").to_str().unwrap()), other.join(llvm_cov_name()).canonicalize().unwrap());
        // Without one beside it, the PATH tool is the fallback.
        let lonely = tempfile::tempdir().unwrap();
        std::fs::write(lonely.path().join("swift"), "").unwrap();
        assert_eq!(llvm_cov_for(lonely.path().join("swift").to_str().unwrap()), PathBuf::from(llvm_cov_name()));
    }

    /// Recordings made before the Linux split was handled name the old marker, so they are measured again.
    #[test]
    fn tool_version_marks_recordings_that_export_every_target() {
        let swift = swift("");
        assert!(swift.tool_version(Path::new(".")).ends_with(" (all bundles, every test target)"));
    }

    #[test]
    fn dependencies_are_open_only_when_unreadable() {
        let open = |deps: &str| parse_package(&format!(r#".target(name: "A", dependencies: {deps})"#))[0].open_deps;
        assert!(!open(
            r#"["B", .product(name: "C", package: "d", condition: .when(platforms: [.macOS])), // note
        .byName(name: "E"),]"#
        ));
        assert!(open("shared") && open(r#"["B"] + shared"#) && open("[shared]") && open("[.target(name: other)]"));
        assert!(open(r#"[.target(name: "B") + helper(x)]"#) && open(r#"[.target(name: "B").with(y)]"#));
        let later = parse_package(
            r#".target(name: "A")
for t in package.targets { t.dependencies.append("B") }"#,
        );
        assert!(later[0].open_deps);
    }

    /// The issue's repro shape, the package's `targets:` list without the `let package` wrapper.
    const ISSUE_82_TARGETS: &str =
        r#".target(name: "Lib"), .executableTarget(name: "App", dependencies: ["Lib"]), .testTarget(name: "LibTests", dependencies: ["Lib"]), .testTarget(name: "AppTests", dependencies: ["App"])"#;

    fn manifest_with(edit: &str) -> String {
        format!("let package = Package(name: \"P\", targets: [{ISSUE_82_TARGETS}])\n{edit}")
    }

    fn open_targets(pkg: &str) -> Vec<String> {
        parse_package(pkg).into_iter().filter(|t| t.open_deps).map(|t| t.name).collect()
    }

    #[test]
    fn package_level_dependencies_open_no_target() {
        let add = manifest_with(r#"package.dependencies += [.package(url: "https://example.com/x.git", from: "1.0.0")]"#);
        assert!(open_targets(&add).is_empty(), "{:?}", open_targets(&add));
        let append = manifest_with(r#"package.dependencies.append(.package(url: "https://example.com/x.git", from: "1.0.0"))"#);
        assert!(open_targets(&append).is_empty(), "{:?}", open_targets(&append));
    }

    #[test]
    fn a_target_looked_up_by_name_opens_only_that_target() {
        let by_first = manifest_with(r#"package.targets.first { $0.name == "AppTests" }?.dependencies.append(extra)"#);
        assert_eq!(open_targets(&by_first), vec!["AppTests"]);
        let by_where = manifest_with(r#"package.targets.first(where: { $0.name == "LibTests" })!.dependencies += extras"#);
        assert_eq!(open_targets(&by_where), vec!["LibTests"]);
        let multi_line = manifest_with("package.targets.first { $0.name == \"App\" }?\n    .dependencies.append(extra)");
        assert_eq!(open_targets(&multi_line), vec!["App"]);
    }

    #[test]
    fn a_literal_dependency_added_to_a_named_target_is_a_known_edge() {
        // The added names are read exactly, so the target stays closed and reaches what it was given.
        let known = manifest_with(r#"package.targets.first { $0.name == "AppTests" }?.dependencies.append("Lib")"#);
        assert!(open_targets(&known).is_empty());
        let t = parse_package(&known).into_iter().find(|t| t.name == "AppTests").unwrap();
        assert!(t.deps.contains(&"Lib".to_string()));
        let list = manifest_with(r#"package.targets.first { $0.name == "LibTests" }?.dependencies += ["App", "Lib"]"#);
        assert!(open_targets(&list).is_empty());
        // A computed name, an interpolated or escaped string, or a trailing comma is not read: the target opens.
        assert_eq!(open_targets(&manifest_with(r#"package.targets.first { $0.name == "AppTests" }?.dependencies.append("a\(b)")"#)), vec!["AppTests"]);
        assert_eq!(open_targets(&manifest_with(r#"package.targets.first { $0.name == "AppTests" }?.dependencies.append("Lib",)"#)), vec!["AppTests"]);
    }

    #[test]
    fn a_literal_list_followed_by_more_is_not_a_known_edge() {
        // `["Lib"] + shared` adds whatever `shared` holds too: the target is open, as it is for any unread edit.
        assert!(open_targets(&manifest_with(r#"package.targets.first { $0.name == "AppTests" }?.dependencies += ["Lib"] + shared"#)).contains(&"AppTests".to_string()));
        assert!(open_targets(&manifest_with(r#"package.targets.first { $0.name == "AppTests" }?.dependencies.append("Lib") + shared"#)).contains(&"AppTests".to_string()));
        // A literal list that ends the statement, even with a comment after it, stays a known edge.
        assert!(open_targets(&manifest_with("package.targets.first { $0.name == \"AppTests\" }?.dependencies += [\"Lib\"] // note")).is_empty());
    }

    #[test]
    fn a_target_list_entry_that_is_not_a_literal_declaration_opens_every_target() {
        // Under `#if`, a target made by a call declares targets the reading cannot see: no target stays closed.
        let computed_in_branch = manifest_with("#if os(Linux)\nlet gen = makeTarget()\npackage.targets.append(gen)\n#endif");
        let all: Vec<String> = parse_package(&computed_in_branch).into_iter().map(|t| t.name).collect();
        assert_eq!(open_targets(&computed_in_branch), all);
        assert!(!all.is_empty());
        // The same in the initial list, outside any `#if`.
        let computed_in_list = r#"let package = Package(name: "P", targets: [.target(name: "Lib"), makeTarget()])"#;
        assert!(parse_package(computed_in_list).iter().all(|t| t.open_deps));
        // A `#if` around literal declarations alone opens nothing (see the test below).
        assert!(open_targets(&manifest_with("#if os(Linux)\npackage.targets += [.systemLibrary(name: \"CZlib\", path: \"Sources/CZlib\")]\n#endif")).is_empty());
        // A product names existing targets in `targets:`: that list declares nothing, so no target opens.
        let product = "let package = Package(name: \"P\", products: [.executable(name: \"kinhin\", targets: [\"kinhin\"])], targets: [.target(name: \"Lib\")])";
        assert!(open_targets(product).is_empty(), "{:?}", open_targets(product));
    }

    #[test]
    fn commas_in_comments_inside_a_target_list_are_not_entries() {
        let pkg = "let package = Package(name: \"P\", targets: [\n  // Doubles shared by all, fake shells, tart, forges.\n  .target(name: \"Lib\"),\n  // More, here.\n  .testTarget(name: \"LibTests\", dependencies: [\"Lib\"]),\n])";
        assert!(open_targets(pkg).is_empty(), "{:?}", open_targets(pkg));
        assert!(visibility_notes(pkg).is_empty(), "{:?}", visibility_notes(pkg));
    }

    #[test]
    fn a_conditional_declaration_keeps_each_branch_and_opens_only_what_it_needs() {
        let same_in_both_branches = r#"let package = Package(name: "P", targets: [
  .target(name: "Lib"),
#if os(Linux)
  .executableTarget(name: "App", dependencies: ["Lib"]),
#else
  .executableTarget(name: "App", dependencies: ["Lib"]),
#endif
  .testTarget(name: "LibTests", dependencies: ["Lib"]),
])"#;
        assert!(open_targets(same_in_both_branches).is_empty(), "{:?}", open_targets(same_in_both_branches));
        let open_in_branch = r#"let package = Package(name: "P", targets: [
  .target(name: "Lib"),
#if os(Linux)
  .testTarget(name: "LinuxTests", dependencies: shared),
#endif
  .testTarget(name: "AppTests", dependencies: ["Lib"]),
])"#;
        assert_eq!(open_targets(open_in_branch), vec!["LinuxTests"]);
    }

    #[test]
    fn a_conditional_declaration_keeps_the_dependencies_of_every_branch() {
        let pkg = r#"let package = Package(name: "P", targets: [
#if os(Linux)
  .target(name: "X", dependencies: ["Y"]),
#else
  .target(name: "X", dependencies: ["Z"]),
#endif
  .target(name: "Y"), .target(name: "Z"),
])"#;
        let deps: Vec<String> = parse_package(pkg).iter().filter(|t| t.name == "X").flat_map(|t| t.deps.clone()).collect();
        assert!(deps.contains(&"Y".to_string()) && deps.contains(&"Z".to_string()), "{deps:?}");
    }

    #[test]
    fn an_indexed_dependency_assignment_opens_something() {
        // An indexed edit used to match no pattern at all, so nothing opened.
        assert!(!open_targets(&manifest_with(r#"let t = package.targets[0]; t.dependencies[0] = "X""#)).is_empty());
        assert!(!open_targets(&manifest_with(r#"t.dependencies += ["Y"]"#)).is_empty());
        assert!(!open_targets(&manifest_with(r#"package.targets[1].dependencies[0] = "X""#)).is_empty());
        assert!(!open_targets(&manifest_with(r#"package.targets[1].dependencies += ["Y"]"#)).is_empty());
    }

    #[test]
    fn a_literal_index_opens_the_declaration_at_that_position() {
        // Index 1 is `App` in the issue's target list: only that target opens.
        assert_eq!(open_targets(&manifest_with(r#"package.targets[1].dependencies += ["Y"]"#)), vec!["App"]);
        assert_eq!(open_targets(&manifest_with(r#"package.targets[3]?.dependencies[0] = "X""#)), vec!["AppTests"]);
        assert_eq!(open_targets(&manifest_with(r#"package.targets[0].dependencies.append("Y")"#)), vec!["Lib"]);
        // A list changed after its declaration, or a position replaced, no longer has the counted order: everything opens.
        // Five: the four of the issue's list plus the `New` declared in the same text, all of them open.
        assert_eq!(
            open_targets(&manifest_with(
                r#"package.targets.insert(.target(name: "New"), at: 0)
package.targets[1].dependencies += ["Y"]"#
            ))
            .len(),
            5
        );
        assert_eq!(
            open_targets(&manifest_with(
                r#"package.targets[0] = .target(name: "New")
package.targets[1].dependencies += ["Y"]"#
            ))
            .len(),
            5
        );
        // Past the end of the list, or an index that is not a literal, cannot be resolved: everything opens.
        assert_eq!(open_targets(&manifest_with(r#"package.targets[9].dependencies.append("Y")"#)).len(), 4);
        assert_eq!(open_targets(&manifest_with(r#"package.targets[i].dependencies.append("Y")"#)).len(), 4);
    }

    #[test]
    fn a_literal_index_is_not_resolved_across_conditional_declarations() {
        // Which declaration sits at index 1 depends on the branch: every target opens.
        let pkg = r#"let package = Package(name: "P", targets: [
  .target(name: "Lib"),
#if os(Linux)
  .target(name: "Extra"),
#endif
  .testTarget(name: "AppTests", dependencies: ["Lib"]),
])
package.targets[1].dependencies += ["Y"]"#;
        assert_eq!(open_targets(pkg).len(), 3, "{:?}", open_targets(pkg));
    }

    #[test]
    fn a_name_declared_twice_uses_the_dependencies_of_every_declaration() {
        // Each branch declares `Core` at its own path: the Linux one has no dependencies, the macOS one depends on `Util`.
        let pkg = r#"let package = Package(name: "P", targets: [
#if os(Linux)
  .target(name: "Core", path: "Sources/CoreLinux"),
#else
  .target(name: "Core", path: "Sources/CoreMac", dependencies: ["Util"]),
#endif
  .target(name: "Util"),
  .target(name: "Feature", dependencies: ["Core"]),
])"#;
        let s = swift(pkg);
        assert!(s.visible("Sources/CoreLinux/A.swift", "Sources/Util/U.swift"));
        assert!(s.visible("Sources/Feature/F.swift", "Sources/Util/U.swift"));
        assert!(!s.visible("Sources/Util/U.swift", "Sources/CoreLinux/A.swift"));
        assert_eq!(s.target_of("Sources/CoreMac/A.swift").unwrap().path, "Sources/CoreMac");
        assert_eq!(s.target_of("Sources/CoreLinux/A.swift").unwrap().path, "Sources/CoreLinux");
        // An open dependency list in the second declaration opens the walk from the first one's files too.
        let open = swift(
            r#"let package = Package(name: "P", targets: [
#if os(Linux)
  .target(name: "Core", path: "Sources/CoreLinux"),
#else
  .target(name: "Core", path: "Sources/CoreMac", dependencies: shared),
#endif
  .target(name: "Util"), .target(name: "Other"),
])"#,
        );
        assert!(open.visible("Sources/CoreLinux/A.swift", "Sources/Util/U.swift"));
    }

    #[test]
    fn a_dependency_edit_not_traced_to_one_target_opens_all() {
        let edits = [
            r#"package.targets.first { $0.name == target }?.dependencies.append("Lib")"#,
            r#"package.targets.first { $0.name.hasPrefix("App") }?.dependencies.append("Lib")"#,
            r#"package.targets.filter { $0.name != "Lib" }.first?.dependencies.append("Lib")"#,
            r#"for t in package.targets.filter { $0.name == "App" } { t.dependencies.append("Lib") }"#,
            r#"let t = package.targets[0]; t.dependencies.append("Lib")"#,
            r#"let mine = package.targets.first!; mine.dependencies.append("Lib")"#,
            r##"#if os(Linux)
let t = package.targets[0]
t.dependencies.append("Lib")
#endif"##,
            r#"mypkg.dependencies += [.package(url: "https://example.com/x.git", from: "1.0.0")]"#,
            r#"package.dependencies += []
for t in package.targets { t.dependencies.append("Lib") }"#,
        ];
        for edit in edits {
            assert_eq!(open_targets(&manifest_with(edit)).len(), 4, "{edit}");
        }
    }

    /// The manifest's own line numbers are the point of each note, so the tests check the `Package.swift:N:` prefixes.
    fn note_lines_of(notes: &[String]) -> Vec<usize> {
        let mut lines: Vec<usize> = notes.iter().map(|n| n.strip_prefix("Package.swift:").and_then(|r| r.split(':').next()).and_then(|l| l.parse().ok()).expect(n)).collect();
        lines.sort_unstable();
        lines
    }

    #[test]
    fn a_dependency_edit_that_opens_every_target_is_noted_with_its_line() {
        let notes = visibility_notes(&manifest_with(r#"package.targets[1].dependencies += ["Lib"]"#));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].starts_with("Package.swift:2: ") && notes[0].contains("`package.targets[1]`"), "{notes:?}");
    }

    #[test]
    fn an_edit_under_a_conditional_is_noted_on_its_own_line() {
        let notes = visibility_notes(&manifest_with("#if os(Linux)\nlet t = package.targets[0]\nt.dependencies.append(\"Lib\")\n#endif"));
        assert_eq!(note_lines_of(&notes), vec![4], "{notes:?}");
    }

    #[test]
    fn every_construct_that_opens_all_targets_is_noted() {
        let pkg = "let package = Package(name: \"P\", targets: [\n  .target(name: \"Lib\", path: \"Sources/../Lib\"),\n  .target(name: someName),\n  .target(name: \"App\", path: computedPath),\n])\npackage.targets[0].path = \"x\"";
        let notes = visibility_notes(pkg);
        // Line 1 is the list itself: it holds an entry (`someName`) that is not a literal declaration.
        assert_eq!(note_lines_of(&notes), vec![1, 2, 3, 4, 6], "{notes:?}");
    }

    #[test]
    fn constructs_that_open_no_target_or_one_named_target_have_no_note() {
        // A literal name is a known edge, and the package's own dependencies are not a target's: no note.
        for edit in [r#"package.targets.first { $0.name == "Lib" }?.dependencies.append("App")"#, "package.dependencies += []"] {
            assert!(visibility_notes(&manifest_with(edit)).is_empty(), "{edit}");
        }
        // A computed name opens target `Lib` (as `parse_package` does), so the note names it.
        let notes = visibility_notes(&manifest_with(r#"package.targets.first { $0.name == "Lib" }?.dependencies.append(target)"#));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("opens target `Lib`"), "{notes:?}");
    }

    #[test]
    fn package_targets() {
        let pkg = r#"
let package = Package(name: "P", targets: [
  .target(name: "Core", path: "src/core"),
  .target(name: "Feature", dependencies: ["Core", .product(name: "Algorithms", package: "swift-algorithms")]),
  .macro(name: "FeatureMacros"),
  .testTarget(name: "FeatureTests", dependencies: [.target(name: "Feature")], path: "Specs/Feature"),
])"#;
        let t = parse_package(pkg);
        let get = |n: &str| t.iter().find(|x| x.name == n).unwrap().clone();
        assert_eq!(get("Core").path, "src/core");
        assert_eq!(get("Feature").path, "Sources/Feature");
        assert!(get("Feature").deps.contains(&"Core".to_string()));
        assert!(get("FeatureTests").test && get("FeatureTests").path == "Specs/Feature");
        assert_eq!(get("FeatureMacros").path, "Sources/FeatureMacros");
    }

    fn swift(targets: &str) -> Swift {
        Swift {
            root: String::new(),
            abs: PathBuf::new(),
            targets: parse_package(targets),
            notes: Vec::new(),
            test_cmd: vec!["swift".into(), "test".into()],
            bundles: Default::default(),
            complete: Default::default(),
            manifests: Default::default(),
            linked: Default::default(),
        }
    }

    const PKG: &str = r#".target(name: "Core"), .target(name: "Feature", dependencies: ["Core"]), .testTarget(name: "FeatureTests", dependencies: ["Feature"])"#;

    #[test]
    fn no_target_can_name_a_test_target_file() {
        // Open dependencies would let Feature reach anything, but nothing can depend on a test target.
        let open = swift(r#".target(name: "Core"), .target(name: "Feature", dependencies: shared), .testTarget(name: "FeatureTests", dependencies: ["Feature"])"#);
        assert!(!open.visible("Sources/Feature/A.swift", "Tests/FeatureTests/B.swift"));
        assert!(!open.visible("Sources/Core/A.swift", "Tests/FeatureTests/B.swift"));
        // A non-test target reaching a test target through a declared dependency is just as impossible.
        let declared = swift(PKG);
        assert!(!declared.visible("Sources/Core/A.swift", "Tests/FeatureTests/B.swift"));
        assert!(!declared.visible("Sources/Feature/A.swift", "Tests/FeatureTests/B.swift"));
    }

    #[test]
    fn a_test_target_still_sees_non_test_targets() {
        let open = swift(r#".target(name: "Core"), .target(name: "Feature", dependencies: shared), .testTarget(name: "FeatureTests", dependencies: ["Feature"])"#);
        assert!(open.visible("Tests/FeatureTests/B.swift", "Sources/Feature/A.swift"));
        assert!(open.visible("Tests/FeatureTests/B.swift", "Sources/Core/A.swift"));
        assert!(swift(PKG).visible("Tests/FeatureTests/B.swift", "Sources/Feature/A.swift"));
        assert!(swift(PKG).visible("Tests/FeatureTests/B.swift", "Sources/Core/A.swift"));
    }

    #[test]
    fn non_test_targets_see_each_other_as_before() {
        let open = swift(r#".target(name: "Core"), .target(name: "Feature", dependencies: shared)"#);
        assert!(open.visible("Sources/Feature/A.swift", "Sources/Core/B.swift"));
        assert!(swift(PKG).visible("Sources/Feature/A.swift", "Sources/Core/B.swift"));
        assert!(!swift(PKG).visible("Sources/Core/A.swift", "Sources/Feature/B.swift"));
    }

    #[test]
    fn test_targets_see_test_targets_they_share_helpers_with() {
        let pkg = r#".target(name: "Core"), .testTarget(name: "TestSupport", dependencies: ["Core"]), .testTarget(name: "CoreTests", dependencies: ["Core", "TestSupport"]), .testTarget(name: "FeatureTests", dependencies: ["TestSupport"])"#;
        let s = swift(pkg);
        // Test-to-test edges along declared dependencies stay allowed: a shared helper is reached by both suites.
        assert!(s.visible("Tests/CoreTests/C.swift", "Tests/TestSupport/S.swift"));
        assert!(s.visible("Tests/FeatureTests/F.swift", "Tests/TestSupport/S.swift"));
        // No dependency path between the two suites themselves, so this is still unreachable as before.
        assert!(!s.visible("Tests/TestSupport/S.swift", "Tests/FeatureTests/F.swift"));
    }

    #[test]
    fn executables_and_macros_keep_their_edges_to_tests() {
        // A test may import an executable's module (it runs the built binary), and a macro's expansions are plain code.
        let s = swift(r#".target(name: "Core"), .executableTarget(name: "Tool", dependencies: ["Core"]), .macro(name: "Macros"), .testTarget(name: "ToolTests", dependencies: ["Tool", "Macros"])"#);
        assert!(s.visible("Tests/ToolTests/T.swift", "Sources/Tool/M.swift"));
        assert!(s.visible("Tests/ToolTests/T.swift", "Sources/Macros/Q.swift"));
        assert!(s.visible("Sources/Tool/M.swift", "Sources/Core/C.swift"));
        assert!(!s.visible("Sources/Tool/M.swift", "Tests/ToolTests/T.swift"));
    }

    #[test]
    fn a_file_under_two_target_paths_is_not_narrowed() {
        // Overlapping paths: the file may belong to the test target or to the library, so the edge is kept.
        let s = swift(r#".target(name: "Feature", path: "Sources/Feature", dependencies: shared), .testTarget(name: "FeatureTests", path: "Sources/Feature/Tests", dependencies: ["Feature"])"#);
        assert!(s.visible("Sources/Feature/A.swift", "Sources/Feature/Tests/B.swift"));
    }

    #[test]
    fn a_runtime_lookup_from_source_does_not_reach_a_test_class() {
        // A name a non-test file looks up at run time cannot be a class of a test target, but test code may look one up.
        let a = swift(PKG);
        let mut idx = Index::default();
        idx.files.insert("Tests/FeatureTests/W.swift".to_string());
        idx.provides.insert("n:Worker".to_string(), vec!["Tests/FeatureTests/W.swift".to_string()]);
        assert!(!a.resolve("Sources/Feature/A.swift", "rt:Worker", &idx).contains(&"Tests/FeatureTests/W.swift".to_string()));
        assert!(!a.resolve("Sources/Core/A.swift", "rt:Worker", &idx).contains(&"Tests/FeatureTests/W.swift".to_string()));
        assert!(a.resolve("Tests/FeatureTests/B.swift", "rt:Worker", &idx).contains(&"Tests/FeatureTests/W.swift".to_string()));
    }

    #[test]
    fn unknown_files_are_unchanged() {
        let open = swift(r#".target(name: "Feature", dependencies: shared), .testTarget(name: "FeatureTests", dependencies: ["Feature"])"#);
        assert!(open.visible("Scripts/run.swift", "Tests/FeatureTests/B.swift"));
        assert!(open.visible("Tests/FeatureTests/B.swift", "Scripts/run.swift"));
        assert!(open.visible("Sources/Feature/A.swift", "Scripts/run.swift"));
        assert!(open.visible("Scripts/run.swift", "Sources/Feature/A.swift"));
    }

    #[test]
    fn objc_imports_cover_every_way_to_name_another_target() {
        let src = "#import <Foundation/Foundation.h>\n#import <Core/Core.h>\n#include \"util/helpers.h\"\n  #  import \"Feature.h\"\n@import Core;\n@import Core.Sub;\n#import \"Core-Swift.h\"\n#import <Mixed/Mixed-Swift.h>\n// #import \"commented.h\"\n";
        let got = native_imports(src);
        for want in ["mod:Foundation", "mod:Core", "hdr:Core/Core.h", "hdr:util/helpers.h", "hdr:Feature.h", "mod:Mixed", "hdr:Core-Swift.h"] {
            assert!(got.contains(want), "{want} in {got:?}");
        }
        assert!(!got.contains("mod:util"), "a quoted path is not a module");
    }

    #[test]
    fn objc_test_files_are_found_by_their_methods() {
        let a = swift(PKG);
        let t = |rel: &str, src: &str| a.extract(rel, src).is_test;
        let case = "@interface FeatureTests : XCTestCase\n@end\n@implementation FeatureTests\n- (void)testIt { }\n@end\n";
        assert!(t("Tests/FeatureTests/A.m", case));
        assert!(t("Tests/FeatureTests/A.mm", "@implementation X\n-(void)test_snake_case{}\n@end"));
        assert!(t("Tests/FeatureTests/A.m", "@interface PayTests : BaseCase\n@end\n@implementation PayTests\n- ( void ) testPay\n{ }\n@end"));
        // A named XCTestCase subclass counts even when the methods come from elsewhere; a base class does not.
        assert!(t("Tests/FeatureTests/A.m", "@interface FooTests : XCTestCase\n@end\n@implementation FooTests\n@end"));
        assert!(!t("Tests/FeatureTests/Base.m", "@interface BaseCase : XCTestCase\n@end\n@implementation BaseCase\n- (void)setUp {}\n@end"));
        // Only inside a test target, and only a method that returns void and starts with `test`.
        assert!(!t("Sources/Feature/A.m", case), "a source target holds no tests");
        assert!(!t("Tests/FeatureTests/A.m", "@implementation X\n- (int)testValue { return 1; }\n- (void)contest {}\n@end"));
    }

    #[test]
    fn a_comment_between_implementation_tokens_does_not_hide_the_class() {
        let names = |s: &str| objc_runtime_names(s);
        assert!(names("@implementation /* note */ Worker\n@end\n").contains("rt:Worker"));
        assert!(names("@implementation // note\n Worker\n@end\n").contains("rt:Worker"));
        // A string keeps its slashes.
        assert!(names("__attribute__((objc_runtime_name(\"M.A//B\")))\n@interface H : NSObject\n@end\n").contains("rt:A//B"));
    }

    #[test]
    fn a_comment_scanner_slip_never_hides_a_class() {
        let names = |s: &str| objc_runtime_names(s);
        // A C++ raw string holds a quote and `/*`, and no `*/` follows.
        assert!(names("const char *s = R\"(\" /*)\";\n@implementation Worker\n@end\n").contains("rt:Worker"));
        // The preprocessor joins a continued line comment with the next line before it looks for `/*`.
        assert!(names("// continued comment \\\nignored /*\n@implementation Worker\n@end\n").contains("rt:Worker"));
        // An unterminated block comment.
        assert!(names("/* open\n@implementation Worker\n@end\n").contains("rt:Worker"));
    }

    #[test]
    fn objc_filters_name_the_implemented_classes_but_not_categories() {
        let src = "@implementation A\n@end\n@implementation B {\n int x;\n}\n@end\n@implementation A (Extra)\n@end\n";
        assert_eq!(objc_classes(src), vec!["A", "B"]);
    }

    #[test]
    fn native_fingerprint_ignores_comments_but_not_strings_or_line_structure() {
        let fp = |s: &str| fp_native("a.m", s);
        assert_eq!(fp("// c\nint f(void) { return 1; } /* x */\n"), fp("int f(void)\n{\n    return 1;\n}\n"));
        assert_ne!(fp("NSString *a = @\"x // y\";"), fp("NSString *a = @\"x\";"));
        assert_ne!(fp("char c = '\"';"), fp("char c = 'x';"));
        // A directive ends at its newline: joining the next line onto it changes the program, though the tokens match.
        let two = "#define LIMIT 5\nint f(void) { return LIMIT; }\n";
        let one = "#define LIMIT 5 int f(void) { return LIMIT; }\n";
        assert_eq!(fp_clike(two, &C_STYLE), fp_clike(one, &C_STYLE), "a plain scanner cannot tell these apart");
        assert_ne!(fp(two), fp(one));
        // A continued directive is one line; a trailing comment does not hide the line end.
        assert_eq!(fp("#define M(x) \\\n  ((x) + 1)\nint a;"), fp("#define M(x) \\\n  ((x) + 1) // note\nint a;"));
        assert_ne!(fp("#define M 1 // note\nint a;"), fp("#define M 1 int a;"));
        // Raw string literals in C++ confuse a C scanner, so those files hash their bytes.
        assert_ne!(fp_native("a.mm", "auto s = R\"(say \"hi\" // x)\";"), fp_native("a.mm", "auto s = R\"(say \"hi\" // y)\";"));
        let _ = fp("int x = '"); // an unterminated literal must not panic
    }

    #[test]
    fn a_literal_lookup_reaches_a_file_that_only_extends_the_class() {
        let a = swift(PKG);
        let mut idx = Index::default();
        idx.files.insert("Sources/Kit/WorkerExt.swift".to_string());
        idx.provides.insert("ext:Worker".to_string(), vec!["Sources/Kit/WorkerExt.swift".to_string()]);
        assert_eq!(a.looked_up("Worker", &idx), vec!["Sources/Kit/WorkerExt.swift"]);
        assert!(a.looked_up("Other", &idx).is_empty());
    }

    #[test]
    fn a_literal_lookup_reaches_an_extension_of_a_renamed_class() {
        let a = swift(PKG);
        let mut idx = Index::default();
        for f in ["Sources/Kit/Worker.swift", "Sources/Kit/WorkerExt.swift"] {
            idx.files.insert(f.to_string());
        }
        // `@objc(Worker) class InternalWorker`: the runtime knows `Worker`, the extension says `InternalWorker`.
        idx.provides.insert("n:Worker".to_string(), vec!["Sources/Kit/Worker.swift".to_string()]);
        idx.provides.insert("rtalias:Worker:InternalWorker".to_string(), vec!["Sources/Kit/Worker.swift".to_string()]);
        idx.provides.insert("ext:InternalWorker".to_string(), vec!["Sources/Kit/WorkerExt.swift".to_string()]);
        assert_eq!(a.looked_up("Worker", &idx), vec!["Sources/Kit/Worker.swift", "Sources/Kit/WorkerExt.swift"]);
    }

    #[test]
    fn objc_headers_resolve_relative_and_by_suffix() {
        let a = swift(PKG);
        let mut idx = Index::default();
        for f in ["Sources/Core/include/Core.h", "Sources/Core/Core.m", "Sources/Feature/Feature.m", "Sources/Feature/util/h.h", "Sources/Core/include/Core/Umbrella.h"] {
            idx.files.insert(f.to_string());
        }
        assert_eq!(a.resolve("Sources/Feature/Feature.m", "hdr:Core.h", &idx), vec!["Sources/Core/include/Core.h"]);
        assert_eq!(a.resolve("Sources/Feature/Feature.m", "hdr:util/h.h", &idx), vec!["Sources/Feature/util/h.h"]);
        assert_eq!(a.resolve("Sources/Feature/Feature.m", "hdr:Core/Umbrella.h", &idx), vec!["Sources/Core/include/Core/Umbrella.h"]);
        assert!(a.resolve("Sources/Feature/Feature.m", "hdr:Foundation/Foundation.h", &idx).is_empty(), "system headers are not files here");
        assert_eq!(a.resolve("Sources/Feature/Feature.m", "mod:Core", &idx).len(), 3, "a module is every file of its target");
    }

    #[test]
    fn modulemaps_and_cxx_sources_are_owned_inside_targets_only() {
        let a = swift(PKG);
        for f in ["Sources/Core/include/module.modulemap", "Sources/Core/x.hh", "Sources/Core/x.cxx"] {
            assert!(a.owns(f), "{f}");
        }
        assert!(!a.owns("Other/x.m"), "outside any target");
    }

    #[test]
    fn processes_started_from_objective_c_are_seen() {
        let a = swift(PKG);
        for src in ["NSTask *t = [NSTask new];", "FILE *f = popen(\"ls\", \"r\");", "system(\"ls\");", "NSPipe *p = [NSPipe pipe];"] {
            assert!(a.spawns_processes(src), "{src}");
        }
        assert!(!a.spawns_processes("[self.system update]; int filesystem = 1;"));
    }

    #[test]
    fn a_long_filter_list_is_split_into_commands_windows_can_spawn() {
        let a = swift(PKG);
        // No files on disk: each test selects by target, so name many targets' worth of long filters.
        let dir = tempfile::tempdir().unwrap();
        let tests: Vec<String> = (0..1500)
            .map(|i| {
                let rel = format!("Tests/FeatureTests/T{i}.swift");
                std::fs::create_dir_all(dir.path().join("Tests/FeatureTests")).unwrap();
                std::fs::write(dir.path().join(&rel), format!("final class AVeryDescriptiveSuiteName{i}Tests {{}}")).unwrap();
                rel
            })
            .collect();
        let a = Swift { abs: dir.path().to_path_buf(), ..a };
        let commands = a.run_commands(&tests, false);
        assert!(commands.len() > 1);
        assert!(commands.iter().all(|c| c.argv.iter().map(|x| x.len() + 1).sum::<usize>() < 32_000));
        let filters: usize = commands.iter().map(|c| c.argv.iter().filter(|x| *x == "--filter").count()).sum();
        assert_eq!(filters, 1500);

        // A long `[runner] swift` counts against the same limit.
        let long = std::iter::once("swift".to_string()).chain((0..500).map(|i| format!("-Xswiftc=-DFLAG_{i}"))).collect();
        let a = Swift { test_cmd: long, ..a };
        let commands = a.run_commands(&tests, false);
        assert!(commands.iter().all(|c| c.argv.iter().map(|x| x.len() + 3).sum::<usize>() < 32_767));
        let filters: usize = commands.iter().map(|c| c.argv.iter().filter(|x| *x == "--filter").count()).sum();
        assert_eq!(filters, 1500);
    }

    #[cfg(unix)]
    #[test]
    fn a_stalled_bundle_build_is_given_up() {
        let started = std::time::Instant::now();
        assert!(succeed_within(&["sleep", "20"], Path::new("."), Duration::from_millis(300)).is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unknown_bundles_leave_a_report_without_the_test_file_unmapped() {
        let dir = tempfile::tempdir().unwrap();
        let codecov = dir.path().join(".build/debug/codecov");
        std::fs::create_dir_all(&codecov).unwrap();
        // An extra runner flag means the bundles are not built, so only `swift test`'s own report is read.
        let a = swift(r#".target(name: "Core"), .testTarget(name: "ATests"), .testTarget(name: "BTests")"#);
        let a = Swift { abs: dir.path().to_path_buf(), test_cmd: vec!["swift".into(), "test".into(), "-v".into()], ..a };
        let run = a.swift_test_coverage("Tests/ATests/ATests.swift", dir.path()).unwrap();
        std::fs::write(codecov.join("p.json"), r#"{"data":[{"files":[]}]}"#).unwrap();
        assert!((run.parse)().unwrap().unmapped);
    }

    #[test]
    fn a_hyphenated_target_is_filtered_by_its_module_name() {
        let a = swift(r#".target(name: "Core"), .testTarget(name: "Feature-Tests", dependencies: ["Core"])"#);
        let cmds = a.run_commands(&["Tests/Feature-Tests/A.swift".to_string()], false);
        let argv = &cmds[0].argv;
        assert!(argv.iter().any(|x| x.starts_with("Feature_Tests.")), "SwiftPM matches the c99 module name: {argv:?}");
        assert!(!argv.iter().any(|x| x.contains("Feature-Tests")), "{argv:?}");
    }

    #[test]
    fn versioned_manifests_trigger_a_full_run_and_are_not_sources() {
        let a = swift(PKG);
        assert!(!a.owns("Package@swift-5.9.swift") && !a.owns("Package.swift"));
        assert!(a.full_run_triggers().iter().any(|g| g == "Package@swift-*.swift"), "{:?}", a.full_run_triggers());
    }

    #[test]
    fn path_dependencies_are_the_local_packages() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("app")).unwrap();
        std::fs::write(
            dir.path().join("app/Package.swift"),
            r#"let package = Package(name: "P", dependencies: [.package(path: "../Sibling"), .package(name: "V", path: "Vendor/Lib"), .package(url: "https://x/y", from: "1.0.0"), .package(path: "../../outside")], targets: [])"#,
        )
        .unwrap();
        let a = Swift { root: "app".into(), ..swift("") };
        assert_eq!(a.path_dependencies(dir.path()), vec!["Sibling", "app/Vendor/Lib"], "a package outside the repository cannot change in it");
        // A path the manifest computes could be anywhere.
        std::fs::write(dir.path().join("app/Package.swift"), "let package = Package(name: \"P\", dependencies: [.package(path: libs)], targets: [])").unwrap();
        assert_eq!(a.path_dependencies(dir.path()), vec![""]);
    }

    #[test]
    fn local_path_dependencies_trigger_a_full_run() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("app")).unwrap();
        std::fs::write(
            dir.path().join("app/Package.swift"),
            r#"let package = Package(name: "P", dependencies: [.package(path: "../Sibling"), .package(name: "V", path: "Vendor/Lib"), .package(url: "https://x/y", from: "1.0.0"), .package(path: "../../outside")], targets: [])"#,
        )
        .unwrap();
        let a = Swift { root: "app".into(), abs: dir.path().to_path_buf(), ..swift("") };
        let t = a.full_run_triggers();
        assert!(t.iter().any(|g| g == "Sibling/**") && t.iter().any(|g| g == "app/Vendor/Lib/**"), "{t:?}");
        assert!(!t.iter().any(|g| g.contains("outside")), "a package outside the repository cannot change in it: {t:?}");
        // A path the manifest computes could be anywhere.
        std::fs::write(dir.path().join("app/Package.swift"), "let package = Package(name: \"P\", dependencies: [.package(path: libs)], targets: [])").unwrap();
        assert!(a.full_run_triggers().iter().any(|g| g == "**"));
    }

    #[test]
    fn resources_belong_to_their_target() {
        let a = swift(r#".target(name: "Core", resources: [.process("Fixtures"), .copy("data.bin")]), .target(name: "Plain"), .testTarget(name: "CoreTests", dependencies: ["Core"])"#);
        for owned in [
            "Sources/Core/Assets.xcassets/Contents.json",
            "Sources/Core/en.lproj/Localizable.strings",
            "Sources/Core/Model.xcdatamodeld/M.xcdatamodel/contents",
            "Sources/Core/Fixtures/a.json",
            "Sources/Core/data.bin",
            "Sources/Plain/Main.storyboard",
        ] {
            assert!(a.owns(owned), "{owned}");
        }
        assert!(!a.owns("Sources/Core/notes.md") && !a.owns("Sources/Plain/a.json"), "undeclared files are not resources");
        let mut idx = Index::default();
        idx.files.extend(["Sources/Core/Fixtures/a.json".to_string(), "Sources/Core/Core.swift".to_string(), "Sources/Plain/Main.storyboard".to_string()]);
        let got = a.resolve("Tests/CoreTests/T.swift", "mod:Core", &idx);
        assert!(got.contains(&"Sources/Core/Fixtures/a.json".to_string()), "a test of the target reaches its resources: {got:?}");
        let e = a.extract("Sources/Core/Fixtures/a.json", "{\"x\": 1}");
        assert!(!e.is_test && e.imports.is_empty());
        assert_ne!(a.fingerprint("Sources/Core/Fixtures/a.json", "{\"x\":1}"), a.fingerprint("Sources/Core/Fixtures/a.json", "{\"x\":2}"));
    }
}
