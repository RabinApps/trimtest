use crate::util::*;
use regex::Regex;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, under_root};
use trimtest_core::{Adapter, Command, Extracted, Index};

pub struct Dart {
    pub root: String,
    pub package: String,
    pub flutter: bool,
}

impl Adapter for Dart {
    fn name(&self) -> String {
        let n = if self.flutter { "flutter" } else { "dart" };
        if self.root.is_empty() { n.into() } else { format!("{n}@{}", self.root) }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        ext(rel) == "dart" && under_root(&self.root, rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_lines(src, &|l| l.starts_with("//") && !l.starts_with("///"))
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static IMP: OnceLock<Regex> = OnceLock::new();
        let re = IMP.get_or_init(|| Regex::new(r#"(?m)^\s*(?:import|export|part)\s+['"]([^'"]+)['"]"#).unwrap());
        let mut imports: Vec<String> = re.captures_iter(src).map(|c| c[1].to_string()).collect();
        imports.sort();
        imports.dedup();
        Extracted { imports, provides: vec![], is_test: rel.ends_with("_test.dart") }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let target = if let Some(rest) = spec.strip_prefix("package:") {
            match rest.split_once('/') {
                Some((pkg, path)) if pkg == self.package => join(&join(&self.root, "lib"), path),
                _ => return vec![],
            }
        } else if spec.starts_with("dart:") || spec.contains(':') {
            return vec![];
        } else {
            match normalize(&join(parent(from), spec)) {
                Some(p) => p,
                None => return vec![],
            }
        };
        if idx.has(&target) { vec![target] } else { vec![] }
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["pubspec.yaml", "pubspec.lock", "build.yaml", "l10n.yaml", "dart_test.yaml", "analysis_options.yaml"].iter().map(|s| s.to_string()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = vec![if self.flutter { "flutter" } else { "dart" }.into(), "test".into()];
        if !all {
            argv.extend(rel_args(&self.root, tests));
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }

}
