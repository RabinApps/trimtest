use crate::util::*;
use regex::Regex;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, under_root};
use trimtest_core::{Adapter, Command, Extracted, Index};

const DART_STYLE: Style = Style { line_comment: "//", block_comments: true, nested_blocks: true, backtick_strings: false, triple_quotes: true, rust_raw: false, zig_multiline: false, single_quote: SingleQuote::Str, keep_comment: |c| c.starts_with("///") };

pub struct Dart {
    pub root: String,
    pub package: String,
    pub flutter: bool,
    /// Path dependencies and pub-workspace members: (package name, repo-relative dir).
    pub local_packages: Vec<(String, String)>,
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
        ext(rel) == "dart" && (under_root(&self.root, rel) || self.local_packages.iter().any(|(_, d)| under_root(d, rel)))
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_clike(src, &DART_STYLE)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static DIRECTIVE: OnceLock<Regex> = OnceLock::new();
        static STR: OnceLock<Regex> = OnceLock::new();
        let directive = DIRECTIVE.get_or_init(|| Regex::new(r"(?ms)^\s*(?:import|export|part)\s+(.*?);").unwrap());
        let string = STR.get_or_init(|| Regex::new(r#"['"]([^'"]+)['"]"#).unwrap());
        // Every quoted path in a directive: conditional imports list one per platform
        // (`import 'a.dart' if (dart.library.io) 'a_io.dart';`).
        let mut imports: Vec<String> = directive.captures_iter(src).flat_map(|c| string.captures_iter(&c[1]).map(|s| s[1].to_string()).collect::<Vec<_>>()).collect();
        imports.sort();
        imports.dedup();
        // integration_test/ needs a device or emulator and cannot run under a plain `flutter test`.
        let is_test = rel.ends_with("_test.dart") && under_root(&self.root, rel) && !rel.split('/').any(|c| c == "integration_test");
        Extracted { imports, provides: vec![], is_test, reads: vec![] }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let target = if let Some(rest) = spec.strip_prefix("package:") {
            match rest.split_once('/') {
                Some((pkg, path)) if pkg == self.package => join(&join(&self.root, "lib"), path),
                Some((pkg, path)) => match self.local_packages.iter().find(|(n, _)| n == pkg) {
                    Some((_, dir)) => join(&join(dir, "lib"), path),
                    None => return vec![],
                },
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
