use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, parent, under_root};
use trimtest_core::{Adapter, Command, Extracted, Index};

pub struct Go {
    pub root: String,
    pub module: String,
}

impl Adapter for Go {
    fn name(&self) -> String {
        if self.root.is_empty() { "go".into() } else { format!("go@{}", self.root) }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        ext(rel) == "go" && under_root(&self.root, rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_lines(src, &|l| l.starts_with("//") && !l.starts_with("//go:"))
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static SINGLE: OnceLock<Regex> = OnceLock::new();
        static BLOCK: OnceLock<Regex> = OnceLock::new();
        static QUOTED: OnceLock<Regex> = OnceLock::new();
        let single = SINGLE.get_or_init(|| Regex::new(r#"(?m)^\s*import\s+(?:[\w.]+\s+)?"([^"]+)""#).unwrap());
        let block = BLOCK.get_or_init(|| Regex::new(r"(?s)\bimport\s*\((.*?)\)").unwrap());
        let quoted = QUOTED.get_or_init(|| Regex::new(r#""([^"]+)""#).unwrap());
        let mut imports: BTreeSet<String> = BTreeSet::new();
        for c in single.captures_iter(src) {
            imports.insert(format!("imp:{}", &c[1]));
        }
        for b in block.captures_iter(src) {
            for q in quoted.captures_iter(&b[1]) {
                imports.insert(format!("imp:{}", &q[1]));
            }
        }
        // A package is one unit: files in the same directory see each other.
        imports.insert("pkg:".to_string());
        Extracted { imports: imports.into_iter().collect(), provides: vec![], is_test: rel.ends_with("_test.go") }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let non_test = |v: Vec<String>| v.into_iter().filter(|f| !f.ends_with("_test.go")).collect::<Vec<_>>();
        if spec == "pkg:" {
            return non_test(idx.in_dir(parent(from)));
        }
        let Some(path) = spec.strip_prefix("imp:") else { return vec![] };
        if self.module.is_empty() {
            return vec![];
        }
        let rest = if path == self.module {
            String::new()
        } else if let Some(r) = path.strip_prefix(&format!("{}/", self.module)) {
            r.to_string()
        } else {
            return vec![];
        };
        non_test(idx.in_dir(&join(&self.root, &rest)))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["go.mod", "go.sum", "go.work", "go.work.sum"].iter().map(|s| s.to_string()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = vec!["go".into(), "test".into()];
        if all {
            argv.push("./...".into());
        } else {
            let dirs: BTreeSet<String> = rel_args(&self.root, tests)
                .iter()
                .map(|t| {
                    let d = parent(t);
                    if d.is_empty() { ".".to_string() } else { format!("./{d}") }
                })
                .collect();
            argv.extend(dirs);
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }

}
