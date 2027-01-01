use crate::pathdeps;
use crate::util::re;
use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use trimtest_core::{Adapter, Command, CoverageRun, Covered, Extracted, Index, Unit};
use trimtest_graph::rust_units;

/// What matters from one `Cargo.toml`.
#[derive(Clone, Debug, Default)]
pub struct CrateInfo {
    /// Package name (what `-p` takes).
    pub name: String,
    /// Library crate name used in `use name::...` (`[lib] name`, else the package name with `-` -> `_`).
    pub lib_name: String,
    /// Cargo auto-discovers `tests/*.rs` unless `autotests = false`.
    pub autotests: bool,
    /// Explicit `[[test]]` targets.
    pub tests: Vec<TestTarget>,
    /// Explicit `[[bin]]` source paths (crate-relative). Such a file is a binary, whatever directory it sits in.
    pub bins: Vec<String>,
    /// `[lib] proc-macro = true`: its expansion is invisible to line coverage.
    pub proc_macro: bool,
    /// Names of every dependency (any table), as written in the manifest.
    pub deps: Vec<String>,
    /// Renamed dependencies: the identifier code writes (`foo`, with `-` as `_`) -> the package it names
    /// (`foo = { package = "bar", path = ".." }`).
    pub renames: BTreeMap<String, String>,
    /// `[lib] path` (crate-relative, normalised), when the library root is not `src/lib.rs`.
    pub lib_path: Option<String>,
    /// Explicit `[[bench]]` and `[[example]]` source paths (crate-relative).
    pub extra_targets: Vec<String>,
    /// The build script, crate-relative (`build.rs` unless `package.build` says otherwise).
    pub build: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct TestTarget {
    pub name: String,
    /// Path relative to the crate directory (defaults to `tests/<name>.rs`).
    pub path: String,
    pub features: Vec<String>,
}

/// Doc comments stay in the fingerprint: `cargo test` runs the examples inside them.
const RUST_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: true,
    backtick_strings: false,
    triple_quotes: false,
    rust_raw: true,
    zig_multiline: false,
    single_quote: SingleQuote::RustChar,
    keep_comment: |c| c.starts_with("///") || c.starts_with("//!") || c.starts_with("/**") || c.starts_with("/*!"),
};

/// The crates every other one uses without naming them: their prelude, and the macros and operators built on them.
const STD_CRATES: &[&str] = &["core", "alloc", "std"];

pub struct Rust {
    pub root: String,
    /// crate dir (repo-relative) -> manifest facts
    pub crates: BTreeMap<String, CrateInfo>,
    /// Lazily built: files whose use line coverage cannot prove.
    pub opaque: OnceLock<Arc<BTreeSet<String>>>,
    /// Lazily built: `(lib_a|lib_b)::path` references in expressions.
    pub expr: OnceLock<Option<Regex>>,
}

/// `src` with comments and string contents replaced by spaces, byte for byte, so offsets stay valid.
fn blank_literals(src: &str) -> String {
    let b = src.as_bytes();
    let n = b.len();
    let mut blank = vec![b' '; n];
    let mut i = 0;
    while i < n {
        let c = b[i];
        if b[i..].starts_with(b"//") {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i..].starts_with(b"/*") {
            i = b[i + 2..].windows(2).position(|w| w == b"*/").map(|e| i + 2 + e + 2).unwrap_or(n);
        } else if let Some(end) = raw_string_end(b, i) {
            i = end;
        } else if b[i..].starts_with(b"'\"'") {
            i += 3;
        } else if b[i..].starts_with(b"'\\\"'") {
            i += 4;
        } else if c == b'"' {
            i += 1;
            while i < n && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
        } else {
            blank[i] = c;
            i += 1;
        }
    }
    String::from_utf8_lossy(&blank).to_string()
}

/// Where the raw string (`r"..."`, `r#"..."#`, `br"..."`) that starts at `i` ends.
fn raw_string_end(b: &[u8], i: usize) -> Option<usize> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    // The `r` of `br` and `cr` follows a letter; that of any other word is not a prefix.
    let prefixed = i > 0 && matches!(b[i - 1], b'b' | b'c') && (i < 2 || !word(b[i - 2]));
    if b[i] != b'r' || (i > 0 && word(b[i - 1]) && !prefixed) {
        return None;
    }
    let hashes = b[i + 1..].iter().take_while(|c| **c == b'#').count();
    let open = i + 1 + hashes;
    if b.get(open) != Some(&b'"') {
        return None;
    }
    let close: Vec<u8> = std::iter::once(b'"').chain(std::iter::repeat_n(b'#', hashes)).collect();
    Some(b[open + 1..].windows(close.len()).position(|w| w == close).map_or(b.len(), |e| open + 1 + e + close.len()))
}

/// Number of enclosing inline `mod name { ... }` blocks at each byte offset (strings and comments
/// blanked first). `super::` inside `mod tests { use super::*; }` names the file's own module, not
/// the file's parent.
fn inline_mod_depths(src: &str) -> Vec<u8> {
    let n = src.len();
    let text = blank_literals(src);
    let mod_open = Regex::new(r"\bmod\s+\w+\s*$").unwrap();
    let mut depths = vec![0u8; n];
    let mut stack: Vec<bool> = Vec::new();
    let mut mods = 0u8;
    for (i, ch) in text.char_indices() {
        if i < n {
            depths[i] = mods;
        }
        match ch {
            '{' => {
                let is_mod = mod_open.is_match(&text[..i]);
                stack.push(is_mod);
                if is_mod {
                    mods = mods.saturating_add(1);
                }
            }
            '}' if stack.pop() == Some(true) => {
                mods = mods.saturating_sub(1);
            }
            _ => {}
        }
    }
    depths
}

/// Rewrite a `super::...` / `self::...` path seen inside `depth` inline modules: those first
/// consume the inline nesting. `None` = it names a module of this very file (no edge needed).
fn adjust_relative(path: &str, depth: usize) -> Option<String> {
    if let Some(rest) = path.strip_prefix("self::") {
        return (depth == 0).then(|| path.to_string()).or_else(|| {
            let _ = rest;
            None
        });
    }
    // A `super` can be the last segment too: `use super::*` expands to the bare path `super`.
    let segs: Vec<&str> = path.split("::").collect();
    let supers = segs.iter().take_while(|s| **s == "super").count();
    if supers == 0 {
        return Some(path.to_string());
    }
    if supers <= depth {
        return None;
    }
    let mut out = vec!["super"; supers - depth];
    out.extend(segs[supers..].iter().copied());
    Some(out.join("::"))
}

/// `#[test]`, `#[cfg(test)]`, `#[tokio::test]`...
fn inline_tests(src: &str) -> bool {
    static TEST: OnceLock<Regex> = OnceLock::new();
    re(&TEST, r"#\[(?:cfg\(test\)|cfg\(all\(test|(?:\w+::)*test(?:\(.*\))?)\]").is_match(src)
}

/// Doc comments with a runnable code fence: `cargo test` runs them as doctests.
fn doc_tests(src: &str) -> bool {
    static DOC: OnceLock<Regex> = OnceLock::new();
    static INCLUDED: OnceLock<Regex> = OnceLock::new();
    re(&DOC, r"(?m)^\s*//[/!]\s*```\s*(?:rust|no_run|should_panic|edition\d+|,)*\s*$").is_match(src)
        // `#![doc = include_str!("../README.md")]`: the README's fences are doctests of this file.
        || re(&INCLUDED, r"\bdoc\s*=\s*include_str!").is_match(src)
}

