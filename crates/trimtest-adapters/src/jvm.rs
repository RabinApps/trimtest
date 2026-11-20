use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;
use trimtest_core::adapter::{strip_root, under_root};
use trimtest_core::{Adapter, Command, Extracted, Index};

pub struct Jvm {
    pub root: String,
    pub gradle: bool,
    pub wrapper: bool,
}

fn test_path_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(^|/)src/[A-Za-z]*[tT]est[A-Za-z]*/").unwrap())
}

impl Jvm {
    /// (module dir relative to the project root, fully qualified class) for a test path.
    fn class_of(&self, rel: &str) -> Option<(String, String)> {
        let rel = strip_root(&self.root, rel);
        let m = test_path_re().find(rel)?;
        let module = rel[..m.start()].trim_end_matches('/').to_string();
        let after = &rel[m.end()..];
        let (_, path) = after.split_once('/')?; // skip java|kotlin
        let fq = path.rsplit_once('.')?.0.replace('/', ".");
        Some((module, fq))
    }
}

impl Adapter for Jvm {
    fn name(&self) -> String {
        let n = if self.gradle { "gradle" } else { "maven" };
        if self.root.is_empty() { n.into() } else { format!("{n}@{}", self.root) }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        matches!(ext(rel), "java" | "kt") && under_root(&self.root, rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_lines(src, &|l| l.starts_with("//") || l.starts_with("/*") || l.starts_with('*'))
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static PKG: OnceLock<Regex> = OnceLock::new();
        static IMP: OnceLock<Regex> = OnceLock::new();
        static TYPE: OnceLock<Regex> = OnceLock::new();
        static TOK: OnceLock<Regex> = OnceLock::new();
        static TEST: OnceLock<Regex> = OnceLock::new();
        let pkg = PKG.get_or_init(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap());
        let imp = IMP.get_or_init(|| Regex::new(r"(?m)^\s*import\s+(?:static\s+)?([\w.]+(?:\.\*)?)").unwrap());
        let ty = TYPE.get_or_init(|| Regex::new(r"\b(?:class|interface|enum|object|record)\s+([A-Z]\w*)").unwrap());
        let tok = TOK.get_or_init(|| Regex::new(r"\b[A-Z][A-Za-z0-9_]*\b").unwrap());
        let test = TEST.get_or_init(|| Regex::new(r"@(?:\w+\.)*(?:Test|ParameterizedTest|RepeatedTest|TestFactory)\b|extends\s+TestCase").unwrap());
        let package = pkg.captures(src).map(|c| c[1].to_string()).unwrap_or_default();
        let mut provides = vec![format!("pkg:{package}")];
        let mut types: BTreeSet<String> = ty.captures_iter(src).map(|c| c[1].to_string()).collect();
        types.insert(stem(rel).to_string());
        for t in &types {
            provides.push(format!("fq:{}", if package.is_empty() { t.clone() } else { format!("{package}.{t}") }));
        }
        let mut imports: Vec<String> = imp.captures_iter(src).map(|c| format!("imp:{}", &c[1])).collect();
        let names: BTreeSet<&str> = tok.find_iter(src).map(|m| m.as_str()).filter(|n| !types.contains(*n)).collect();
        if !names.is_empty() {
            imports.push(format!("refs:{}:{}", package, names.into_iter().collect::<Vec<_>>().join(",")));
        }
        imports.sort();
        imports.dedup();
        let is_test = test_path_re().is_match(rel) && test.is_match(src);
        Extracted { imports, provides, is_test }
    }
    fn resolve(&self, _from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(i) = spec.strip_prefix("imp:") {
            if let Some(pkg) = i.strip_suffix(".*") {
                out.extend(idx.provided(&format!("pkg:{pkg}")));
                // `import a.b.C.*` (nested members) is also a class import.
                out.extend(idx.provided(&format!("fq:{pkg}")));
            } else {
                // Longest prefix that names a class (handles static and nested imports),
                // else a Kotlin top-level function/property: fall back to the package.
                let parts: Vec<&str> = i.split('.').collect();
                for n in (1..=parts.len()).rev() {
                    let hit = idx.provided(&format!("fq:{}", parts[..n].join(".")));
                    if !hit.is_empty() {
                        out.extend(hit);
                        break;
                    }
                    if n == parts.len() && parts.len() > 1 {
                        continue;
                    }
                }
                if out.is_empty() && parts.len() > 1 {
                    out.extend(idx.provided(&format!("pkg:{}", parts[..parts.len() - 1].join("."))));
                }
            }
        } else if let Some(rest) = spec.strip_prefix("refs:") {
            if let Some((pkg, names)) = rest.split_once(':') {
                for n in names.split(',') {
                    let fq = if pkg.is_empty() { n.to_string() } else { format!("{pkg}.{n}") };
                    out.extend(idx.provided(&format!("fq:{fq}")));
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts", "gradle.properties", "*.versions.toml", "gradle-wrapper.properties", "*.gradle", "*.gradle.kts"].iter().map(|s| s.to_string()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let tool = if self.gradle { if self.wrapper { "./gradlew" } else { "gradle" } } else if self.wrapper { "./mvnw" } else { "mvn" };
        let c = |argv: Vec<String>| Command { cwd: self.root.clone(), argv };
        if all {
            return vec![c(vec![tool.into(), "test".into()])];
        }
        let mut by_module: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in tests {
            if let Some((m, fq)) = self.class_of(t) {
                by_module.entry(m).or_default().push(fq);
            }
        }
        let mut cmds = Vec::new();
        for (module, classes) in by_module {
            let mut argv: Vec<String> = vec![tool.into()];
            if self.gradle {
                let task = if module.is_empty() { "test".to_string() } else { format!(":{}:test", module.replace('/', ":")) };
                argv.push(task);
                for cl in classes {
                    argv.push("--tests".into());
                    argv.push(cl);
                }
            } else {
                argv.push("test".into());
                if !module.is_empty() {
                    argv.extend(["-pl".into(), module.clone()]);
                }
                argv.push(format!("-Dtest={}", classes.join(",")));
                argv.push("-Dsurefire.failIfNoSpecifiedTests=false".into());
            }
            cmds.push(c(argv));
        }
        cmds
    }
}
