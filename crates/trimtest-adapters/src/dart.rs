use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use trimtest_core::{hash_str, Adapter, Command, Covered, CoverageRun, Extracted, Index, Unit, UnitKind};
use trimtest_graph::{dart_units, RawKind};

const DART_STYLE: Style = Style { line_comment: "//", block_comments: true, nested_blocks: true, backtick_strings: false, triple_quotes: true, rust_raw: false, zig_multiline: false, single_quote: SingleQuote::Str, keep_comment: |c| c.starts_with("///") };

pub struct Dart {
    pub root: String,
    pub package: String,
    pub flutter: bool,
    /// Path dependencies and pub-workspace members: (package name, repo-relative dir).
    pub local_packages: Vec<(String, String)>,
    /// Repo-relative globs of the assets, fonts and shaders the pubspec declares. Flutter loads them by name at run
    /// time (`rootBundle`, `Image.asset`, `FontLoader`), so an edit to one can change any test.
    pub assets: Vec<String>,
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
        // Data files named by a string literal: fixtures, goldens, assets. Flutter tests run from the package root,
        // so a path may be relative to it or to the file itself.
        static DATA: OnceLock<Regex> = OnceLock::new();
        static GOLDEN: OnceLock<Regex> = OnceLock::new();
        let data = DATA.get_or_init(|| Regex::new(r#"['"]([^'"$\\\s:]+\.[A-Za-z0-9]{1,6})['"]"#).unwrap());
        let golden = GOLDEN.get_or_init(|| Regex::new(r#"matchesGoldenFile\(\s*([^)\s])"#).unwrap());
        let mut reads: BTreeSet<String> = BTreeSet::new();
        for c in data.captures_iter(src) {
            if c[1].ends_with(".dart") {
                continue;
            }
            for base in [self.root.as_str(), parent(rel)] {
                if let Some(p) = normalize(&join(base, &c[1])) {
                    reads.insert(p);
                }
            }
        }
        // A golden named by an expression: any file beside the test could be it.
        if golden.captures_iter(src).any(|c| !matches!(&c[1], "'" | "\"")) {
            reads.insert(format!("{}/**", parent(rel)));
        }
        Extracted { imports, provides: vec![], is_test, reads: reads.into_iter().collect() }
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        if ext(rel) != "dart" {
            return None;
        }
        Some(
            dart_units(src)?
                .into_iter()
                .map(|u| Unit {
                    key: u.key,
                    kind: match u.kind {
                        RawKind::Func => UnitKind::Func,
                        RawKind::Class => UnitKind::Class,
                        RawKind::Stmt => UnitKind::Stmt,
                    },
                    hash: hash_str(&u.tokens),
                    names: u.names,
                    refs: u.refs,
                    lines: u.body,
                })
                .collect(),
        )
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
        // `.arb` files feed the generated localizations; declared assets are loaded by name at run time.
        ["pubspec.yaml", "pubspec.lock", "build.yaml", "l10n.yaml", "dart_test.yaml", "analysis_options.yaml", "*.arb"].iter().map(|s| s.to_string()).chain(self.assets.iter().cloned()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = vec![if self.flutter { "flutter" } else { "dart" }.into(), "test".into()];
        if !all {
            argv.extend(rel_args(&self.root, tests));
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\bProcess\.(run|runSync|start)\b|\bIsolate\.spawn").unwrap()).is_match(src)
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        tool_output(&[if self.flutter { "flutter" } else { "dart" }, "--version"], &abs_root.join(&self.root))
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        if !test.ends_with("_test.dart") {
            return None;
        }
        let rel = strip_root(&self.root, test).to_string();
        let out = scratch.join(if self.flutter { "lcov.info" } else { "vm" });
        let argv: Vec<String> = if self.flutter {
            vec!["flutter".into(), "test".into(), "--coverage".into(), format!("--coverage-path={}", out.display()), rel]
        } else {
            vec!["dart".into(), "test".into(), format!("--coverage={}", out.display()), rel]
        };
        let (root, package, proj, flutter) = (abs_root.to_path_buf(), self.package.clone(), self.root.clone(), self.flutter);
        let local = self.local_packages.clone();
        Some(CoverageRun {
            before: Box::new(|| {}),
            steps: vec![(Command { cwd: self.root.clone(), argv }, vec![])],
            parse: Box::new(move || {
                // (source, executed lines, instrumented lines) from either tool.
                let mut reports: Vec<(String, BTreeSet<u32>, usize)> = Vec::new();
                if flutter {
                    reports = crate::cov::lcov_files(&std::fs::read_to_string(&out)?);
                } else {
                    let mut stack = vec![out.clone()];
                    while let Some(d) = stack.pop() {
                        for e in std::fs::read_dir(&d)?.flatten() {
                            let p = e.path();
                            if p.is_dir() {
                                stack.push(p);
                            } else if p.extension().is_some_and(|x| x == "json") {
                                reports.extend(crate::cov::dart_vm_coverage(&std::fs::read_to_string(&p)?)?);
                            }
                        }
                    }
                }
                let package_dir = |name: &str| -> Option<String> {
                    if name == package {
                        Some(proj.clone())
                    } else {
                        local.iter().find(|(n, _)| n == name).map(|(_, d)| d.clone())
                    }
                };
                let mut cov = Covered::default();
                let mut seen: BTreeSet<String> = BTreeSet::new();
                for (source, covered, _total) in reports {
                    let rel = if let Some(rest) = source.strip_prefix("package:") {
                        let Some((pkg, path)) = rest.split_once('/') else { continue };
                        let Some(dir) = package_dir(pkg) else { continue };
                        join(&join(&dir, "lib"), path)
                    } else if source.starts_with("file:") || std::path::Path::new(&source).is_absolute() {
                        match crate::cov::to_repo_rel(&root, &root, &source) {
                            Some(r) => r,
                            None => continue,
                        }
                    } else if source.contains(':') {
                        continue; // dart:core and friends
                    } else {
                        join(&proj, &source) // lcov paths are relative to the package
                    };
                    if !covered.is_empty() {
                        cov.files.insert(rel.clone());
                        cov.lines.entry(rel.clone()).or_default().extend(covered);
                    }
                    seen.insert(rel);
                }
                // Files the report never lists (constants and declarations only, or never loaded) are not
                // proof of anything: count them as executed for any test that statically depends on them. That is
                // the whole package, not just `lib/`: `flutter test --coverage` instruments only `lib/`, so fakes under
                // `testing/` or helpers under `test/` never appear in the report.
                let mut dirs: Vec<String> = vec![proj.clone()];
                dirs.extend(local.iter().map(|(_, d)| d.clone()));
                for d in dirs {
                    let mut stack = vec![root.join(&d)];
                    while let Some(dir) = stack.pop() {
                        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                            let p = e.path();
                            if p.is_dir() {
                                let name = e.file_name().to_string_lossy().to_string();
                                if !name.starts_with('.') && !matches!(name.as_str(), "build" | "node_modules" | "Pods") {
                                    stack.push(p);
                                }
                            } else if p.extension().is_some_and(|x| x == "dart") {
                                if let Ok(r) = p.strip_prefix(&root) {
                                    let r = r.to_string_lossy().replace('\\', "/");
                                    if !seen.contains(&r) {
                                        cov.opaque.insert(r);
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(cov)
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `flutter test --coverage` only instruments `lib/`. A fake under `testing/` (or `tool/`, `example/`) that a test runs is
    /// absent from the report, so it must count as executed by every test that statically depends on it.
    #[test]
    fn files_outside_lib_the_report_never_lists_are_opaque() {
        let d = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        for (rel, body) in [("lib/a.dart", "int a() => 1;\n"), ("testing/fake.dart", "int f() => 2;\n"), ("test/a_test.dart", "void main() {}\n")] {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        std::fs::write(scratch.path().join("lcov.info"), "SF:lib/a.dart\nDA:1,1\nLF:1\nLH:1\nend_of_record\n").unwrap();
        let a = Dart { root: String::new(), package: "p".into(), flutter: true, local_packages: vec![], assets: vec![] };
        let run = a.coverage("test/a_test.dart", d.path(), scratch.path()).unwrap();
        let cov = (run.parse)().unwrap();
        assert!(cov.files.contains("lib/a.dart"));
        assert!(cov.opaque.contains("testing/fake.dart"), "{:?}", cov.opaque);
    }
}