/// Where a crate's module tree starts: the directory `mod x;` and `crate::x` resolve below, and the file names
/// that are the crate root there.
struct Layout {
    src: String,
    roots: Vec<String>,
}

/// The text between the bracket at `open` and its match (strings skipped), and the offset after it.
fn balanced(src: &str, open: usize) -> Option<(&str, usize)> {
    let b = src.as_bytes();
    let (mut depth, mut i) = (0i32, open);
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&src[open + 1..i], i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Split macro arguments at top-level commas.
fn split_args(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let (mut depth, mut start, mut i, mut out) = (0i32, 0usize, 0usize, Vec::new());
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out.into_iter().map(str::trim).filter(|a| !a.is_empty()).collect()
}

/// What an `include!`-family argument names.
enum Included {
    /// A path relative to the including file.
    Relative(String),
    /// A path below the crate directory (`concat!(env!("CARGO_MANIFEST_DIR"), "/x")`).
    Manifest(String),
    /// Written by `build.rs` into `OUT_DIR`: a build script change is already a full-run trigger.
    Generated,
    /// Anything else computed: it may name any project file.
    Unknown,
}

fn included_path(arg: &str) -> Included {
    static LIT: OnceLock<Regex> = OnceLock::new();
    static ENV: OnceLock<Regex> = OnceLock::new();
    let lit = re(&LIT, r#"^"((?:[^"\\]|\\.)*)"$"#);
    if let Some(c) = lit.captures(arg) {
        return Included::Relative(c[1].to_string());
    }
    let Some(inner) = arg.strip_prefix("concat!").map(str::trim_start).and_then(|r| balanced(r, 0)).map(|(i, _)| i) else { return Included::Unknown };
    let env = re(&ENV, r#"(?s)^env!\(\s*"(\w+)"\s*(?:,.*)?\)$"#);
    let (mut manifest, mut text) = (false, String::new());
    for (n, part) in split_args(inner).into_iter().enumerate() {
        if let Some(c) = lit.captures(part) {
            text.push_str(&c[1]);
        } else if let Some(c) = env.captures(part) {
            match &c[1] {
                "OUT_DIR" => return Included::Generated,
                "CARGO_MANIFEST_DIR" if n == 0 => manifest = true,
                _ => return Included::Unknown,
            }
        } else {
            return Included::Unknown;
        }
    }
    if manifest {
        Included::Manifest(text)
    } else {
        Included::Relative(text)
    }
}

/// Expand `a::{b::C, d as e, self}` into full paths.
pub fn expand_use(tree: &str) -> Vec<String> {
    fn split_top(s: &str) -> Vec<&str> {
        let (mut depth, mut start, mut parts) = (0i32, 0usize, Vec::new());
        for (i, c) in s.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(&s[start..]);
        parts
    }
    fn go(prefix: &str, s: &str, out: &mut Vec<String>) {
        let s = s.trim();
        if s.is_empty() {
            return;
        }
        let j = |p: &str, item: &str| {
            if p.is_empty() {
                item.to_string()
            } else if item.is_empty() {
                p.to_string()
            } else {
                format!("{p}::{item}")
            }
        };
        if let Some(i) = s.find('{') {
            let head = s[..i].trim().trim_end_matches("::");
            // Text that only looks like a tree (a sentence in a string) can close a brace before it opens one.
            let end = s.rfind('}').filter(|end| *end > i).unwrap_or(s.len());
            let np = j(prefix, head);
            for part in split_top(&s[i + 1..end]) {
                go(&np, part, out);
            }
        } else {
            let item = s.split(" as ").next().unwrap_or(s).trim().trim_end_matches("::*").trim_end_matches('*').trim_end_matches("::");
            let full = if item == "self" { prefix.to_string() } else { j(prefix, item) };
            out.push(full);
        }
    }
    let mut out = Vec::new();
    go("", tree, &mut out);
    out
}

/// Makes `cargo llvm-cov` report the files of `left_out_by_default` too.
const REPORT_ALL: &str = "--no-default-ignore-filename-regex";

/// Does the installed `cargo llvm-cov` know `REPORT_ALL` (0.7 and later)? It refuses an option it does not know.
fn can_report_all() -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    *KNOWN.get_or_init(|| {
        let argv = ["cargo", "llvm-cov", REPORT_ALL, "--version"].map(String::from);
        trimtest_core::proc::output_with_timeout(&mut trimtest_core::proc::command(&argv, Path::new(".")), std::time::Duration::from_secs(30)).is_ok_and(|o| o.status.success())
    })
}

/// Files that `cargo llvm-cov` leaves out of its report by default, whatever runs in them: everything below a `tests`,
/// `benches` or `examples` directory, and files named `tests.rs`, `*_tests.rs` or `*-tests.rs`.
fn left_out_by_default(rel: &str) -> bool {
    let (dirs, file) = rel.rsplit_once('/').unwrap_or(("", rel));
    dirs.split('/').any(|c| matches!(c, "tests" | "benches" | "examples")) || file == "tests.rs" || file.ends_with("_tests.rs") || file.ends_with("-tests.rs")
}

impl Rust {
    /// Is this the workspace of the standard library itself? An ordinary project can have a crate called `core`.
    fn holds_std(&self) -> bool {
        STD_CRATES.iter().all(|n| self.crates.values().any(|c| c.name == *n))
    }
    fn crate_of(&self, rel: &str) -> Option<(&String, &CrateInfo)> {
        self.crates.iter().filter(|(d, _)| under_root(d, rel)).max_by_key(|(d, _)| d.len())
    }

    /// Files coverage cannot vouch for: constants/statics and macros are folded into callers, and
    /// `cargo llvm-cov` leaves some files out unless told otherwise (see `left_out_by_default`).
    fn opaque_files(&self, abs_root: &Path) -> Arc<BTreeSet<String>> {
        self.opaque
            .get_or_init(|| {
                let re = Regex::new(r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+(?:mut\s+)?[A-Z_0-9]+\s*:|\bmacro_rules!|\binclude_(?:str|bytes)!|(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum|trait|type|union)\s+\w|(?m)^\s*(?:unsafe\s+)?impl\b|#\[derive").unwrap();
                // Proc-macro crates and the crates that use them: expansion is not visible to line coverage.
                let pm: BTreeSet<&str> = self.crates.values().filter(|c| c.proc_macro).flat_map(|c| [c.name.as_str(), c.lib_name.as_str()]).collect();
                let pm_dirs: Vec<&String> = self.crates.iter().filter(|(_, c)| c.proc_macro || c.deps.iter().any(|d| pm.contains(d.as_str()) || pm.contains(d.replace('-', "_").as_str()))).map(|(d, _)| d).collect();
                let mut set = BTreeSet::new();
                let walker = ignore::WalkBuilder::new(abs_root)
                    .hidden(false)
                    .require_git(false)
                    .filter_entry(|e| !trimtest_core::select::skip_entry(e))
                    .build();
                for e in walker.flatten() {
                    let Ok(rel) = e.path().strip_prefix(abs_root) else { continue };
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    if !rel.ends_with(".rs") {
                        continue;
                    }
                    if left_out_by_default(&rel) || pm_dirs.iter().any(|d| under_root(d, &rel)) || std::fs::read_to_string(e.path()).map(|t| re.is_match(&t)).unwrap_or(false) {
                        set.insert(rel);
                    }
                }
                Arc::new(set)
            })
            .clone()
    }

    /// Test-only code: an integration test, a file under `tests/`, `benches/` or `examples/` (examples are built
    /// executables), or an explicit `[[test]]` target. Only the build makes these, so a process runs them only from
    /// build output (see `runs_only_when_built`). An explicit `[[bin]]` is never test-only, even under `examples/`:
    /// a test starts it with `CARGO_BIN_EXE_*`, which needs no build output lookup.
    fn test_only(&self, rel: &str) -> bool {
        let Some((dir, info)) = self.crate_of(rel) else { return false };
        let in_crate = strip_root(dir, rel);
        if info.bins.iter().any(|b| b == in_crate) {
            return false;
        }
        self.test_target(rel).is_some() || in_crate.split('/').next().is_some_and(|c| matches!(c, "tests" | "benches" | "examples"))
    }

    /// The module tree `from` belongs to. A `[lib] path` outside `src/` moves the library's tree; binaries keep `src/`.
    fn layout(&self, dir: &str, info: &CrateInfo, from: &str) -> Layout {
        if let Some(lib) = &info.lib_path {
            let lib_dir = join(dir, parent(lib));
            if under_root(&lib_dir, from) {
                return Layout { src: lib_dir, roots: vec![lib.rsplit('/').next().unwrap_or(lib).to_string()] };
            }
        }
        Layout { src: join(dir, "src"), roots: vec!["lib.rs".into(), "main.rs".into()] }
    }

    /// Is this file the root of a cargo target, so its `mod x;` lines resolve beside it (not in a directory named
    /// after it)? The manifest decides: explicit `path`s, then cargo's own layout. A module of the same name deeper
    /// down (`src/tests/unit.rs`, `src/foo/main.rs`) is not one.
    fn target_root(&self, rel: &str) -> bool {
        let Some((dir, info)) = self.crate_of(rel) else { return false };
        let c = strip_root(dir, rel);
        if info.lib_path.as_deref() == Some(c) || info.build.as_deref() == Some(c) || info.bins.iter().chain(&info.extra_targets).any(|b| b == c) || info.tests.iter().any(|t| t.path == c) {
            return true;
        }
        if c == "src/main.rs" || (c == "src/lib.rs" && info.lib_path.is_none()) {
            return true;
        }
        let auto = |prefix: &str| {
            c.strip_prefix(prefix).is_some_and(|rest| match rest.split_once('/') {
                None => rest.ends_with(".rs"),
                Some((d, f)) => f == "main.rs" && !d.is_empty(),
            })
        };
        auto("src/bin/") || auto("benches/") || auto("examples/") || (info.autotests && auto("tests/"))
    }

    fn is_integration_test(&self, rel: &str) -> bool {
        self.test_target(rel).is_some()
    }

    /// Cargo test target (name, required features) a file is the root of: an explicit `[[test]]`
    /// path, or (unless `autotests = false`) `tests/x.rs` / `tests/x/main.rs`.
    fn test_target(&self, rel: &str) -> Option<(String, Vec<String>)> {
        let (dir, info) = self.crate_of(rel)?;
        let in_crate = strip_root(dir, rel);
        if let Some(t) = info.tests.iter().find(|t| t.path == in_crate) {
            return Some((t.name.clone(), t.features.clone()));
        }
        if !info.autotests {
            return None;
        }
        let rest = in_crate.strip_prefix("tests/")?;
        if !rest.contains('/') {
            return Some((stem(rest).to_string(), vec![]));
        }
        let (d, f) = rest.split_once('/')?;
        (f == "main.rs" && !d.contains('/')).then(|| (d.to_string(), vec![]))
    }

    /// Module path (segments below `src/`) a file defines.
    fn module_path(&self, rel: &str) -> Vec<String> {
        let Some((dir, info)) = self.crate_of(rel) else { return vec![] };
        let layout = self.layout(dir, info, rel);
        let prefix = format!("{}/", layout.src);
        let Some(rest) = rel.strip_prefix(&prefix) else { return vec![] };
        let rest = rest.strip_suffix(".rs").unwrap_or(rest);
        let mut segs: Vec<String> = rest.split('/').map(String::from).collect();
        match segs.last().map(String::as_str) {
            Some("mod") => {
                segs.pop();
            }
            Some(_) if segs.len() == 1 && layout.roots.iter().any(|r| stem(r) == segs[0]) => segs.clear(),
            _ => {}
        }
        if layout.src == join(dir, "src") && segs.first().map(String::as_str) == Some("bin") {
            return vec![];
        }
        segs
    }

    fn mod_file(l: &Layout, segs: &[String], idx: &Index) -> Vec<String> {
        let src_dir = l.src.as_str();
        let mut out = Vec::new();
        if segs.is_empty() {
            for f in &l.roots {
                let p = join(src_dir, f);
                if idx.has(&p) {
                    out.push(p);
                }
            }
            return out;
        }
        let base = join(src_dir, &segs.join("/"));
        for p in [format!("{base}.rs"), format!("{base}/mod.rs")] {
            if idx.has(&p) {
                out.push(p);
            }
        }
        out
    }

    fn resolve_path(l: &Layout, base: &[String], rest: &[String], explicit_crate: bool, idx: &Index) -> Vec<String> {
        let full: Vec<String> = base.iter().chain(rest.iter()).cloned().collect();
        for n in (base.len()..=full.len()).rev() {
            if n == base.len() && !explicit_crate && !base.is_empty() {
                return vec![];
            }
            let hit = Self::mod_file(l, &full[..n], idx);
            if !hit.is_empty() {
                return hit;
            }
        }
        vec![]
    }
}

impl Adapter for Rust {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "cargo".into()
        } else {
            format!("cargo@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        ext(rel) == "rs" && under_root(&self.root, rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        // Keep doc comments: they can contain doctests that `cargo test` runs.
        fp_clike(src, &RUST_STYLE)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static MOD: OnceLock<Regex> = OnceLock::new();
        static USE: OnceLock<Regex> = OnceLock::new();
        static CRATE: OnceLock<Regex> = OnceLock::new();
        let mut imports = Vec::new();
        if self.holds_std() {
            imports.push("std".to_string());
        }
        for c in re(&MOD, r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?mod[ \t]+(\w+)[ \t]*;").captures_iter(src) {
            imports.push(format!("mod:{}", &c[1]));
        }
        let depths = inline_mod_depths(src);
        let depth_at = |off: usize| depths.get(off).copied().unwrap_or(0) as usize;
        // Read twice. A line of a string that starts with "use" would otherwise run on to the next `;` and hide the
        // real `use` in between; the source as written still counts, for doctests in block comments.
        for text in [src, blank_literals(src).as_str()] {
            for c in re(&USE, r"(?ms)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?use[ \t]+(.*?);").captures_iter(text) {
                let d = depth_at(c.get(0).map(|m| m.start()).unwrap_or(0));
                for p in expand_use(&c[1]) {
                    if let Some(p) = adjust_relative(&p, d) {
                        imports.push(format!("use:{p}"));
                    }
                }
            }
        }
        for c in re(&CRATE, r"\bcrate::((?:\w+::)*\w+)").captures_iter(src) {
            imports.push(format!("use:crate::{}", &c[1]));
        }
        imports.sort();
        imports.dedup();
        // Paths written out in expressions need no `use`: `mycrate::parse()`, `super::helper()`,
        // `extern crate foo;`, `#[path = "x.rs"] mod y;`.
        let expr = self.expr.get_or_init(|| {
            // A renamed dependency is written under its new name.
            let names: Vec<String> =
                self.crates.values().flat_map(|c| std::iter::once(c.lib_name.clone()).chain(c.renames.keys().cloned())).collect::<BTreeSet<_>>().iter().map(|n| regex::escape(n)).collect();
            (!names.is_empty()).then(|| Regex::new(&format!(r"\b({})::((?:\w+::)*\w+)", names.join("|"))).unwrap())
        });
        if let Some(e) = expr {
            for c in e.captures_iter(src) {
                imports.push(format!("use:{}::{}", &c[1], &c[2]));
            }
        }
        static REL: OnceLock<Regex> = OnceLock::new();
        for c in re(&REL, r"\b((?:super::)+|self::)((?:\w+::)*\w+)").captures_iter(src) {
            let d = depth_at(c.get(0).map(|m| m.start()).unwrap_or(0));
            if let Some(p) = adjust_relative(&format!("{}{}", &c[1], &c[2]), d) {
                imports.push(format!("use:{p}"));
            }
        }
        static EXTERN: OnceLock<Regex> = OnceLock::new();
        for c in re(&EXTERN, r"(?m)^[ \t]*extern[ \t]+crate[ \t]+(\w+)").captures_iter(src) {
            imports.push(format!("use:{}", &c[1]));
        }
        static PATH: OnceLock<Regex> = OnceLock::new();
        for c in re(&PATH, r#"#\[path\s*=\s*"([^"]+)"\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*;"#).captures_iter(src) {
            imports.push(format!("path:{}", &c[1]));
        }
        imports.sort();
        imports.dedup();
        // Files read at compile time without a `use`.
        static INC: OnceLock<Regex> = OnceLock::new();
        let crate_dir = self.crate_of(rel).map(|(d, _)| d.clone()).unwrap_or_default();
        let mut reads: Vec<String> = Vec::new();
        for m in re(&INC, r"\binclude(?:_str|_bytes)?!\s*[(\[{]").find_iter(src) {
            let Some((args, _)) = balanced(src, m.end() - 1) else { continue };
            match split_args(args).first().map(|a| included_path(a)) {
                Some(Included::Relative(p)) => reads.extend(normalize(&join(parent(rel), &p))),
                Some(Included::Manifest(p)) => reads.extend(normalize(&join(&crate_dir, p.trim_start_matches('/')))),
                Some(Included::Generated) => {}
                Some(Included::Unknown) | None => imports.push(trimtest_core::adapter::ANY_SPEC.to_string()),
            }
        }
        imports.sort();
        imports.dedup();
        let is_test = inline_tests(src) || doc_tests(src) || self.is_integration_test(rel);
        Extracted { imports, provides: vec![], is_test, reads }
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        if ext(rel) != "rs" {
            return None;
        }
        Some(rust_units(src)?.into_iter().map(crate::util::raw_unit).collect())
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let Some((cdir, info)) = self.crate_of(from) else { return vec![] };
        let layout = self.layout(cdir, info, from);
        if let Some(name) = spec.strip_prefix("mod:") {
            let stem = stem(from);
            let root_like = stem == "mod" || self.target_root(from);
            let dir = if root_like { parent(from).to_string() } else { join(parent(from), stem) };
            return [join(&dir, &format!("{name}.rs")), join(&dir, &format!("{name}/mod.rs"))].into_iter().filter(|p| idx.has(p)).collect();
        }
        if let Some(p) = spec.strip_prefix("path:") {
            return normalize(&join(parent(from), p)).filter(|p| idx.has(p)).into_iter().collect();
        }
        if spec == "std" {
            return self
                .crates
                .iter()
                .filter(|(_, c)| STD_CRATES.contains(&c.name.as_str()))
                .map(|(d, c)| join(d, c.lib_path.as_deref().unwrap_or("src/lib.rs")))
                .filter(|p| idx.has(p) && p != from)
                .collect();
        }
        let Some(path) = spec.strip_prefix("use:") else { return vec![] };
        let parts: Vec<String> = path.split("::").map(String::from).collect();
        let me = self.module_path(from);
        match parts[0].as_str() {
            "crate" => Self::resolve_path(&layout, &[], &parts[1..], true, idx),
            "self" => Self::resolve_path(&layout, &me, &parts[1..], true, idx),
            "super" => {
                let mut base = me;
                let mut i = 0;
                while i < parts.len() && parts[i] == "super" {
                    base.pop();
                    i += 1;
                }
                Self::resolve_path(&layout, &base, &parts[i..], true, idx)
            }
            first => {
                // A renamed dependency (`foo = { package = "bar" }`) is written under the new name.
                let other = match info.renames.get(first) {
                    Some(pkg) => self.crates.iter().find(|(_, ci)| &ci.name == pkg),
                    None => self.crates.iter().find(|(_, ci)| ci.lib_name == first),
                };
                let local = Self::resolve_path(&layout, &me, &parts, false, idx);
                let Some((d, ci)) = other else { return local };
                let mut out = Self::resolve_path(&self.layout(d, ci, &join(d, "src/lib.rs")), &[], &parts[1..], true, idx);
                // A module of this crate named like the dependency shadows it in expressions: keep both edges.
                let shadow = {
                    let mut seg = me.clone();
                    seg.push(first.to_string());
                    !Self::mod_file(&layout, &seg, idx).is_empty()
                };
                if shadow {
                    out.extend(local);
                    out.sort();
                    out.dedup();
                }
                out
            }
        }
    }
    fn path_dependencies(&self, repo: &Path) -> Vec<String> {
        pathdeps::closure(self.crates.keys().cloned().chain([self.root.clone()]), |d| pathdeps::cargo(repo, d))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        // Names without a slash match at any depth. `.cargo/` has one, so it is anchored at this adapter's root.
        let mut t: Vec<String> = ["Cargo.toml", "Cargo.lock", "build.rs", "rust-toolchain", "rust-toolchain.toml"].iter().map(|s| s.to_string()).collect();
        t.extend([".cargo/config.toml", ".cargo/config"].iter().map(|f| join(&self.root, f)));
        t
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let cmd = |argv: Vec<String>| Command { cwd: self.root.clone(), argv };
        if all || self.crates.is_empty() {
            return vec![cmd(vec!["cargo".into(), "test".into(), "--workspace".into()])];
        }
        let mut whole: BTreeSet<String> = BTreeSet::new();
        // crate -> (targets, features they require)
        let mut integ: BTreeMap<String, (Vec<String>, BTreeSet<String>)> = BTreeMap::new();
        for t in tests {
            let Some((_, info)) = self.crate_of(t) else { continue };
            if let Some((target, features)) = self.test_target(t) {
                let e = integ.entry(info.name.clone()).or_default();
                e.0.push(target);
                e.1.extend(features);
            } else {
                whole.insert(info.name.clone());
            }
        }
        let mut cmds = Vec::new();
        for name in &whole {
            cmds.push(cmd(vec!["cargo".into(), "test".into(), "-p".into(), name.clone()]));
        }
        for (name, (targets, features)) in integ {
            if whole.contains(&name) {
                continue;
            }
            let mut argv: Vec<String> = vec!["cargo".into(), "test".into(), "-p".into(), name];
            for t in targets {
                argv.push("--test".into());
                argv.push(t);
            }
            if !features.is_empty() {
                argv.push("--features".into());
                argv.push(features.into_iter().collect::<Vec<_>>().join(","));
            }
            cmds.push(cmd(argv));
        }
        cmds
    }
    fn unrunnable(&self, tests: &[String]) -> Vec<String> {
        tests.iter().filter(|t| self.crate_of(t).is_none()).cloned().collect()
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: OnceLock<Regex> = OnceLock::new();
        re(&RE, r"CARGO_BIN_EXE|cargo_bin|assert_cmd|process::Command|\bCommand::new\(").is_match(src)
    }
    fn runs_only_when_built(&self, rel: &str) -> bool {
        self.test_only(rel)
    }
    /// Test-only files, and crate source files: a source file can hold unit tests that run `cargo` or a test binary.
    fn test_side(&self, rel: &str) -> bool {
        self.test_only(rel) || self.crate_of(rel).is_some_and(|(dir, _)| strip_root(dir, rel).starts_with("src/"))
    }
    /// A test that runs `cargo`, or finds its own binary (`current_exe`, a `target/` path), can run a test binary.
    /// A source file counts when it holds unit tests, or when it starts a process that looks for build output: a
    /// library helper that runs `cargo` is reached by the tests that call it. A process whose program is not a string
    /// literal (named at runtime, say from an environment variable) may be any test binary, so it counts too.
    /// Production code that mentions `cargo` without starting a process is not a finder.
    fn finds_build_output(&self, rel: &str, src: &str) -> bool {
        static RE: OnceLock<Regex> = OnceLock::new();
        (self.test_only(rel) || inline_tests(src) || self.spawns_processes(src))
            && re(&RE, r#"(?i)\bcargo\b|target[/\\]|\bcurrent_exe\b|\bdeps[/\\]|CARGO_TARGET_DIR|Command::new\(\s*[^"\s)]"#).is_match(src)
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        // Recordings made before the files of `left_out_by_default` were measured can miss tests: the suffix retires them.
        format!("{} (all files)", crate::util::tool_output(&["cargo", "llvm-cov", "--version"], &abs_root.join(&self.root)))
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let (cdir, info) = self.crate_of(test)?;
        let name = &info.name;
        // A file whose only tests are doctests has no harness `cargo llvm-cov` can filter to. When it has inline tests
        // too, the recording runs those but not the doctests, so what the doctests reach is only known statically.
        let mut doctests_too = false;
        if let Ok(src) = std::fs::read_to_string(abs_root.join(test)) {
            if doc_tests(&src) && !self.is_integration_test(test) {
                if !inline_tests(&src) {
                    return None;
                }
                doctests_too = true;
            }
        }
        let out = scratch.join("cov.json");
        let mut argv: Vec<String> = ["cargo", "llvm-cov", "--json", "--output-path"].iter().map(|s| s.to_string()).collect();
        argv.push(out.display().to_string());
        let report_all = can_report_all();
        argv.extend(report_all.then(|| REPORT_ALL.to_string()));
        argv.extend(["-p".to_string(), name.clone()]);
        if let Some((target, features)) = self.test_target(test) {
            argv.extend(["--test".to_string(), target]);
            if !features.is_empty() {
                argv.extend(["--features".to_string(), features.join(",")]);
            }
        } else {
            // Inline unit tests live in the crate's lib or bin test harness. A binary's own tests
            // (`src/main.rs`, `src/bin/x.rs`) are not part of the lib harness even when a lib exists.
            let in_crate = strip_root(cdir, test);
            if in_crate == "src/main.rs" {
                argv.extend(["--bin".to_string(), name.clone()]);
            } else if let Some(bin) = in_crate.strip_prefix("src/bin/") {
                let bin = bin.strip_suffix("/main.rs").map(String::from).unwrap_or_else(|| stem(bin).to_string());
                argv.extend(["--bin".to_string(), bin]);
            } else {
                let lib = info.lib_path.as_ref().map(|p| abs_root.join(cdir).join(p)).unwrap_or_else(|| abs_root.join(cdir).join("src/lib.rs"));
                argv.push(if lib.exists() { "--lib".into() } else { "--bins".into() });
                let m = self.module_path(test);
                if !m.is_empty() {
                    argv.push("--".into());
                    argv.push(format!("{}::", m.join("::")));
                }
            }
        }
        let root = abs_root.to_path_buf();
        let opaque_static = self.opaque_files(abs_root);
        // A procedural macro runs in the compiler, where nothing is measured.
        let macro_dirs: Vec<String> = self.crates.iter().filter(|(_, c)| c.proc_macro).map(|(d, _)| d.clone()).collect();
        // The JSON export above has no per-line data; the same profile re-exported as lcov has.
        let lcov = scratch.join("cov.lcov");
        let report: Vec<String> =
            ["cargo", "llvm-cov", "report", "--lcov", "--output-path"].iter().map(|s| s.to_string()).chain([lcov.display().to_string()]).chain(report_all.then(|| REPORT_ALL.to_string())).collect();
        Some(CoverageRun {
            before: Box::new(|| {}),
            steps: vec![(Command { cwd: self.root.clone(), argv }, vec![]), (Command { cwd: self.root.clone(), argv: report }, vec![])],
            parse: Box::new(move || {
                let text = std::fs::read_to_string(&out)?;
                let mut cov = Covered::default();
                cov.opaque.extend(opaque_static.iter().cloned());
                cov.extends_static = doctests_too;
                cov.unmeasured = opaque_static.iter().filter(|f| (!report_all && left_out_by_default(f)) || macro_dirs.iter().any(|d| under_root(d, f))).cloned().collect();
                for (f, covered, count) in crate::cov::llvm_cov_files(&text)? {
                    let Some(rel) = crate::cov::to_repo_rel(&root, &root, &f) else { continue };
                    cov.unmeasured.remove(&rel);
                    if covered > 0 {
                        cov.files.insert(rel.clone());
                    }
                    if count == 0 {
                        cov.opaque.insert(rel);
                    }
                }
                // Executed lines enable function-level selection. A file without them stays file-level. So does everything
                // when there are doctests: which functions those ran is not known.
                if let Some(text) = (!doctests_too).then(|| std::fs::read_to_string(&lcov).ok()).flatten() {
                    for (f, covered, _) in crate::cov::lcov_files(&text) {
                        let Some(rel) = crate::cov::to_repo_rel(&root, &root, &f) else { continue };
                        if !covered.is_empty() {
                            cov.lines.entry(rel).or_default().extend(covered);
                        }
                    }
                }
                Ok(cov)
            }),
        })
    }
}

/// Read a `Cargo.toml`. `None` for manifests without a `[package]` (virtual workspaces).
pub fn parse_crate(cargo_toml: &str) -> Option<CrateInfo> {
    let v: toml::Value = toml::from_str(cargo_toml).ok()?;
    let name = v.get("package")?.get("name")?.as_str()?.to_string();
    let lib_name = v.get("lib").and_then(|l| l.get("name")).and_then(|n| n.as_str()).map(String::from).unwrap_or_else(|| name.replace('-', "_"));
    let autotests = v.get("package").and_then(|p| p.get("autotests")).and_then(|a| a.as_bool()).unwrap_or(true);
    let tests = v
        .get("test")
        .and_then(|t| t.as_array())
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let tname = t.get("name")?.as_str()?.to_string();
            let path = t.get("path").and_then(|p| p.as_str()).map(String::from).unwrap_or_else(|| format!("tests/{tname}.rs"));
            let features = t.get("required-features").and_then(|f| f.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            Some(TestTarget { name: tname, path, features })
        })
        .collect();
    let proc_macro = v.get("lib").and_then(|l| l.get("proc-macro").or_else(|| l.get("proc_macro"))).and_then(|b| b.as_bool()).unwrap_or(false);
    let mut deps: Vec<String> = Vec::new();
    let mut renames: BTreeMap<String, String> = BTreeMap::new();
    for table in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(t) = v.get(table).and_then(|t| t.as_table()) {
            collect_deps(t, &mut deps, &mut renames);
        }
    }
    // `[target.'cfg(..)'.dependencies]` and friends.
    for cfg in v.get("target").and_then(|t| t.as_table()).into_iter().flat_map(|t| t.values()) {
        for table in ["dependencies", "dev-dependencies", "build-dependencies"] {
            if let Some(t) = cfg.get(table).and_then(|t| t.as_table()) {
                collect_deps(t, &mut deps, &mut renames);
            }
        }
    }
    let bins = v.get("bin").and_then(|b| b.as_array()).into_iter().flatten().filter_map(|b| b.get("path").and_then(|p| p.as_str()).and_then(normalize)).collect();
    let lib_path = v.get("lib").and_then(|l| l.get("path")).and_then(|p| p.as_str()).and_then(normalize);
    let paths = |key: &str| -> Vec<String> { v.get(key).and_then(|b| b.as_array()).into_iter().flatten().filter_map(|b| b.get("path").and_then(|p| p.as_str()).and_then(normalize)).collect() };
    let extra_targets = paths("bench").into_iter().chain(paths("example")).collect();
    let build = match v.get("package").and_then(|p| p.get("build")) {
        Some(toml::Value::Boolean(false)) => None,
        Some(toml::Value::String(b)) => normalize(b),
        _ => Some("build.rs".to_string()),
    };
    Some(CrateInfo { name, lib_name, autotests, tests, bins, proc_macro, deps, renames, lib_path, extra_targets, build })
}

fn collect_deps(table: &toml::map::Map<String, toml::Value>, deps: &mut Vec<String>, renames: &mut BTreeMap<String, String>) {
    for (k, val) in table {
        deps.push(k.clone());
        if let Some(real) = val.get("package").and_then(|p| p.as_str()) {
            deps.push(real.to_string());
            renames.insert(k.replace('-', "_"), real.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    /// Non-ASCII text in comments, strings and code must not panic the scanner (it used to slice at a
    /// byte offset inside a multi-byte character).
    #[test]
    fn inline_mod_depths_handles_non_ascii_source() {
        let src = "// caf\u{e9}\n/* \u{e9}\u{e9} */ mod m { fn f() { let s = \"\u{e9}\\\u{e9}\"; } }\nfn g() { let c = '\u{e9}'; }\n";
        let d = inline_mod_depths(src);
        assert_eq!(d.len(), src.len());
        let inside = src.find("fn f").unwrap();
        assert_eq!(d[inside], 1, "inside the inline mod");
        assert_eq!(d[src.find("fn g").unwrap()], 0);
        // a comment ending at the very end, and a lone multi-byte char after `/*`
        let _ = inline_mod_depths("/* \u{e9}");
        let _ = inline_mod_depths("\"\u{e9}");
    }

    use super::*;
    /// `use super::*` inside an inline module only reaches the file itself. It used to resolve to the
    /// crate root (`main.rs`), which tied every integration test that does this to the binary: any
    /// change under `src/` then selected the whole suite.
    #[test]
    fn bare_super_inside_inline_module_stays_in_file() {
        assert_eq!(adjust_relative("super", 1), None);
        assert_eq!(adjust_relative("super::x", 1), None);
        assert_eq!(adjust_relative("super::super", 1).as_deref(), Some("super"));
        assert_eq!(adjust_relative("super", 0).as_deref(), Some("super"));
        assert_eq!(adjust_relative("super::a::b", 0).as_deref(), Some("super::a::b"));
        assert_eq!(adjust_relative("super::super::a", 1).as_deref(), Some("super::a"));
        assert_eq!(adjust_relative("crate::a", 1).as_deref(), Some("crate::a"));
    }

    #[test]
    fn use_trees() {
        let mut got = expand_use("crate::a::{b::C, d as e, self, f::*}");
        got.sort();
        assert_eq!(got, vec!["crate::a", "crate::a::b::C", "crate::a::d", "crate::a::f"]);
    }

    #[test]
    fn a_brace_closed_before_it_opens_is_no_use_tree() {
        let _ = expand_use("(needs major {A}, at least v{A}.{b}): {why}. Refusing to load");
        let _ = expand_use("a} b {c");
        let _ = expand_use("a::{b, c} d}, e {f");
    }

    /// The first line that starts with "use" is text. It must neither stop trimtest nor hide the import after it.
    #[test]
    fn a_string_line_that_starts_with_use_does_not_hide_a_real_use() {
        let r = rs("", &[("", "[package]\nname = \"x\"\n")]);
        for text in ["\"cannot\n    use (needs {A}.{b}, at least v{A}.{b}): {why}\"", "r#\"a \"quoted\" word,\n    use {this} instead\"#", "{ let _ = '\"'; \"cannot\n    use {it}\" }"] {
            let src = format!("fn why() -> &'static str {{\n    {text}\n}}\nuse crate::{{a::f, b::g}};\n");
            let got = r.extract("src/lib.rs", &src).imports;
            assert!(got.contains(&"use:crate::a::f".to_string()) && got.contains(&"use:crate::b::g".to_string()), "{text}: {got:?}");
        }
    }

    #[test]
    fn blanked_source_keeps_its_length_and_its_code() {
        let src = "let a = r\"x\\\"; let b = br##\"y\"# z\"##; /* c */ let d = \"e\\\"f\"; for r in v {} // g\n";
        let got = blank_literals(src);
        assert_eq!(got.len(), src.len());
        for code in ["let a", "let b", "let d", "for r in v {}"] {
            assert_eq!(got.find(code), src.find(code), "{code}: {got}");
        }
        for text in ["x", "y", "z", "c", "g"] {
            assert!(!got.split_whitespace().any(|w| w == text), "{text}: {got}");
        }
    }

    #[test]
    fn manifest_facts() {
        let c = parse_crate("[package]\nname = \"my-crate\" # comment\nautotests = false\n[lib]\nname = 'core_x'\n[[test]]\nname = \"slow\"\npath = \"it/slow.rs\"\nrequired-features = [\"big\"]\n")
            .unwrap();
        assert_eq!((c.name.as_str(), c.lib_name.as_str(), c.autotests), ("my-crate", "core_x", false));
        assert_eq!((c.tests[0].name.as_str(), c.tests[0].path.as_str(), c.tests[0].features.clone()), ("slow", "it/slow.rs", vec!["big".to_string()]));
        assert!(parse_crate("[workspace]\nmembers = []\n").is_none());
    }

    #[test]
    fn proc_macro_crates_and_their_dependents_are_known() {
        let pm = parse_crate("[package]\nname = \"my-derive\"\n[lib]\nproc-macro = true\n").unwrap();
        assert!(pm.proc_macro);
        let user = parse_crate("[package]\nname = \"app\"\n[dependencies]\nmy-derive = { path = \"../d\" }\nserde = \"1\"\n[dev-dependencies]\ntempfile = \"3\"\n").unwrap();
        assert!(!user.proc_macro);
        assert!(user.deps.contains(&"my-derive".to_string()) && user.deps.contains(&"tempfile".to_string()));
    }

    // ---- helpers for the resolver/command/coverage tests ----

    fn rs(root: &str, manifests: &[(&str, &str)]) -> Rust {
        Rust { root: root.into(), crates: manifests.iter().map(|(d, t)| (d.to_string(), parse_crate(t).unwrap())).collect(), opaque: Default::default(), expr: Default::default() }
    }

    fn idx(files: &[&str]) -> Index {
        Index { files: files.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    // ---- renamed dependencies ----

    #[test]
    fn renamed_dependency_resolves_to_the_package_it_names() {
        let r = rs(
            "",
            &[
                ("app", "[package]\nname = \"app\"\n[dependencies]\nfoo = { package = \"bar-lib\", path = \"../bar\" }\nfoo-two = { package = \"baz\", path = \"../baz\" }\n[target.'cfg(unix)'.dependencies]\nunix-dep = { package = \"baz\", path = \"../baz\" }\n"),
                ("bar", "[package]\nname = \"bar-lib\"\n"),
                ("baz", "[package]\nname = \"baz\"\n"),
            ],
        );
        let i = idx(&["app/src/main.rs", "bar/src/lib.rs", "bar/src/thing.rs", "baz/src/lib.rs"]);
        assert_eq!(r.resolve("app/src/main.rs", "use:foo::thing", &i), vec!["bar/src/thing.rs"]);
        assert_eq!(r.resolve("app/src/main.rs", "use:foo_two", &i), vec!["baz/src/lib.rs"], "a hyphenated key is written with an underscore");
        assert_eq!(r.resolve("app/src/main.rs", "use:unix_dep", &i), vec!["baz/src/lib.rs"], "target-specific tables rename too");
        // Written out in an expression, with no `use`.
        let e = r.extract("app/src/main.rs", "fn main() { foo::run(); }");
        assert!(e.imports.contains(&"use:foo::run".to_string()), "{:?}", e.imports);
    }

    // ---- mod x; from non-standard roots ----

    #[test]
    fn mod_declarations_resolve_from_every_target_root() {
        let manifest = "[package]\nname = \"app\"\n[lib]\npath = \"lib/core.rs\"\n[[test]]\nname = \"it\"\npath = \"it/slow.rs\"\n[[bench]]\nname = \"b\"\npath = \"perf/b.rs\"\n[[example]]\nname = \"e\"\npath = \"demo/e.rs\"\n[[bin]]\nname = \"c\"\npath = \"cli/run.rs\"\n";
        let r = rs("", &[("", manifest)]);
        let files = [
            "lib/core.rs",
            "lib/a.rs",
            "it/slow.rs",
            "it/helpers.rs",
            "perf/b.rs",
            "perf/shared.rs",
            "demo/e.rs",
            "demo/util.rs",
            "cli/run.rs",
            "cli/args.rs",
            "build.rs",
            "gen.rs",
            "benches/auto.rs",
            "benches/fixture.rs",
            "examples/ex.rs",
            "examples/data.rs",
            "src/tests/unit.rs",
            "src/tests/unit/x.rs",
            "src/tests/x.rs",
            "src/foo/main.rs",
            "src/foo/main/y.rs",
            "src/foo/y.rs",
        ];
        let i = idx(&files);
        for (from, m, want) in [
            ("lib/core.rs", "a", "lib/a.rs"),
            ("it/slow.rs", "helpers", "it/helpers.rs"),
            ("perf/b.rs", "shared", "perf/shared.rs"),
            ("demo/e.rs", "util", "demo/util.rs"),
            ("cli/run.rs", "args", "cli/args.rs"),
            ("build.rs", "gen", "gen.rs"),
            ("benches/auto.rs", "fixture", "benches/fixture.rs"),
            ("examples/ex.rs", "data", "examples/data.rs"),
            // not roots: a module that happens to sit in a dir or file named like one
            ("src/tests/unit.rs", "x", "src/tests/unit/x.rs"),
            ("src/foo/main.rs", "y", "src/foo/main/y.rs"),
        ] {
            assert_eq!(r.resolve(from, &format!("mod:{m}"), &i), vec![want.to_string()], "{from} mod {m}");
        }
    }

    #[test]
    fn crate_paths_resolve_below_a_custom_lib_path() {
        let r = rs("", &[("", "[package]\nname = \"app\"\n[lib]\npath = \"lib/core.rs\"\n")]);
        let i = idx(&["lib/core.rs", "lib/a.rs", "lib/b.rs"]);
        assert_eq!(r.resolve("lib/b.rs", "use:crate::a", &i), vec!["lib/a.rs"]);
    }

    // ---- doctests next to inline tests ----

    fn cov_json(scratch: &Path) {
        std::fs::write(scratch.join("cov.json"), r#"{"data":[{"files":[]}]}"#).unwrap();
    }

    #[test]
    fn doctests_beside_inline_tests_keep_the_static_edges() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "/// ```\n/// assert_eq!(app::f(), 1);\n/// ```\npub fn f() -> i32 { 1 }\n#[cfg(test)]\nmod tests { #[test] fn t() {} }\n").unwrap();
        std::fs::write(dir.path().join("src/plain.rs"), "pub fn g() {}\n#[cfg(test)]\nmod tests { #[test] fn t() {} }\n").unwrap();
        let r = rs("", &[("", "[package]\nname = \"app\"\n")]);
        cov_json(scratch.path());
        let run = r.coverage("src/lib.rs", dir.path(), scratch.path()).expect("recordable");
        assert!((run.parse)().unwrap().extends_static, "the doctest's dependencies are not recorded: keep the static ones");
        let plain = r.coverage("src/plain.rs", dir.path(), scratch.path()).unwrap();
        assert!(!(plain.parse)().unwrap().extends_static, "no doctests: the recording is complete");
    }

    #[test]
    fn readme_doctests_through_a_doc_include_make_the_file_a_test() {
        let r = rs("", &[("", "[package]\nname = \"app\"\n")]);
        for src in ["#![doc = include_str!(\"../README.md\")]\npub fn f() {}\n", "#![cfg_attr(docsrs, doc = include_str!(\"../README.md\"))]\npub fn f() {}\n"] {
            let e = r.extract("src/lib.rs", src);
            assert!(e.is_test, "{src}");
            assert_eq!(e.reads, vec!["README.md"]);
        }
        assert!(!r.extract("src/lib.rs", "pub const S: &str = include_str!(\"../x.txt\");\n").is_test);
    }

    // ---- workspace crate names shadowed by a module ----

    #[test]
    fn a_local_module_named_like_a_workspace_crate_keeps_both_edges() {
        let r = rs("", &[("a", "[package]\nname = \"a\"\n"), ("b", "[package]\nname = \"util\"\n")]);
        let i = idx(&["a/src/lib.rs", "a/src/util.rs", "b/src/lib.rs"]);
        assert_eq!(sorted(r.resolve("a/src/lib.rs", "use:util::helper", &i)), vec!["a/src/util.rs", "b/src/lib.rs"]);
    }

    // ---- non-literal include macros ----

    #[test]
    fn include_macros_with_computed_paths_are_followed_or_widened() {
        let r = rs("", &[("app", "[package]\nname = \"app\"\n")]);
        let e = r.extract("app/src/lib.rs", "const X: &str = include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/data/x.txt\"));\n");
        assert_eq!(e.reads, vec!["app/data/x.txt"]);
        assert!(!e.imports.contains(&trimtest_core::adapter::ANY_SPEC.to_string()));
        let e = r.extract("app/src/lib.rs", "const X: &str = include_str!(env!(\"CFG_PATH\"));\n");
        assert!(e.imports.contains(&trimtest_core::adapter::ANY_SPEC.to_string()), "{:?}", e.imports);
        let e = r.extract("app/src/lib.rs", "include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));\n");
        assert!(!e.imports.contains(&trimtest_core::adapter::ANY_SPEC.to_string()), "generated by build.rs, a full-run trigger");
    }

    // ---- full-run triggers at a nested adapter ----

    #[test]
    fn cargo_config_and_toolchain_trigger_a_full_run_below_the_repo_root() {
        let mut r = rs("", &[]);
        r.root = "svc".into();
        let t = r.full_run_triggers();
        for f in ["svc/.cargo/config.toml", "svc/.cargo/config", "svc/rust-toolchain", "svc/rust-toolchain.toml", "svc/Cargo.toml", "svc/Cargo.lock", "svc/build.rs"] {
            assert!(t.iter().any(|g| trimtest_core::glob::matches_trigger(g, f)), "{f}: {t:?}");
        }
        let root = rs("", &[]).full_run_triggers();
        assert!(root.iter().any(|g| g == ".cargo/config.toml"));
    }

    // ---- adapter commands ----

    #[test]
    fn run_commands_pick_the_narrowest_cargo_invocation() {
        let manifest = "[package]\nname = \"app\"\n[[test]]\nname = \"slow\"\npath = \"it/slow.rs\"\nrequired-features = [\"big\"]\n";
        let r = rs("svc", &[("svc", manifest), ("svc/other", "[package]\nname = \"other\"\n")]);
        let argv = |tests: &[&str], all: bool| -> Vec<Vec<String>> { r.run_commands(&tests.iter().map(|s| s.to_string()).collect::<Vec<_>>(), all).into_iter().map(|c| c.argv).collect() };
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(argv(&[], true), vec![s(&["cargo", "test", "--workspace"])]);
        assert_eq!(r.run_commands(&[], true)[0].cwd, "svc");
        assert_eq!(argv(&["svc/src/lib.rs"], false), vec![s(&["cargo", "test", "-p", "app"])]);
        assert_eq!(argv(&["svc/tests/a.rs", "svc/it/slow.rs"], false), vec![s(&["cargo", "test", "-p", "app", "--test", "a", "--test", "slow", "--features", "big"])]);
        // a whole-crate run already covers its integration tests
        assert_eq!(argv(&["svc/src/lib.rs", "svc/tests/a.rs"], false), vec![s(&["cargo", "test", "-p", "app"])]);
        assert_eq!(argv(&["svc/other/src/lib.rs", "svc/src/lib.rs"], false), vec![s(&["cargo", "test", "-p", "app"]), s(&["cargo", "test", "-p", "other"])]);
        // not in a known crate: nothing to run, and it is reported unrunnable
        assert!(argv(&["elsewhere/x.rs"], false).is_empty());
        assert_eq!(r.unrunnable(&["elsewhere/x.rs".to_string(), "svc/src/lib.rs".to_string()]), vec!["elsewhere/x.rs"]);
        // no manifest facts at all: run the lot
        let none = rs("", &[]);
        assert_eq!(none.run_commands(&["a.rs".to_string()], false)[0].argv, s(&["cargo", "test", "--workspace"]));
    }

    /// Without `REPORT_ALL` (an older `cargo llvm-cov`) the left-out files are known to be used, not which functions ran.
    #[test]
    fn files_left_out_of_the_report_are_unmeasured_unless_reported() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        for p in ["src/lib.rs", "src/m/tests.rs", "src/unit_tests.rs", "src/latests.rs", "tests/common/mod.rs", "tests/it.rs", "mac/src/lib.rs"] {
            let f = dir.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "pub struct S;\n#[test] fn t() {}\n").unwrap();
        }
        let r = rs("", &[("", "[package]\nname = \"app\"\n"), ("mac", "[package]\nname = \"mac\"\n[lib]\nproc-macro = true\n")]);
        let parse = |files: &[&str]| {
            let files: Vec<_> = files.iter().map(|f| serde_json::json!({ "filename": dir.path().join(f), "summary": { "lines": { "count": 1, "covered": 1 } } })).collect();
            std::fs::write(scratch.path().join("cov.json"), serde_json::json!({ "data": [{ "files": files }] }).to_string()).unwrap();
            (r.coverage("tests/it.rs", dir.path(), scratch.path()).unwrap().parse)().unwrap().unmeasured.into_iter().collect::<Vec<_>>()
        };
        let mut want = vec!["mac/src/lib.rs"];
        if !can_report_all() {
            want.extend(["src/m/tests.rs", "src/unit_tests.rs", "tests/common/mod.rs", "tests/it.rs"]);
        }
        assert_eq!(parse(&["src/lib.rs"]), want);
        want.retain(|f| *f != "mac/src/lib.rs");
        assert_eq!(parse(&["src/lib.rs", "mac/src/lib.rs"]), want, "the macro crate's own tests do measure it");
        assert!(left_out_by_default("tests.rs") && left_out_by_default("a/b-tests.rs") && !left_out_by_default("src/latests.rs") && !left_out_by_default("src/tests_a.rs"));
    }

    #[test]
    fn coverage_argv_targets_the_harness_that_owns_the_test() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let w = |p: &str, t: &str| {
            let f = dir.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        };
        let unit = "#[cfg(test)]\nmod tests { #[test] fn t() {} }\n";
        for p in ["src/lib.rs", "src/main.rs", "src/m/mod.rs", "src/n.rs", "src/bin/tool.rs", "src/bin/dir/main.rs"] {
            w(p, unit);
        }
        w("tests/it.rs", "#[test] fn t() {}\n");
        w("it/slow.rs", "#[test] fn t() {}\n");
        w("src/doc_only.rs", "/// ```\n/// 1;\n/// ```\npub fn f() {}\n");
        let manifest = "[package]\nname = \"my-app\"\n[[test]]\nname = \"slow\"\npath = \"it/slow.rs\"\nrequired-features = [\"big\", \"x\"]\n";
        let r = rs("", &[("", manifest)]);
        let argv = |t: &str| -> Vec<String> { r.coverage(t, dir.path(), scratch.path()).unwrap().steps[0].0.argv.iter().filter(|a| *a != REPORT_ALL).cloned().collect() };
        let tail = |t: &str| argv(t)[5..].to_vec();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(&argv("src/lib.rs")[..3], &["cargo", "llvm-cov", "--json"]);
        assert_eq!(tail("src/lib.rs"), s(&["-p", "my-app", "--lib"]));
        assert_eq!(tail("src/n.rs"), s(&["-p", "my-app", "--lib", "--", "n::"]));
        assert_eq!(tail("src/m/mod.rs"), s(&["-p", "my-app", "--lib", "--", "m::"]));
        assert_eq!(tail("src/main.rs"), s(&["-p", "my-app", "--bin", "my-app"]));
        assert_eq!(tail("src/bin/tool.rs"), s(&["-p", "my-app", "--bin", "tool"]));
        assert_eq!(tail("src/bin/dir/main.rs"), s(&["-p", "my-app", "--bin", "dir"]));
        assert_eq!(tail("tests/it.rs"), s(&["-p", "my-app", "--test", "it"]));
        assert_eq!(tail("it/slow.rs"), s(&["-p", "my-app", "--test", "slow", "--features", "big,x"]));
        assert!(r.coverage("src/doc_only.rs", dir.path(), scratch.path()).is_none(), "a doctest-only file has no harness to record");
        // without a lib.rs a module's tests live in the bin harness
        std::fs::remove_file(dir.path().join("src/lib.rs")).unwrap();
        assert_eq!(tail("src/n.rs"), s(&["-p", "my-app", "--bins", "--", "n::"]));
        // the second step exports the same profile as lcov
        assert_eq!(r.coverage("src/n.rs", dir.path(), scratch.path()).unwrap().steps[1].0.argv[..4], ["cargo", "llvm-cov", "report", "--lcov"]);
    }
}
