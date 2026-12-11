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

pub struct Rust {
    pub root: String,
    /// crate dir (repo-relative) -> manifest facts
    pub crates: BTreeMap<String, CrateInfo>,
    /// Lazily built: files whose use line coverage cannot prove.
    pub opaque: OnceLock<Arc<BTreeSet<String>>>,
    /// Lazily built: `(lib_a|lib_b)::path` references in expressions.
    pub expr: OnceLock<Option<Regex>>,
}

/// Number of enclosing inline `mod name { ... }` blocks at each byte offset (strings and comments
/// blanked first). `super::` inside `mod tests { use super::*; }` names the file's own module, not
/// the file's parent.
fn inline_mod_depths(src: &str) -> Vec<u8> {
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
            let end = b[i + 2..].windows(2).position(|w| w == b"*/").map(|e| i + 2 + e + 2).unwrap_or(n);
            i = end;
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
    let text = String::from_utf8_lossy(&blank).to_string();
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
    re(&DOC, r"(?m)^\s*//[/!]\s*```\s*(?:rust|no_run|should_panic|edition\d+|,)*\s*$").is_match(src)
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
            let end = s.rfind('}').unwrap_or(s.len());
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

impl Rust {
    fn crate_of(&self, rel: &str) -> Option<(&String, &CrateInfo)> {
        self.crates.iter().filter(|(d, _)| under_root(d, rel)).max_by_key(|(d, _)| d.len())
    }

    /// Files coverage cannot vouch for: constants/statics and macros are folded into callers, and
    /// `cargo llvm-cov` leaves out `tests/`, `benches/` and `examples/` helpers entirely.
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
                    let helper = rel.split('/').any(|c| matches!(c, "tests" | "benches" | "examples"));
                    if helper || pm_dirs.iter().any(|d| under_root(d, &rel)) || std::fs::read_to_string(e.path()).map(|t| re.is_match(&t)).unwrap_or(false) {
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

    fn src_dir(dir: &str) -> String {
        join(dir, "src")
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
        let Some((dir, _)) = self.crate_of(rel) else { return vec![] };
        let prefix = format!("{}/", Self::src_dir(dir));
        let Some(rest) = rel.strip_prefix(&prefix) else { return vec![] };
        let rest = rest.strip_suffix(".rs").unwrap_or(rest);
        let mut segs: Vec<String> = rest.split('/').map(String::from).collect();
        match segs.last().map(String::as_str) {
            Some("mod") => {
                segs.pop();
            }
            Some("lib") | Some("main") if segs.len() == 1 => segs.clear(),
            _ => {}
        }
        if segs.first().map(String::as_str) == Some("bin") {
            return vec![];
        }
        segs
    }

    fn mod_file(src_dir: &str, segs: &[String], idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
        if segs.is_empty() {
            for f in ["lib.rs", "main.rs"] {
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

    fn resolve_path(src_dir: &str, base: &[String], rest: &[String], explicit_crate: bool, idx: &Index) -> Vec<String> {
        let full: Vec<String> = base.iter().chain(rest.iter()).cloned().collect();
        for n in (base.len()..=full.len()).rev() {
            if n == base.len() && !explicit_crate && !base.is_empty() {
                return vec![];
            }
            let hit = Self::mod_file(src_dir, &full[..n], idx);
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
        for c in re(&MOD, r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?mod[ \t]+(\w+)[ \t]*;").captures_iter(src) {
            imports.push(format!("mod:{}", &c[1]));
        }
        let depths = inline_mod_depths(src);
        let depth_at = |off: usize| depths.get(off).copied().unwrap_or(0) as usize;
        for c in re(&USE, r"(?ms)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?use[ \t]+(.*?);").captures_iter(src) {
            let d = depth_at(c.get(0).map(|m| m.start()).unwrap_or(0));
            for p in expand_use(&c[1]) {
                if let Some(p) = adjust_relative(&p, d) {
                    imports.push(format!("use:{p}"));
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
            let names: Vec<String> = self.crates.values().map(|c| regex::escape(&c.lib_name)).collect();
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
        let reads: Vec<String> = re(&INC, r#"\binclude(?:_str|_bytes)?!\(\s*"([^"]+)"\s*\)"#).captures_iter(src).filter_map(|c| normalize(&join(parent(rel), &c[1]))).collect();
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
        let Some((cdir, _)) = self.crate_of(from) else { return vec![] };
        let src = Self::src_dir(cdir);
        if let Some(name) = spec.strip_prefix("mod:") {
            let stem = stem(from);
            let root_like = matches!(stem, "lib" | "main" | "mod") || matches!(parent(from).rsplit('/').next(), Some("tests") | Some("bin"));
            let dir = if root_like { parent(from).to_string() } else { join(parent(from), stem) };
            return [join(&dir, &format!("{name}.rs")), join(&dir, &format!("{name}/mod.rs"))].into_iter().filter(|p| idx.has(p)).collect();
        }
        if let Some(p) = spec.strip_prefix("path:") {
            return normalize(&join(parent(from), p)).filter(|p| idx.has(p)).into_iter().collect();
        }
        let Some(path) = spec.strip_prefix("use:") else { return vec![] };
        let parts: Vec<String> = path.split("::").map(String::from).collect();
        let me = self.module_path(from);
        match parts[0].as_str() {
            "crate" => Self::resolve_path(&src, &[], &parts[1..], true, idx),
            "self" => Self::resolve_path(&src, &me, &parts[1..], true, idx),
            "super" => {
                let mut base = me;
                let mut i = 0;
                while i < parts.len() && parts[i] == "super" {
                    base.pop();
                    i += 1;
                }
                Self::resolve_path(&src, &base, &parts[i..], true, idx)
            }
            first => {
                if let Some((d, _)) = self.crates.iter().find(|(_, ci)| ci.lib_name == first) {
                    return Self::resolve_path(&Self::src_dir(d), &[], &parts[1..], true, idx);
                }
                Self::resolve_path(&src, &me, &parts, false, idx)
            }
        }
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["Cargo.toml", "Cargo.lock", "build.rs", "rust-toolchain", "rust-toolchain.toml", ".cargo/config.toml", ".cargo/config"].iter().map(|s| s.to_string()).collect()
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
        crate::util::tool_output(&["cargo", "llvm-cov", "--version"], &abs_root.join(&self.root))
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let (cdir, info) = self.crate_of(test)?;
        let name = &info.name;
        // A file whose only tests are doctests has no harness `cargo llvm-cov` can filter to.
        if let Ok(src) = std::fs::read_to_string(abs_root.join(test)) {
            if !inline_tests(&src) && doc_tests(&src) && !self.is_integration_test(test) {
                return None;
            }
        }
        let out = scratch.join("cov.json");
        let mut argv: Vec<String> = ["cargo", "llvm-cov", "--json", "--output-path"].iter().map(|s| s.to_string()).collect();
        argv.push(out.display().to_string());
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
                argv.push(if abs_root.join(Self::src_dir(cdir)).join("lib.rs").exists() { "--lib".into() } else { "--bins".into() });
                let m = self.module_path(test);
                if !m.is_empty() {
                    argv.push("--".into());
                    argv.push(format!("{}::", m.join("::")));
                }
            }
        }
        let root = abs_root.to_path_buf();
        let opaque_static = self.opaque_files(abs_root);
        // The JSON export above has no per-line data; the same profile re-exported as lcov has.
        let lcov = scratch.join("cov.lcov");
        let report: Vec<String> = ["cargo", "llvm-cov", "report", "--lcov", "--output-path"].iter().map(|s| s.to_string()).chain([lcov.display().to_string()]).collect();
        Some(CoverageRun {
            before: Box::new(|| {}),
            steps: vec![(Command { cwd: self.root.clone(), argv }, vec![]), (Command { cwd: self.root.clone(), argv: report }, vec![])],
            parse: Box::new(move || {
                let text = std::fs::read_to_string(&out)?;
                let mut cov = Covered::default();
                cov.opaque.extend(opaque_static.iter().cloned());
                for (f, covered, count) in crate::cov::llvm_cov_files(&text)? {
                    let Some(rel) = crate::cov::to_repo_rel(&root, &root, &f) else { continue };
                    if covered > 0 {
                        cov.files.insert(rel.clone());
                    }
                    if count == 0 {
                        cov.opaque.insert(rel);
                    }
                }
                // Executed lines enable function-level selection. A file without them stays file-level.
                if let Ok(text) = std::fs::read_to_string(&lcov) {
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
    for table in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(t) = v.get(table).and_then(|t| t.as_table()) {
            for (k, val) in t {
                deps.push(k.clone());
                if let Some(real) = val.get("package").and_then(|p| p.as_str()) {
                    deps.push(real.to_string());
                }
            }
        }
    }
    let bins = v.get("bin").and_then(|b| b.as_array()).into_iter().flatten().filter_map(|b| b.get("path").and_then(|p| p.as_str()).and_then(normalize)).collect();
    Some(CrateInfo { name, lib_name, autotests, tests, bins, proc_macro, deps })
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
}
