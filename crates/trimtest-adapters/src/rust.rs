use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use trimtest_core::adapter::{join, parent, strip_root, under_root};
use trimtest_core::{Adapter, Command, Covered, CoverageRun, Extracted, Index};

pub struct Rust {
    pub root: String,
    /// crate dir (repo-relative) -> package name
    pub crates: BTreeMap<String, String>,
    /// Lazily built: files whose use line coverage cannot prove.
    pub opaque: OnceLock<Arc<BTreeSet<String>>>,
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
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
        let j = |p: &str, item: &str| if p.is_empty() { item.to_string() } else if item.is_empty() { p.to_string() } else { format!("{p}::{item}") };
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
    fn crate_of(&self, rel: &str) -> Option<(&String, &String)> {
        self.crates.iter().filter(|(d, _)| under_root(d, rel)).max_by_key(|(d, _)| d.len())
    }

    /// Files coverage cannot vouch for: constants/statics and macros are folded into callers, and
    /// `cargo llvm-cov` leaves out `tests/`, `benches/` and `examples/` helpers entirely.
    fn opaque_files(&self, abs_root: &Path) -> Arc<BTreeSet<String>> {
        self.opaque
            .get_or_init(|| {
                let re = Regex::new(r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+(?:mut\s+)?[A-Z_0-9]+\s*:|\bmacro_rules!|\binclude_(?:str|bytes)!").unwrap();
                let mut set = BTreeSet::new();
                let walker = ignore::WalkBuilder::new(abs_root)
                    .hidden(false)
                    .require_git(false)
                    .filter_entry(|e| !(e.file_type().map(|t| t.is_dir()).unwrap_or(false) && trimtest_core::select::SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref())))
                    .build();
                for e in walker.flatten() {
                    let Ok(rel) = e.path().strip_prefix(abs_root) else { continue };
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    if !rel.ends_with(".rs") {
                        continue;
                    }
                    let helper = rel.split('/').any(|c| matches!(c, "tests" | "benches" | "examples"));
                    if helper || std::fs::read_to_string(e.path()).map(|t| re.is_match(&t)).unwrap_or(false) {
                        set.insert(rel);
                    }
                }
                Arc::new(set)
            })
            .clone()
    }

    fn src_dir(dir: &str) -> String {
        join(dir, "src")
    }

