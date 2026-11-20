use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, strip_root, under_root};
use trimtest_core::{Adapter, Command, Extracted, Index};

pub struct Swift {
    pub root: String,
    pub abs: PathBuf,
}

impl Swift {
    /// ("Sources" | "Tests", target) for a SwiftPM-layout path.
    fn target_of(&self, rel: &str) -> Option<(&'static str, String)> {
        let r = strip_root(&self.root, rel);
        let mut it = r.split('/');
        let kind = match it.next()? {
            "Sources" => "Sources",
            "Tests" => "Tests",
            _ => return None,
        };
        let target = it.next()?;
        // a file directly under Sources/ has no target dir
        if !r[kind.len() + 1 + target.len()..].starts_with('/') {
            return None;
        }
        Some((kind, target.to_string()))
    }
}

impl Adapter for Swift {
    fn name(&self) -> String {
        if self.root.is_empty() { "swiftpm".into() } else { format!("swiftpm@{}", self.root) }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        ext(rel) == "swift" && under_root(&self.root, rel) && file_name(rel) != "Package.swift"
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_lines(src, &|l| l.starts_with("//"))
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static IMP: OnceLock<Regex> = OnceLock::new();
        static TEST: OnceLock<Regex> = OnceLock::new();
        let imp = IMP.get_or_init(|| Regex::new(r"(?m)^[ \t]*(?:@testable[ \t]+)?import[ \t]+(?:(?:class|struct|enum|protocol|typealias|func|var|let)[ \t]+)?([A-Za-z_]\w*)").unwrap());
        let test = TEST.get_or_init(|| Regex::new(r"XCTestCase|@Test\b|@Suite\b|import\s+Testing").unwrap());
        let mut imports: BTreeSet<String> = imp.captures_iter(src).map(|c| format!("mod:{}", &c[1])).collect();
        // Everything inside a SwiftPM target sees the rest of the target without imports.
        imports.insert("self:".into());
        let is_test = matches!(self.target_of(rel), Some(("Tests", _))) && test.is_match(src);
        Extracted { imports: imports.into_iter().collect(), provides: vec![], is_test }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if spec == "self:" {
            let Some((kind, t)) = self.target_of(from) else { return vec![] };
            let dir = join(&join(&self.root, kind), &t);
            return idx.under(&dir);
        }
        let Some(m) = spec.strip_prefix("mod:") else { return vec![] };
        idx.under(&join(&join(&self.root, "Sources"), m))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["Package.swift", "Package.resolved", "*.xcconfig", ".swift-version"].iter().map(|s| s.to_string()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = vec!["swift".into(), "test".into()];
        if !all {
            static TYPE: OnceLock<Regex> = OnceLock::new();
            let ty = TYPE.get_or_init(|| Regex::new(r"(?m)^\s*(?:@\w+(?:\([^)]*\))?\s+)*(?:final\s+|public\s+|open\s+)*(?:class|struct)\s+(\w+)").unwrap());
            let mut filters: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for t in tests {
                let Some((_, target)) = self.target_of(t) else { continue };
                let src = std::fs::read_to_string(self.abs.join(t)).unwrap_or_default();
                let names: Vec<String> = ty.captures_iter(&src).map(|c| c[1].to_string()).collect();
                let e = filters.entry(target).or_default();
                if names.is_empty() {
                    e.insert(String::new());
                } else {
                    e.extend(names);
                }
            }
            for (target, names) in filters {
                for n in names {
                    argv.push("--filter".into());
                    argv.push(if n.is_empty() { format!("{target}.") } else { format!("{target}.{n}") });
                }
            }
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }

}
