use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use trimtest_core::adapter::{join, strip_root, under_root};
use trimtest_core::{hash_str, Adapter, Command, Covered, CoverageRun, Extracted, Index, Unit, UnitKind};
use trimtest_graph::{swift_units, RawKind};

const SWIFT_STYLE: Style = Style { line_comment: "//", block_comments: true, nested_blocks: true, backtick_strings: false, triple_quotes: true, rust_raw: false, zig_multiline: false, single_quote: SingleQuote::Char, keep_comment: keep_nothing };

/// A target declared in `Package.swift`.
#[derive(Clone, Debug, Default)]
pub struct SwiftTarget {
    pub name: String,
    /// Directory relative to the package root.
    pub path: String,
    pub test: bool,
    pub deps: Vec<String>,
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

/// Targets, their directories (default `Sources/<name>`, `Tests/<name>`) and dependencies.
pub fn parse_package(text: &str) -> Vec<SwiftTarget> {
    let kind = Regex::new(r"\.(target|executableTarget|testTarget|macro|plugin|systemLibrary)\s*\(").unwrap();
    let name_re = Regex::new(r#"\bname\s*:\s*"([^"]+)""#).unwrap();
    let path_re = Regex::new(r#"\bpath\s*:\s*"([^"]+)""#).unwrap();
    let str_re = Regex::new(r#""([^"]+)""#).unwrap();
    let mut by_name: BTreeMap<String, SwiftTarget> = BTreeMap::new();
    for m in kind.captures_iter(text) {
        let whole = m.get(0).unwrap();
        let open = whole.end() - 1;
        let Some(close) = matching(text, open) else { continue };
        let args = &text[open + 1..close];
        let Some(name) = name_re.captures(args).map(|c| c[1].to_string()) else { continue };
        let is_test = &m[1] == "testTarget";
        let path = path_re.captures(args).map(|c| c[1].trim_matches('/').to_string()).unwrap_or_else(|| format!("{}/{}", if is_test { "Tests" } else { "Sources" }, name));
        let mut deps = Vec::new();
        if let Some(di) = args.find("dependencies") {
            if let Some(rel_open) = args[di..].find('[') {
                let open_idx = di + rel_open;
                if let Some(end) = matching(args, open_idx) {
                    deps.extend(str_re.captures_iter(&args[open_idx..end]).map(|c| c[1].to_string()));
                }
            }
        }
        let t = SwiftTarget { name: name.clone(), path, test: is_test, deps: deps.clone() };
        // `.target(name: "Foo")` inside a `dependencies:` list repeats a name without a body: keep the
        // declaration that carries the most information.
        match by_name.get(&name) {
            Some(old) if !old.deps.is_empty() || old.path != format!("Sources/{name}") => {}
            _ => {
                by_name.insert(name, t);
            }
        }
    }
    by_name.into_values().collect()
}

pub struct Swift {
    pub root: String,
    pub abs: PathBuf,
    pub targets: Vec<SwiftTarget>,
}

const NATIVE: &[&str] = &["c", "h", "m", "mm", "cpp", "hpp", "cc"];

impl Swift {
    /// (directory repo-relative, target name, is test target) of the target containing a file. With
    /// no parsable `Package.swift` the default `Sources/<t>` / `Tests/<t>` layout is assumed.
    fn target_info(&self, rel: &str) -> Option<(String, String, bool)> {
        let r = strip_root(&self.root, rel);
        if !self.targets.is_empty() {
            return self
                .targets
                .iter()
                .filter(|t| r.starts_with(&format!("{}/", t.path)))
                .max_by_key(|t| t.path.len())
                .map(|t| (join(&self.root, &t.path), t.name.clone(), t.test));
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
        static TYPE: OnceLock<Regex> = OnceLock::new();
        let ty = TYPE.get_or_init(|| Regex::new(r"(?m)^\s*(?:@\w+(?:\([^)]*\))?\s+)*(?:final\s+|public\s+|open\s+)*(?:class|struct)\s+(\w+)").unwrap());
        let mut filters: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for t in tests {
            let Some((_, target, _)) = self.target_info(t) else { continue };
            let src = std::fs::read_to_string(self.abs.join(strip_root(&self.root, t))).unwrap_or_default();
            let names: Vec<String> = ty.captures_iter(&src).map(|c| c[1].to_string()).collect();
            let e = filters.entry(target).or_default();
            if names.is_empty() {
                e.insert(String::new());
            } else {
                e.extend(names);
            }
        }
        let mut argv = Vec::new();
        for (target, names) in filters {
            for n in names {
                argv.push("--filter".into());
                argv.push(if n.is_empty() { format!("{target}.") } else { format!("{target}.{n}") });
            }
        }
        argv
    }

    fn dir_of_target(&self, name: &str) -> String {
        match self.targets.iter().find(|t| t.name == name) {
            Some(t) => join(&self.root, &t.path),
            None => join(&join(&self.root, "Sources"), name),
        }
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
        if !under_root(&self.root, rel) || file_name(rel) == "Package.swift" {
            return false;
        }
        match ext(rel) {
            "swift" => true,
            e if NATIVE.contains(&e) => self.target_info(rel).is_some(),
            _ => false,
        }
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        if ext(rel) == "swift" { fp_clike(src, &SWIFT_STYLE) } else { trimtest_core::hash_str(src) }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        if ext(rel) != "swift" {
            return Extracted { imports: vec!["self:".into()], ..Default::default() };
        }
        static IMP: OnceLock<Regex> = OnceLock::new();
        static MACRO: OnceLock<Regex> = OnceLock::new();
        static TEST: OnceLock<Regex> = OnceLock::new();
        // `@testable`, `@_exported`, `@preconcurrency`, `public`/`package` access modifiers and
        // `import struct Foo.Bar` forms.
        let imp = IMP.get_or_init(|| Regex::new(r"(?m)^[ \t]*(?:@\w+(?:\([^)]*\))?[ \t]+)*(?:(?:public|internal|package|private|fileprivate)[ \t]+)?import[ \t]+(?:(?:class|struct|enum|protocol|typealias|func|var|let)[ \t]+)?([A-Za-z_]\w*)").unwrap());
        let mac = MACRO.get_or_init(|| Regex::new(r#"#externalMacro\(\s*module:\s*"([^"]+)""#).unwrap());
        let test = TEST.get_or_init(|| Regex::new(r"XCTestCase|@Test\b|@Suite\b|import\s+Testing").unwrap());
        let mut imports: BTreeSet<String> = imp.captures_iter(src).map(|c| format!("mod:{}", &c[1])).collect();
        imports.extend(mac.captures_iter(src).map(|c| format!("mod:{}", &c[1])));
        // Everything inside a SwiftPM target sees the rest of the target without imports.
        imports.insert("self:".into());
        let is_test = matches!(self.target_info(rel), Some((_, _, true))) && test.is_match(src);
        Extracted { imports: imports.into_iter().collect(), provides: vec![], is_test, reads: vec![] }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if spec == "self:" {
            let Some((dir, _, _)) = self.target_info(from) else { return vec![] };
            return idx.under(&dir);
        }
        let Some(m) = spec.strip_prefix("mod:") else { return vec![] };
        idx.under(&self.dir_of_target(m))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["Package.swift", "Package.resolved", "*.xcconfig", ".swift-version"].iter().map(|s| s.to_string()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = vec!["swift".into(), "test".into()];
        if !all {
            argv.extend(self.filter_args(tests));
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        if ext(rel) != "swift" {
            return None;
        }
        Some(
            swift_units(src)?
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
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new(r"\bProcess\(\)|\bNSTask\b|posix_spawn|\bPipe\(\)").unwrap()).is_match(src)
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        tool_output(&["swift", "--version"], &abs_root.join(&self.root))
    }
    fn coverage(&self, test: &str, abs_root: &Path, _scratch: &Path) -> Option<CoverageRun> {
        let (_, _, is_test) = self.target_info(test)?;
        if !is_test || ext(test) != "swift" {
            return None;
        }
        let mut argv: Vec<String> = vec!["swift".into(), "test".into(), "--enable-code-coverage".into()];
        argv.extend(self.filter_args(&[test.to_string()]));
        let proj = abs_root.join(&self.root);
        let (root, build) = (abs_root.to_path_buf(), proj.join(".build"));
        let clean = build.clone();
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
                for d in codecov_dirs(&build) {
                    for e in std::fs::read_dir(&d)?.flatten() {
                        let p = e.path();
                        if p.extension().is_some_and(|x| x == "json") {
                            found = true;
                            for (f, lines, covered, count) in crate::cov::llvm_cov_segments(&std::fs::read_to_string(&p)?)? {
                                let Some(rel) = crate::cov::to_repo_rel(&root, &root, &f) else { continue };
                                if covered > 0 {
                                    cov.files.insert(rel.clone());
                                    cov.lines.entry(rel.clone()).or_default().extend(lines);
                                }
                                if count == 0 {
                                    cov.opaque.insert(rel);
                                }
                            }
                        }
                    }
                }
                anyhow::ensure!(found, "swift test produced no coverage report");
                Ok(cov)
            }),
        })
    }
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
}