    fn is_integration_test(&self, rel: &str) -> bool {
        let Some((dir, _)) = self.crate_of(rel) else { return false };
        let Some(rest) = rel.strip_prefix(&format!("{}/", join(dir, "tests"))).or_else(|| (dir.is_empty()).then(|| rel.strip_prefix("tests/")).flatten()) else { return false };
        !rest.contains('/') || rest.ends_with("/main.rs") && rest.matches('/').count() == 1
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
        if self.root.is_empty() { "cargo".into() } else { format!("cargo@{}", self.root) }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        ext(rel) == "rs" && under_root(&self.root, rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        // Keep doc comments: they can contain doctests that `cargo test` runs.
        fp_lines(src, &|l| l.starts_with("//") && !l.starts_with("///") && !l.starts_with("//!"))
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static MOD: OnceLock<Regex> = OnceLock::new();
        static USE: OnceLock<Regex> = OnceLock::new();
        static CRATE: OnceLock<Regex> = OnceLock::new();
        static TEST: OnceLock<Regex> = OnceLock::new();
        let mut imports = Vec::new();
        for c in re(&MOD, r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?mod[ \t]+(\w+)[ \t]*;").captures_iter(src) {
            imports.push(format!("mod:{}", &c[1]));
        }
        for c in re(&USE, r"(?ms)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?use[ \t]+(.*?);").captures_iter(src) {
            for p in expand_use(&c[1]) {
                imports.push(format!("use:{p}"));
            }
        }
        for c in re(&CRATE, r"\bcrate::((?:\w+::)*\w+)").captures_iter(src) {
            imports.push(format!("use:crate::{}", &c[1]));
        }
        imports.sort();
        imports.dedup();
        let inline = re(&TEST, r"#\[(?:cfg\(test\)|cfg\(all\(test|(?:\w+::)*test(?:\(.*\))?)\]").is_match(src);
        Extracted { imports, provides: vec![], is_test: inline || self.is_integration_test(rel) }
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
        let Some(path) = spec.strip_prefix("use:") else { return vec![] };
        let parts: Vec<String> = path.split("::").map(String::from).collect();
        let me = self.module_path(from);
        match parts[0].as_str() {
            "crate" => Self::resolve_path(&src, &[], &parts[1..], true, idx),
            "self" => Self::resolve_path(&src, &me, &parts[1..], false, idx),
            "super" => {
                let mut base = me;
                let mut i = 0;
                while i < parts.len() && parts[i] == "super" {
                    base.pop();
                    i += 1;
                }
                Self::resolve_path(&src, &base, &parts[i..], base_is_root(&base), idx)
            }
            first => {
                if let Some((d, _)) = self.crates.iter().find(|(_, n)| n.replace('-', "_") == first) {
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
        let mut whole: BTreeMap<String, bool> = BTreeMap::new();
        let mut integ: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in tests {
            let Some((_, name)) = self.crate_of(t) else { continue };
            if self.is_integration_test(t) {
                let rest = t.rsplit_once("/tests/").map(|(_, r)| r).unwrap_or(t);
                let target = rest.strip_suffix("/main.rs").map(String::from).unwrap_or_else(|| stem(rest).to_string());
                integ.entry(name.clone()).or_default().push(target);
            } else {
                whole.insert(name.clone(), true);
            }
        }
        let mut cmds = Vec::new();
        for name in whole.keys() {
            cmds.push(cmd(vec!["cargo".into(), "test".into(), "-p".into(), name.clone()]));
        }
        for (name, targets) in integ {
            if whole.contains_key(&name) {
                continue;
            }
            let mut argv: Vec<String> = vec!["cargo".into(), "test".into(), "-p".into(), name];
            for t in targets {
                argv.push("--test".into());
                argv.push(t);
            }
            cmds.push(cmd(argv));
        }
        let _ = strip_root;
        cmds
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: OnceLock<Regex> = OnceLock::new();
        re(&RE, r"CARGO_BIN_EXE|cargo_bin|assert_cmd|process::Command|\bCommand::new\(").is_match(src)
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let (cdir, name) = self.crate_of(test)?;
        let out = scratch.join("cov.json");
        let mut argv: Vec<String> = ["cargo", "llvm-cov", "--json", "--output-path"].iter().map(|s| s.to_string()).collect();
        argv.push(out.display().to_string());
        argv.extend(["-p".to_string(), name.clone()]);
        if self.is_integration_test(test) {
            let rest = test.rsplit_once("/tests/").map(|(_, r)| r).unwrap_or(test);
            let target = rest.strip_suffix("/main.rs").map(String::from).unwrap_or_else(|| stem(rest).to_string());
            argv.extend(["--test".to_string(), target]);
        } else {
            // Inline unit tests live in the crate's lib (or bin) test harness; filter by module path.
            argv.push(if abs_root.join(Self::src_dir(cdir)).join("lib.rs").exists() { "--lib".into() } else { "--bins".into() });
            let m = self.module_path(test);
            if !m.is_empty() {
                argv.push("--".into());
                argv.push(format!("{}::", m.join("::")));
            }
        }
        let root = abs_root.to_path_buf();
        let opaque_static = self.opaque_files(abs_root);
        Some(CoverageRun {
            before: Box::new(|| {}),
            steps: vec![(Command { cwd: self.root.clone(), argv }, vec![])],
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
                Ok(cov)
            }),
        })
    }
}

fn base_is_root(base: &[String]) -> bool {
    base.is_empty()
}

pub fn parse_crate_name(cargo_toml: &str) -> Option<String> {
    let mut in_pkg = false;
    for l in cargo_toml.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            in_pkg = t == "[package]";
        } else if in_pkg {
            if let Some(rest) = t.strip_prefix("name") {
                let v = rest.trim_start().strip_prefix('=')?.trim().trim_matches('"');
                return Some(v.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn use_trees() {
        let mut got = expand_use("crate::a::{b::C, d as e, self, f::*}");
        got.sort();
        assert_eq!(got, vec!["crate::a", "crate::a::b::C", "crate::a::d", "crate::a::f"]);
    }
}
