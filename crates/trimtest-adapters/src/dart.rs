use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use trimtest_core::{Adapter, Command, CoverageRun, Covered, Extracted, Index, Unit};
use trimtest_graph::dart_units;

const DART_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: true,
    backtick_strings: false,
    triple_quotes: true,
    rust_raw: false,
    zig_multiline: false,
    single_quote: SingleQuote::Str,
    keep_comment: |c| c.starts_with("///"),
};

/// The directory an interpolated path certainly sits in: its text before the first `$`, cut at any glob metacharacter,
/// then up to the last `/` (`test/fixtures/${name}.json` gives `test/fixtures`). Empty when no directory is literal.
fn literal_dir(path: &str) -> &str {
    let before = path.split('$').next().unwrap_or("");
    let literal = before.split(['*', '?', '[', ']', '{', '}']).next().unwrap_or("");
    literal.rfind('/').map_or("", |i| &literal[..i])
}

/// `src` with line and (nested) block comments blanked, string literals kept whole.
fn blank_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let (mut i, mut start) = (0, 0);
    while i < b.len() {
        match b[i] {
            q @ (b'"' | b'\'') => {
                if b[i..].starts_with(&[q, q, q]) {
                    // Triple-quoted: runs to the next triple quote.
                    let close = [q, q, q];
                    i += 3;
                    while i < b.len() && !b[i..].starts_with(&close) {
                        i += if b[i] == b'\\' { 2 } else { 1 };
                    }
                    i = (i + 3).min(b.len());
                } else {
                    i += 1;
                    while i < b.len() && b[i] != q && b[i] != b'\n' {
                        i += if b[i] == b'\\' { 2 } else { 1 };
                    }
                    i = (i + 1).min(b.len());
                }
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                out.push_str(&src[start..i]);
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                start = i;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                out.push_str(&src[start..i]);
                out.push(' ');
                let mut depth = 0;
                while i < b.len() {
                    if b[i..].starts_with(b"/*") {
                        depth += 1;
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                start = i.min(b.len());
            }
            _ => i += 1,
        }
    }
    out.push_str(&src[start.min(b.len())..]);
    out
}

#[derive(Clone)]
pub struct Dart {
    pub root: String,
    pub package: String,
    pub flutter: bool,
    /// Path dependencies and pub-workspace members: (package name, repo-relative dir).
    pub local_packages: Vec<(String, String)>,
    /// Repo-relative globs of the assets, fonts and shaders the pubspec declares. Flutter loads them by name at run
    /// time (`rootBundle`, `Image.asset`, `FontLoader`), so an edit to one can change any test.
    pub assets: Vec<String>,
    /// Set when the package uses Patrol: its tests need a device and belong to the `patrol` adapter, so this
    /// adapter must never hand them to `flutter test`.
    pub patrol: Option<PatrolCfg>,
}

impl Adapter for Dart {
    fn name(&self) -> String {
        let n = if self.flutter { "flutter" } else { "dart" };
        if self.root.is_empty() {
            n.into()
        } else {
            format!("{n}@{}", self.root)
        }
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
        let is_test = rel.ends_with("_test.dart")
            && under_root(&self.root, rel)
            && !rel.split('/').any(|c| c == "integration_test")
            && !self.patrol.as_ref().is_some_and(|p| p.is_patrol_file(&self.root, rel, src));
        // Data files named by a string literal: fixtures, goldens, assets. Flutter tests run from the package root,
        // so a path may be relative to it or to the file itself.
        static DATA: OnceLock<Regex> = OnceLock::new();
        static GOLDEN: OnceLock<Regex> = OnceLock::new();
        let data = DATA.get_or_init(|| Regex::new(r#"['"]([^'"$\\\s:]+\.[A-Za-z0-9]{1,6})['"]"#).unwrap());
        let golden = GOLDEN.get_or_init(|| Regex::new(r#"matchesGoldenFile\(\s*([^)\s])"#).unwrap());
        // A path with an interpolation (`'test/fixtures/$name.json'`): any file in its literal directory could be it.
        static INTERP: OnceLock<Regex> = OnceLock::new();
        static INTERP_BARE: OnceLock<Regex> = OnceLock::new();
        let interp = INTERP.get_or_init(|| Regex::new(r#"['"]([^'"$\\\s:]*\$[^'"\\\s:]*\.[A-Za-z0-9]{1,6})['"]"#).unwrap());
        // An interpolated path with no extension (`'test/fixtures/$name'`). Only strings containing a `/` are paths;
        // `'$count items'` and similar prose never reach the glob.
        let interp_bare = INTERP_BARE.get_or_init(|| Regex::new(r#"['"]([^'"\\\s:]*\$[^'"\\\s:]*)['"]"#).unwrap());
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
        let interpolated = interp.captures_iter(src).chain(interp_bare.captures_iter(src).filter(|c| c[1].contains('/')));
        for c in interpolated {
            if c[1].ends_with(".dart") {
                continue;
            }
            let dir = literal_dir(&c[1]);
            let mut globs: Vec<String> = Vec::new();
            if !dir.is_empty() {
                for base in [self.root.as_str(), parent(rel)] {
                    if let Some(p) = normalize(&join(base, dir)).filter(|p| !p.is_empty()) {
                        globs.push(format!("{p}/**"));
                    }
                }
            }
            if globs.is_empty() {
                globs.push("**".into());
            }
            reads.extend(globs);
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
        Some(dart_units(src)?.into_iter().map(crate::util::raw_unit).collect())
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
        if idx.has(&target) {
            vec![target]
        } else {
            vec![]
        }
    }
    fn full_run_triggers(&self) -> Vec<String> {
        // `.arb` files feed the generated localizations; declared assets are loaded by name at run time.
        ["pubspec.yaml", "pubspec.lock", "build.yaml", "l10n.yaml", "dart_test.yaml", "analysis_options.yaml", "*.arb"].iter().map(|s| s.to_string()).chain(self.assets.iter().cloned()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = vec![if self.flutter { "flutter" } else { "dart" }.into(), "test".into()];
        if !all {
            argv.extend(rel_args(&self.root, tests).iter().map(|t| safe_arg(t)));
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        // Comments never run: `// do not use Process.run` must not mark a widely imported file as spawning.
        crate::util::re(&RE, r"\bProcess\.(run|runSync|start)\b|\bIsolate\.spawnUri\b").is_match(&blank_comments(src))
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        tool_output(&[if self.flutter { "flutter" } else { "dart" }, "--version"], &abs_root.join(&self.root))
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        if !test.ends_with("_test.dart") {
            return None;
        }
        let rel = safe_arg(strip_root(&self.root, test));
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

// ---------------------------------------------------------------- Patrol

/// Patrol (`patrol_cli`) settings of a Flutter package.
#[derive(Clone, Debug, PartialEq)]
pub struct PatrolCfg {
    /// `patrol: test_directory:` (default `patrol_test`), relative to the package.
    pub test_dir: String,
    /// `patrol: test_file_suffix:` (default `_test.dart`).
    pub suffix: String,
}

/// Does the source call `patrolTest(`? A mention in a `//` comment does not count.
fn calls_patrol_test(src: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"\bpatrolTest\s*\(").unwrap());
    src.lines().any(|l| re.is_match(l.split("//").next().unwrap_or("")))
}

impl Default for PatrolCfg {
    fn default() -> Self {
        PatrolCfg { test_dir: "patrol_test".into(), suffix: "_test.dart".into() }
    }
}

impl PatrolCfg {
    /// Is `rel` a Patrol test? Anything in the configured test directory, and any test file that calls
    /// `patrolTest(` (3.x projects keep them in `integration_test/`).
    pub fn is_patrol_file(&self, root: &str, rel: &str, src: &str) -> bool {
        under_root(root, rel) && rel.ends_with(&self.suffix) && (under_root(&join(root, &self.test_dir), rel) || calls_patrol_test(src))
    }
}

/// Read the `patrol:` block of a pubspec. `None` when the package does not use Patrol: no `patrol` dependency, no
/// block, and no `patrolTest(` in the test directories.
pub fn patrol_config(abs_root: &Path, dir: &str, spec: &str) -> Option<PatrolCfg> {
    static DEP: OnceLock<Regex> = OnceLock::new();
    let dep = DEP.get_or_init(|| Regex::new(r"(?m)^[ \t]+patrol:").unwrap());
    let mut cfg = PatrolCfg { test_dir: "patrol_test".into(), suffix: "_test.dart".into() };
    let mut in_block = false;
    let mut has_block = false;
    let mut indent: Option<usize> = None;
    for l in spec.lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let ind = l.len() - l.trim_start().len();
        if ind == 0 {
            in_block = t.starts_with("patrol:");
            has_block |= in_block;
            indent = None;
            continue;
        }
        if !in_block {
            continue;
        }
        if *indent.get_or_insert(ind) != ind {
            continue; // nested (`android:`, `ios:`)
        }
        let value = |k: &str| t.strip_prefix(k).map(|v| v.split(" #").next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'').trim_matches('/').to_string()).filter(|v| !v.is_empty());
        if let Some(v) = value("test_directory:") {
            cfg.test_dir = v;
        } else if let Some(v) = value("test_file_suffix:") {
            cfg.suffix = v;
        }
    }
    if dep.is_match(spec) || has_block {
        return Some(cfg);
    }
    // No declaration: a test calling `patrolTest(` still needs the Patrol runner.
    let base = abs_root.join(dir);
    let mut stack: Vec<(std::path::PathBuf, usize)> = ["integration_test", cfg.test_dir.as_str()].iter().map(|d| (base.join(d), 0)).collect();
    while let Some((d, depth)) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth < 4 {
                    stack.push((p, depth + 1));
                }
            } else if p.to_string_lossy().ends_with(&cfg.suffix) && std::fs::read_to_string(&p).is_ok_and(|t| calls_patrol_test(&t)) {
                return Some(cfg);
            }
        }
    }
    None
}

/// Flutter Patrol: native-automation tests run by `patrol test` on a device or emulator. They share the package's
/// `.dart` files with [`Dart`] (same import graph) but are a separate kind so `flutter test` never receives them.
/// There is no recording tier: the run needs a device and its coverage is not collected.
pub struct DartPatrol {
    pub dart: Dart,
    /// `[runner] patrol = "..."`: replaces the `patrol` executable (`fvm dart run patrol_cli`, a full path).
    pub prefix: Vec<String>,
}

impl DartPatrol {
    fn cfg(&self) -> PatrolCfg {
        self.dart.patrol.clone().unwrap_or_default()
    }
    fn unrunnable_with(&self, tests: &[String], device: bool) -> Vec<String> {
        if device {
            Vec::new()
        } else {
            tests.to_vec()
        }
    }
}

impl Adapter for DartPatrol {
    fn name(&self) -> String {
        if self.dart.root.is_empty() {
            "patrol".into()
        } else {
            format!("patrol@{}", self.dart.root)
        }
    }
    fn root(&self) -> &str {
        &self.dart.root
    }
    fn owns(&self, rel: &str) -> bool {
        self.dart.owns(rel)
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        self.dart.fingerprint(rel, src)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let mut ex = self.dart.extract(rel, src);
        ex.is_test = ext(rel) == "dart" && self.cfg().is_patrol_file(&self.dart.root, rel, src);
        ex
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        self.dart.resolve(from, spec, idx)
    }
    fn full_run_triggers(&self) -> Vec<String> {
        // The app under test is built from the native projects; Patrol drives it through them.
        let root = &self.dart.root;
        let mut t = self.dart.full_run_triggers();
        t.extend(["android/**", "ios/**", "macos/**", "linux/**", "windows/**", "web/**"].iter().map(|d| join(root, d)));
        t.push(join(root, ".patrol.env"));
        t
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        // `PATROL_FLUTTER_COMMAND` (fvm, a pinned SDK) is read by patrol itself from the inherited environment.
        let mut argv: Vec<String> = if self.prefix.is_empty() { vec!["patrol".into()] } else { self.prefix.clone() };
        argv.push("test".into());
        if !all {
            for t in rel_args(&self.dart.root, tests) {
                argv.extend(["--target".into(), safe_arg(&t)]);
            }
        }
        vec![Command { cwd: self.dart.root.clone(), argv }]
    }
    fn unrunnable(&self, tests: &[String]) -> Vec<String> {
        self.unrunnable_with(tests, crate::mobile::device_available())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An isolate runs a function of this VM; only `spawnUri` loads a script the import graph cannot see (#85).
    #[test]
    fn an_isolate_is_not_a_process() {
        let d = plain_dart();
        assert!(!d.spawns_processes("await Isolate.spawn(_run, [port.sendPort, x]);"));
        assert!(d.spawns_processes("await Isolate.spawnUri(uri, [], null);"));
        assert!(d.spawns_processes("await Process.run('ls', []);") && d.spawns_processes("Process.start('ls', []);"));
        assert!(!d.spawns_processes("// Process.run is not used\n/* a /* nested */ Process.start */\nvoid f() {}\n"));
        assert!(d.spawns_processes("/* note */ Process.run('ls', []);") && d.spawns_processes("var u = 'http://x'; Process.run('ls', []);"));
    }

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
        let a = Dart { root: String::new(), package: "p".into(), flutter: true, local_packages: vec![], assets: vec![], patrol: None };
        let run = a.coverage("test/a_test.dart", d.path(), scratch.path()).unwrap();
        let cov = (run.parse)().unwrap();
        assert!(cov.files.contains("lib/a.dart"));
        assert!(cov.opaque.contains("testing/fake.dart"), "{:?}", cov.opaque);
    }

    fn patrol_pkg(root: &str) -> Dart {
        Dart {
            root: root.into(),
            package: "demo".into(),
            flutter: true,
            local_packages: vec![],
            assets: vec![],
            patrol: Some(PatrolCfg { test_dir: "patrol_test".into(), suffix: "_test.dart".into() }),
        }
    }

    #[test]
    fn flutter_adapter_excludes_patrol_files() {
        let d = patrol_pkg("");
        assert!(!d.extract("patrol_test/a_test.dart", "void main() {}\n").is_test, "test directory");
        assert!(!d.extract("test/b_test.dart", "void main() {\n  patrolTest('x', (\\$) async {});\n}\n").is_test, "patrolTest call outside the directory");
        assert!(d.extract("test/c_test.dart", "void main() { test('x', () {}); }\n").is_test, "plain unit test stays with flutter");
        assert!(d.extract("test/d_test.dart", "// patrolTest( is mentioned in a comment\nvoid main() {}\n").is_test, "a mention is not a call");
        let plain = Dart { patrol: None, ..patrol_pkg("") };
        assert!(plain.extract("test/b_test.dart", "void main() {\n  patrolTest('x', (\\$) async {});\n}\n").is_test, "without Patrol nothing is excluded");
    }

    #[test]
    fn patrol_adapter_claims_exactly_the_patrol_files() {
        let p = DartPatrol { dart: patrol_pkg("app"), prefix: vec![] };
        assert!(p.extract("app/patrol_test/a_test.dart", "void main() {}\n").is_test);
        assert!(p.extract("app/integration_test/b_test.dart", "void main() { patrolTest('x', (t) async {}); }\n").is_test);
        assert!(!p.extract("app/integration_test/c_test.dart", "void main() { testWidgets('x', (t) async {}); }\n").is_test, "plain integration_test is not Patrol");
        assert!(!p.extract("app/test/d_test.dart", "void main() {}\n").is_test);
        assert!(!p.extract("app/patrol_test/helper.dart", "void main() {}\n").is_test, "suffix");
        assert_eq!(p.name(), "patrol@app");
    }

    #[test]
    fn patrol_block_sets_directory_and_suffix_and_ignores_nested_keys() {
        let d = tempfile::tempdir().unwrap();
        let spec =
            "name: demo\ndev_dependencies:\n  patrol: ^4.0.0\npatrol:\n  app_name: Demo # x\n  test_directory: e2e/\n  test_file_suffix: \"_patrol.dart\"\n  android:\n    test_directory: ignored\n";
        let c = patrol_config(d.path(), "", spec).unwrap();
        assert_eq!((c.test_dir.as_str(), c.suffix.as_str()), ("e2e", "_patrol.dart"));
        let c = patrol_config(d.path(), "", "name: demo\ndev_dependencies:\n  patrol: ^4.0.0\n").unwrap();
        assert_eq!((c.test_dir.as_str(), c.suffix.as_str()), ("patrol_test", "_test.dart"));
        assert!(patrol_config(d.path(), "", "name: demo\ndependencies:\n  patrol_finders: ^2.0.0\n").is_none(), "patrol_finders alone is a widget-test helper");
    }

    #[test]
    fn patrol_is_detected_from_a_patrol_test_call_without_the_dependency() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("integration_test")).unwrap();
        std::fs::write(d.path().join("integration_test/a_test.dart"), "void main() { patrolTest('a', (t) async {}); }\n").unwrap();
        assert!(patrol_config(d.path(), "", "name: demo\n").is_some());
        std::fs::write(d.path().join("integration_test/a_test.dart"), "void main() { testWidgets('a', (t) async {}); }\n").unwrap();
        assert!(patrol_config(d.path(), "", "name: demo\n").is_none());
    }

    #[test]
    fn patrol_run_commands_target_each_file_and_leave_flutter_command_to_the_environment() {
        let p = DartPatrol { dart: patrol_pkg("app"), prefix: vec![] };
        let c = p.run_commands(&["app/patrol_test/a_test.dart".into(), "app/patrol_test/sub/b_test.dart".into()], false);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].cwd, "app");
        assert_eq!(c[0].argv, ["patrol", "test", "--target", "patrol_test/a_test.dart", "--target", "patrol_test/sub/b_test.dart"]);
        // PATROL_FLUTTER_COMMAND is read by patrol from the environment trimtest passes on: no flag may override it.
        assert!(!c[0].argv.iter().any(|a| a.contains("flutter-command")));
        assert_eq!(p.run_commands(&[], true)[0].argv, ["patrol", "test"]);
        let custom = DartPatrol { dart: patrol_pkg(""), prefix: vec!["fvm".into(), "dart".into(), "run".into(), "patrol_cli".into()] };
        assert_eq!(custom.run_commands(&["patrol_test/a_test.dart".into()], false)[0].argv[..5], ["fvm", "dart", "run", "patrol_cli", "test"]);
    }

    #[test]
    fn patrol_native_dirs_and_config_are_full_run_triggers() {
        let p = DartPatrol { dart: patrol_pkg("app"), prefix: vec![] };
        let t = p.full_run_triggers();
        for want in ["app/android/**", "app/ios/**", "app/macos/**", "app/linux/**", "app/windows/**", "pubspec.yaml", "pubspec.lock", "app/.patrol.env"] {
            assert!(t.iter().any(|g| g == want), "{want} missing from {t:?}");
        }
        assert!(t.iter().any(|g| trimtest_core::glob::matches(g, "app/ios/Runner/Info.plist")));
        assert!(t.iter().any(|g| trimtest_core::glob::matches(g, "app/android/app/build.gradle")));
        assert!(!t.iter().any(|g| trimtest_core::glob::matches(g, "other/android/x.gradle")), "another package's native dir");
    }

    #[test]
    fn patrol_is_unrunnable_without_a_device_and_has_no_recording() {
        let p = DartPatrol { dart: patrol_pkg(""), prefix: vec![] };
        let tests = vec!["patrol_test/a_test.dart".to_string()];
        assert_eq!(p.unrunnable_with(&tests, false), tests);
        assert!(p.unrunnable_with(&tests, true).is_empty());
        let d = tempfile::tempdir().unwrap();
        let s = tempfile::tempdir().unwrap();
        assert!(p.coverage("patrol_test/a_test.dart", d.path(), s.path()).is_none());
    }

    fn plain_dart() -> Dart {
        Dart { root: String::new(), package: "p".into(), flutter: true, local_packages: vec![], assets: vec![], patrol: None }
    }

    #[test]
    fn interpolated_fixture_path_reads_its_literal_directory() {
        let src = "void main() {\n  final a = File('test/fixtures/$name.json');\n  final b = File('test/fixtures/${name}.json');\n}\n";
        let ex = plain_dart().extract("test/a_test.dart", src);
        assert!(ex.reads.contains(&"test/fixtures/**".to_string()), "{:?}", ex.reads);
        assert!(ex.reads.iter().any(|g| trimtest_core::glob::matches(g, "test/fixtures/user.json")), "{:?}", ex.reads);
    }

    #[test]
    fn interpolated_path_without_literal_directory_widens_to_every_file() {
        let ex = plain_dart().extract("test/a_test.dart", "void main() {\n  final s = File('$dir/x.json');\n}\n");
        assert!(ex.reads.contains(&"**".to_string()), "{:?}", ex.reads);
    }

    #[test]
    fn interpolated_path_without_extension_reads_its_literal_directory() {
        let src = "void main() {\n  final a = File('test/fixtures/$name');\n  final b = File('fixtures/${kind}');\n}\n";
        let ex = plain_dart().extract("test/a_test.dart", src);
        assert!(ex.reads.contains(&"test/fixtures/**".to_string()), "{:?}", ex.reads);
        assert!(ex.reads.iter().any(|g| trimtest_core::glob::matches(g, "test/fixtures/user")), "{:?}", ex.reads);
        assert!(ex.reads.contains(&"fixtures/**".to_string()), "{:?}", ex.reads);
    }

    #[test]
    fn interpolated_text_without_a_path_adds_no_reads() {
        let ex = plain_dart().extract("test/a_test.dart", "void main() {\n  print('$count items');\n}\n");
        assert!(ex.reads.is_empty(), "{:?}", ex.reads);
    }

    /// CodeRabbit 4827873919: an unimported helper's `fixtures/$name.json` read must not hide the filename fallback
    /// that selects `test/a_test.dart` (which mentions `user.json`) when `app/fixtures/user.json` changes.
    #[test]
    fn an_unimported_pattern_read_does_not_hide_a_test_that_names_the_fixture() {
        let d = tempfile::tempdir().unwrap();
        for (rel, body) in [
            ("app/fixtures/user.json", "{}\n"),
            ("app/test/helper.dart", "String load(String name) => File('fixtures/$name.json').readAsStringSync();\n"),
            ("app/test/a_test.dart", "void main() { File('fixtures/' + 'user.json'); }\n"),
        ] {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Dart { root: "app".into(), package: "app".into(), flutter: false, local_packages: vec![], assets: vec![], patrol: None })];
        let cfg = trimtest_core::config::Config::default();
        let sc = trimtest_core::select::scan(d.path(), &adapters, &cfg, None).unwrap();
        let base = trimtest_core::select::Baseline::Git { changed: vec!["app/fixtures/user.json".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = trimtest_core::select::select(&sc, &adapters, &cfg, &base, &[], None, trimtest_core::select::Tier::Static).unwrap();
        let picked: Vec<&str> = sel.adapters[0].selected.iter().map(|t| t.test.as_str()).collect();
        assert_eq!(picked, vec!["app/test/a_test.dart"], "{:?}", sel.adapters[0].selected);
    }
}
