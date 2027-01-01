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

/// Suffixes that name a host or a web page rather than a data file: `'$base.example.com'` is not `**/*.com`.
const NON_DATA_EXT: &[&str] = &["com", "org", "net", "io", "dev", "app", "co", "uk", "de", "html", "htm", "php", "aspx", "js"];

/// Is the string literal that follows `before` the argument of a filesystem or asset call (`File(`, `rootBundle.load(`,
/// `Image.asset(`...)? Then it is a path even without an extension or a literal directory.
fn is_file_api_arg(before: &str) -> bool {
    let b = before.trim_end();
    let Some(b) = b.strip_suffix('(') else { return false };
    let b = b.trim_end();
    ["File", "Directory", "Link", "Uri.file", "rootBundle.load", "rootBundle.loadString", "AssetImage", "Image.asset", ".asset"]
        .iter()
        .any(|n| b.strip_suffix(n).is_some_and(|rest| n.starts_with('.') || !rest.ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.')))
}

/// Does the library's `@TestOn('...')` selector rule out the VM, where `dart test` / `flutter test` run? Such a file
/// runs no tests and the runner exits non-zero ("No tests ran"). Only a selector that is certainly false on the VM
/// counts: operating-system and unknown names may match.
fn vm_excluded(src: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r#"^\s*@TestOn\(\s*(?:'([^']*)'|"([^"]*)")\s*\)"#).unwrap());
    // The annotation sits before the first directive; stop at the first line of code.
    for l in src.lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        if let Some(c) = re.captures(l) {
            let expr = c.get(1).or_else(|| c.get(2)).map_or("", |m| m.as_str());
            return selector_on_vm(expr) == Some(false);
        }
        if t.starts_with('@') || t.starts_with("library") {
            continue;
        }
        break;
    }
    false
}

/// Three-valued evaluation of a platform selector for the VM: `None` when it depends on something unknown.
fn selector_on_vm(expr: &str) -> Option<bool> {
    fn or(t: &[String], i: &mut usize) -> Option<bool> {
        let mut v = and(t, i);
        while t.get(*i).is_some_and(|x| x == "||") {
            *i += 1;
            let r = and(t, i);
            v = match (v, r) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            };
        }
        v
    }
    fn and(t: &[String], i: &mut usize) -> Option<bool> {
        let mut v = not(t, i);
        while t.get(*i).is_some_and(|x| x == "&&") {
            *i += 1;
            let r = not(t, i);
            v = match (v, r) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
        }
        v
    }
    fn not(t: &[String], i: &mut usize) -> Option<bool> {
        match t.get(*i).map(String::as_str) {
            Some("!") => {
                *i += 1;
                not(t, i).map(|b| !b)
            }
            Some("(") => {
                *i += 1;
                let v = or(t, i);
                if t.get(*i).is_some_and(|x| x == ")") {
                    *i += 1;
                    v
                } else {
                    None
                }
            }
            Some(id) => {
                *i += 1;
                match id {
                    "vm" | "dart-vm" => Some(true),
                    "browser" | "js" | "chrome" | "firefox" | "safari" | "edge" | "node" | "wasm" | "dart2js" => Some(false),
                    _ => None,
                }
            }
            None => None,
        }
    }
    let mut toks: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = expr.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            cur.push(c);
            continue;
        }
        if !cur.is_empty() {
            toks.push(std::mem::take(&mut cur));
        }
        match c {
            '|' | '&' if chars.peek() == Some(&c) => {
                chars.next();
                toks.push(format!("{c}{c}"));
            }
            '!' | '(' | ')' => toks.push(c.to_string()),
            c if c.is_whitespace() => {}
            _ => return None,
        }
    }
    if !cur.is_empty() {
        toks.push(cur);
    }
    let mut i = 0;
    let v = or(&toks, &mut i);
    if i == toks.len() {
        v
    } else {
        None
    }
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
    /// Directories of the pub-workspace / melos members this adapter absorbs: their `test/` folders hold tests it runs.
    pub members: Vec<String>,
    /// Directories a full run runs `dart test` / `flutter test` in, each with its own tool (`true` = flutter): the root
    /// and every member that has a `test/` folder. A workspace root's own `dart test` does not run its members'
    /// tests, and fails when it has no `test/`. Empty: run once at `root`.
    pub full_runs: Vec<(String, bool)>,
    /// Repo-relative globs of the assets, fonts and shaders the pubspec declares. Flutter loads them by name at run
    /// time (`rootBundle`, `Image.asset`, `FontLoader`), so an edit to one can change any test.
    pub assets: Vec<String>,
    /// Set when the package uses Patrol: its tests need a device and belong to the `patrol` adapter, so this
    /// adapter must never hand them to `flutter test`.
    pub patrol: Option<PatrolCfg>,
}

impl Adapter for Dart {
    fn reads_skip(&self, glob: &str, changed: &str) -> bool {
        glob == "**" && changed.ends_with(".dart")
    }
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
        // `dart test` looks only in `test/`: a package nested below (`example/`, with its own pubspec) is not this one.
        let in_test_dir = std::iter::once(self.root.as_str()).chain(self.members.iter().map(String::as_str)).any(|r| under_root(&join(r, "test"), rel));
        let is_test = rel.ends_with("_test.dart")
            && in_test_dir
            && !rel.split('/').any(|c| c == "integration_test")
            && !vm_excluded(src)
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
            let mut ext = c[1].rsplit_once('.').map(|(_, e)| e).filter(|e| !e.contains(['/', '$']));
            let file_api = c.get(0).is_some_and(|m| is_file_api_arg(&src[..m.start()]));
            // No literal directory: any file could be it. Dart source is never data, a web/TLD-like suffix
            // (`'$base.example.com'`) names a host or page, and an extensionless string (`'$base/users/$id'`) is a URL
            // or a format. Widening those to `**` made every hub that builds one "read" every changed file (issue
            // 109). Unless the string is the argument of a filesystem or asset call, where it is certainly a path.
            if dir.is_empty() {
                if ext.is_some_and(|e| NON_DATA_EXT.contains(&e.to_ascii_lowercase().as_str())) {
                    ext = None;
                }
                if ext.is_none() && !file_api {
                    continue;
                }
            }
            let mut globs: Vec<String> = Vec::new();
            if !dir.is_empty() {
                for base in [self.root.as_str(), parent(rel)] {
                    if let Some(p) = normalize(&join(base, dir)).filter(|p| !p.is_empty()) {
                        globs.push(format!("{p}/**"));
                    }
                }
            }
            if globs.is_empty() {
                // Only a string with no literal directory and a real extension may narrow to that extension.
                match ext.filter(|_| dir.is_empty()) {
                    Some(e) => globs.push(format!("**/*.{e}")),
                    None => globs.push("**".into()),
                }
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
        // `flutter_test_config.dart` wraps every test below its directory; `pubspec_overrides.yaml` and `melos.yaml`
        // change which packages resolve. Path dependencies and members may sit outside this root, so name theirs.
        let own = ["pubspec.yaml", "pubspec.lock", "build.yaml", "l10n.yaml", "dart_test.yaml", "analysis_options.yaml", "*.arb", "flutter_test_config.dart", "pubspec_overrides.yaml", "melos.yaml"];
        let deps = self.local_packages.iter().flat_map(|(_, d)| ["pubspec.yaml", "pubspec_overrides.yaml", "flutter_test_config.dart"].map(|f| join(d, f)));
        own.iter().map(|s| s.to_string()).chain(deps).chain(self.assets.iter().cloned()).collect()
    }
    fn external_roots(&self) -> Vec<String> {
        // Path dependencies that lie outside this package, as `../` paths from its root.
        let from: Vec<&str> = self.root.split('/').filter(|c| !c.is_empty()).collect();
        let mut out: Vec<String> = Vec::new();
        for (_, d) in self.local_packages.iter().filter(|(_, d)| !under_root(&self.root, d)) {
            let to: Vec<&str> = d.split('/').filter(|c| !c.is_empty()).collect();
            let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
            let mut parts: Vec<&str> = vec![".."; from.len() - common];
            parts.extend(&to[common..]);
            out.push(parts.join("/"));
        }
        out.sort();
        out.dedup();
        out
    }
    fn tolerates_exit(&self, _argv: &[String], code: i32, output_tail: &str) -> bool {
        // A file whose tests are all gated out (`@TestOn`, a tag the config skips) runs nothing: `dart test` exits 79
        // and `flutter test` exits 1, both printing "No tests ran". The tests ran no code, so it is not a failure.
        code != 0 && output_tail.contains("No tests ran") && !output_tail.contains("Some tests failed")
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        if all && !self.full_runs.is_empty() {
            return self.full_runs.iter().map(|(cwd, flutter)| Command { cwd: cwd.clone(), argv: vec![if *flutter { "flutter" } else { "dart" }.into(), "test".into()] }).collect();
        }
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
        let version = tool_output(&[if self.flutter { "flutter" } else { "dart" }, "--version"], &abs_root.join(&self.root));
        // Recordings made before the files that `flutter test --coverage` never lists were kept apart can miss tests: the
        // suffix retires them. `dart test` lists what it loads, so its recordings are sound.
        if self.flutter {
            format!("{version} (unmeasured files apart)")
        } else {
            version
        }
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
                                        cov.unmeasured.insert(r.clone());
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
    fn reads_skip(&self, glob: &str, changed: &str) -> bool {
        glob == "**" && changed.ends_with(".dart")
    }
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
        let a = Dart { root: String::new(), package: "p".into(), flutter: true, local_packages: vec![], members: vec![], assets: vec![], patrol: None, full_runs: vec![] };
        let run = a.coverage("test/a_test.dart", d.path(), scratch.path()).unwrap();
        let cov = (run.parse)().unwrap();
        assert!(cov.files.contains("lib/a.dart"));
        assert!(cov.opaque.contains("testing/fake.dart"), "{:?}", cov.opaque);
    }

    #[test]
    fn a_full_run_in_a_workspace_runs_every_package_from_its_own_directory() {
        let a = Dart { members: vec!["packages/a".into(), "packages/b".into()], full_runs: vec![("packages/a".into(), false), ("packages/b".into(), true)], ..plain_dart() };
        let c = a.run_commands(&[], true);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].cwd.as_str(), c[0].argv.clone()), ("packages/a", vec!["dart".to_string(), "test".into()]));
        assert_eq!((c[1].cwd.as_str(), c[1].argv.clone()), ("packages/b", vec!["flutter".to_string(), "test".into()]));
    }

    fn patrol_pkg(root: &str) -> Dart {
        Dart {
            root: root.into(),
            package: "demo".into(),
            flutter: true,
            local_packages: vec![],
            members: vec![],
            assets: vec![],
            patrol: Some(PatrolCfg { test_dir: "patrol_test".into(), suffix: "_test.dart".into() }),
            full_runs: vec![],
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
        Dart { root: String::new(), package: "p".into(), flutter: true, local_packages: vec![], members: vec![], assets: vec![], patrol: None, full_runs: vec![] }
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
        assert!(ex.reads.contains(&"**/*.json".to_string()), "{:?}", ex.reads);
    }

    #[test]
    fn interpolated_path_without_extension_reads_its_literal_directory() {
        let src = "void main() {\n  final a = File('test/fixtures/$name');\n  final b = File('fixtures/${kind}');\n}\n";
        let ex = plain_dart().extract("test/a_test.dart", src);
        assert!(ex.reads.contains(&"test/fixtures/**".to_string()), "{:?}", ex.reads);
        assert!(ex.reads.iter().any(|g| trimtest_core::glob::matches(g, "test/fixtures/user")), "{:?}", ex.reads);
        assert!(ex.reads.contains(&"fixtures/**".to_string()), "{:?}", ex.reads);
    }

    /// Issue 109: a URL or format string with an interpolation is not a file read, so a hub that builds one must not
    /// "read" every changed file and pull in every test that imports the hub.
    #[test]
    fn interpolated_urls_and_format_strings_are_not_reads() {
        let ex = plain_dart().extract("lib/utils.dart", "String u(String b, int id) => '$b/users/$id';\nString d() => '$a/$b/$c';\n");
        assert!(ex.reads.is_empty(), "{:?}", ex.reads);
    }

    /// An interpolated path with an extension and no literal directory reads only files with that extension.
    #[test]
    fn interpolated_path_with_extension_reads_only_that_extension() {
        let ex = plain_dart().extract("lib/utils.dart", "var f = File('$dir/x.json');\nvar g = '$dir/user.json';\n");
        assert_eq!(ex.reads, vec!["**/*.json".to_string()]);
        assert!(!ex.reads.iter().any(|g| trimtest_core::glob::matches(g, "lib/a.dart")), "{:?}", ex.reads);
    }

    #[test]
    fn web_like_suffixes_are_not_data_extensions() {
        let ex = plain_dart().extract("lib/u.dart", "var a = '$base.example.com';\nvar b = '$host.org/x';\nvar c = '$dir/index.html';\n");
        assert!(ex.reads.is_empty(), "{:?}", ex.reads);
    }

    #[test]
    fn extensionless_path_in_a_file_api_call_widens_to_every_file() {
        for call in [
            "File('$goldenDir/$name')",
            "File(\n  '$dir/Makefile')",
            "Directory('$d/$n')",
            "Link('$a/$b')",
            "rootBundle.loadString('$p/$n')",
            "Image.asset('$p/$n')",
            "AssetImage('$p/$n')",
            "Uri.file('$p/$n')",
            "rootBundle.load( '$p/$n')",
        ] {
            let ex = plain_dart().extract("test/a_test.dart", &format!("void main() {{ var x = {call}; }}\n"));
            assert_eq!(ex.reads, vec!["**".to_string()], "{call}: {:?}", ex.reads);
        }
        // A look-alike name is not a filesystem call.
        let ex = plain_dart().extract("test/a_test.dart", "void main() { var x = MyFile('$a/$b'); }\n");
        assert!(ex.reads.is_empty(), "{:?}", ex.reads);
        // A web-like suffix in a file call still reads everything.
        let ex = plain_dart().extract("test/a_test.dart", "void main() { var x = File('$a/index.html'); }\n");
        assert_eq!(ex.reads, vec!["**".to_string()], "{:?}", ex.reads);
    }

    #[test]
    fn literal_directory_with_no_usable_glob_falls_back_to_everything() {
        // The literal directory normalizes away (`..` above the root), leaving no glob of its own.
        let ex = plain_dart().extract("test/a_test.dart", "void main() { File('../../x/$n'); File('../../y/$n.json'); }\n");
        assert!(ex.reads.contains(&"**".to_string()), "{:?}", ex.reads);
        assert!(!ex.reads.iter().any(|g| g.contains("*.*")), "{:?}", ex.reads);
    }

    /// Select with `changed` against a generated Dart package; returns (selected tests, unobserved files).
    fn dart_select(files: &[(&str, &str)], changed: &str) -> (Vec<String>, Vec<String>) {
        let d = tempfile::tempdir().unwrap();
        for (rel, body) in files {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(plain_dart())];
        let cfg = trimtest_core::config::Config::default();
        let sc = trimtest_core::select::scan(d.path(), &adapters, &cfg, None).unwrap();
        let base = trimtest_core::select::Baseline::Git { changed: vec![changed.into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = trimtest_core::select::select(&sc, &adapters, &cfg, &base, &[], None, trimtest_core::select::Tier::Static).unwrap();
        (sel.adapters[0].selected.iter().map(|t| t.test.clone()).collect(), sel.unobserved)
    }

    /// A path built by interpolation and handed to a helper (not a recognised file call) names no file we can see.
    /// A changed data file only such a test could read is either run or reported unobserved, never silently skipped.
    #[test]
    fn a_dynamic_path_through_a_helper_never_silently_skips_the_data_file() {
        let (picked, unobserved) = dart_select(
            &[
                ("lib/a.dart", "int a() => 1;\n"),
                ("test/helpers.dart", "String loadFixture(String p) => p;\n"),
                ("test/golden_test.dart", "import 'helpers.dart';\nvoid main() { loadFixture('$goldenDir/$name'); }\n"),
                ("test/goldens/foo.png", "x\n"),
            ],
            "test/goldens/foo.png",
        );
        // Either the test is run (it sits in a directory holding the file) or the file is unobserved, so `--strict` and
        // `on_unobserved = "full"` run the suite. Silently skipping both is the unsound outcome.
        assert!(picked == ["test/golden_test.dart"] || unobserved == ["test/goldens/foo.png"], "skipped and traced: {picked:?} {unobserved:?}");
    }

    /// URL and format strings are not paths: a changed image is not tied to them.
    #[test]
    fn url_strings_do_not_make_an_unrelated_data_file_a_dynamic_read() {
        let (picked, _) = dart_select(
            &[("lib/u.dart", "String u(String b, int id) => '$b/users/$id';\n"), ("test/u_test.dart", "import 'package:p/u.dart';\nvoid main() {}\n"), ("assets/logo.png", "x\n")],
            "assets/logo.png",
        );
        assert!(picked.is_empty(), "{picked:?}");
    }

    /// Issue 109 (follow-up): a lib file that builds a path for `File(` / `Directory(` widens its reads to everything,
    /// but Dart source is never data, so it must not "read" a changed test or library and drag in its importers.
    #[test]
    fn a_file_reading_a_computed_path_does_not_read_dart_sources() {
        for body in
            ["import 'dart:io';\nString rec(String dir, String name) => File('$dir/$name').readAsStringSync();\n", "import 'dart:io';\nvar d = (String base, String x) => Directory('$base/$x');\n"]
        {
            let files = [
                ("lib/recorder.dart", body),
                ("lib/utils.dart", "import 'package:p/recorder.dart';\nint u() => 1;\n"),
                ("lib/a.dart", "int a() => 1;\n"),
                ("test/utils_test.dart", "import 'package:p/utils.dart';\nvoid main() {}\n"),
                ("test/a_test.dart", "import 'package:p/a.dart';\nvoid main() {}\n"),
            ];
            for changed in ["test/a_test.dart", "lib/a.dart"] {
                let (picked, _) = dart_select(&files, changed);
                assert_eq!(picked, ["test/a_test.dart"], "changed {changed}, reader {body}: {picked:?}");
            }
        }
    }

    /// Soundness: a reader with a literal directory (`lib/**`) still reads a changed source under it.
    #[test]
    fn a_literal_directory_reader_still_reads_sources_under_it() {
        for body in ["import 'dart:io';\nString rec(String name) => File('lib/$name').readAsStringSync();\n", "import 'dart:io';\nvar d = (String l) => Directory('lib/$l');\n"] {
            let files = [
                ("lib/recorder.dart", body),
                ("lib/a.dart", "int a() => 1;\n"),
                ("test/rec_test.dart", "import 'package:p/recorder.dart';\nvoid main() {}\n"),
                ("test/a_test.dart", "import 'package:p/a.dart';\nvoid main() {}\n"),
            ];
            let (picked, _) = dart_select(&files, "lib/a.dart");
            assert!(picked.contains(&"test/rec_test.dart".to_string()), "{body}: {picked:?}");
        }
    }

    /// Monorepo: package b's catch-all reader must not read a changed `.dart` file in package a.
    #[test]
    fn a_catch_all_reader_in_one_package_does_not_read_another_packages_sources() {
        let d = tempfile::tempdir().unwrap();
        for (rel, body) in [
            ("packages/a/lib/a.dart", "int a() => 1;\n"),
            ("packages/a/test/a_test.dart", "import 'package:a/a.dart';\nvoid main() {}\n"),
            ("packages/b/lib/recorder.dart", "import 'dart:io';\nString rec(String dir, String name) => File('$dir/$name').readAsStringSync();\n"),
            ("packages/b/test/rec_test.dart", "import 'package:b/recorder.dart';\nvoid main() {}\n"),
        ] {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        let mk = |n: &str| Dart { root: format!("packages/{n}"), package: n.into(), flutter: false, local_packages: vec![], members: vec![], assets: vec![], patrol: None, full_runs: vec![] };
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(mk("a")), Box::new(mk("b"))];
        let cfg = trimtest_core::config::Config::default();
        let sc = trimtest_core::select::scan(d.path(), &adapters, &cfg, None).unwrap();
        let base = trimtest_core::select::Baseline::Git { changed: vec!["packages/a/lib/a.dart".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = trimtest_core::select::select(&sc, &adapters, &cfg, &base, &[], None, trimtest_core::select::Tier::Static).unwrap();
        let all: Vec<String> = sel.adapters.iter().flat_map(|a| a.selected.iter().map(|t| t.test.clone())).collect();
        assert!(all.contains(&"packages/a/test/a_test.dart".to_string()), "{all:?}");
        assert!(!all.contains(&"packages/b/test/rec_test.dart".to_string()), "{all:?}");
    }

    /// Soundness: the same reader still ties a changed data file to the tests that import it.
    #[test]
    fn a_file_reading_a_computed_path_still_reads_data_files() {
        let (picked, _) = dart_select(
            &[
                ("lib/recorder.dart", "import 'dart:io';\nString rec(String dir, String name) => File('$dir/$name').readAsStringSync();\n"),
                ("test/rec_test.dart", "import 'package:p/recorder.dart';\nvoid main() {}\n"),
                ("test/other_test.dart", "void main() {}\n"),
                ("fixtures/user.json", "{}\n"),
            ],
            "fixtures/user.json",
        );
        assert!(picked.contains(&"test/rec_test.dart".to_string()), "{picked:?}");
    }

    #[test]
    fn a_hub_with_url_strings_does_not_select_unrelated_tests() {
        let d = tempfile::tempdir().unwrap();
        for (rel, body) in [
            ("lib/utils.dart", "String u(String b, int id) => '$b/users/$id';\n"),
            ("lib/a.dart", "int a() => 1;\n"),
            ("test/utils_test.dart", "import 'package:p/utils.dart';\nvoid main() {}\n"),
            ("test/a_test.dart", "import 'package:p/a.dart';\nvoid main() {}\n"),
        ] {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(plain_dart())];
        let cfg = trimtest_core::config::Config::default();
        let sc = trimtest_core::select::scan(d.path(), &adapters, &cfg, None).unwrap();
        let base = trimtest_core::select::Baseline::Git { changed: vec!["lib/a.dart".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = trimtest_core::select::select(&sc, &adapters, &cfg, &base, &[], None, trimtest_core::select::Tier::Static).unwrap();
        let picked: Vec<&str> = sel.adapters[0].selected.iter().map(|t| t.test.as_str()).collect();
        assert_eq!(picked, vec!["test/a_test.dart"], "{:?}", sel.adapters[0].selected);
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
        let adapters: Vec<Box<dyn Adapter>> =
            vec![Box::new(Dart { root: "app".into(), package: "app".into(), flutter: false, local_packages: vec![], members: vec![], assets: vec![], patrol: None, full_runs: vec![] })];
        let cfg = trimtest_core::config::Config::default();
        let sc = trimtest_core::select::scan(d.path(), &adapters, &cfg, None).unwrap();
        let base = trimtest_core::select::Baseline::Git { changed: vec!["app/fixtures/user.json".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = trimtest_core::select::select(&sc, &adapters, &cfg, &base, &[], None, trimtest_core::select::Tier::Static).unwrap();
        let picked: Vec<&str> = sel.adapters[0].selected.iter().map(|t| t.test.as_str()).collect();
        assert_eq!(picked, vec!["app/test/a_test.dart"], "{:?}", sel.adapters[0].selected);
    }

    #[test]
    fn flutter_test_config_and_override_files_are_full_run_triggers() {
        let t = plain_dart().full_run_triggers();
        for p in ["test/flutter_test_config.dart", "test/sub/flutter_test_config.dart", "pubspec_overrides.yaml", "melos.yaml"] {
            assert!(t.iter().any(|g| trimtest_core::glob::matches(g, p)), "{p} not a trigger: {t:?}");
        }
    }

    #[test]
    fn only_files_under_test_are_tests_and_nested_packages_are_skipped() {
        let d = plain_dart();
        let body = "void main() {}\n";
        assert!(d.extract("test/a_test.dart", body).is_test);
        assert!(d.extract("test/unit/a_test.dart", body).is_test);
        assert!(!d.extract("example/test/a_test.dart", body).is_test, "a nested package's tests are not this package's");
        assert!(!d.extract("lib/a_test.dart", body).is_test, "dart test only looks in test/");
        assert!(!d.extract("tool/x_test.dart", body).is_test);
        let ws = Dart { members: vec!["packages/a".into()], ..plain_dart() };
        assert!(ws.extract("packages/a/test/a_test.dart", body).is_test, "a workspace member's tests belong to the absorbing adapter");
        assert!(!ws.extract("packages/b/test/a_test.dart", body).is_test);
        let sub = Dart { root: "app".into(), ..plain_dart() };
        assert!(sub.extract("app/test/a_test.dart", body).is_test);
        assert!(!sub.extract("app/example/test/a_test.dart", body).is_test);
    }

    /// `dart test` exits 79 ("No tests ran") for a file whose `@TestOn` excludes the VM, which would read as a failure.
    #[test]
    fn a_file_the_vm_can_never_run_is_not_a_test() {
        let d = plain_dart();
        let t = |on: &str| d.extract("test/a_test.dart", &format!("@TestOn('{on}')\nimport 'package:test/test.dart';\nvoid main() {{}}\n")).is_test;
        assert!(!t("browser"));
        assert!(!t("chrome || firefox"));
        assert!(!t("js"));
        assert!(!t("browser && !vm"));
        assert!(t("vm"));
        assert!(t("vm || browser"));
        assert!(t("!browser"));
        assert!(t("windows"), "an operating-system selector may match: keep it");
        assert!(t("mac-os || linux"));
        assert!(t("(browser || vm) && !windows"));
        assert!(d.extract("test/b_test.dart", "import 'package:test/test.dart';\nvoid main() {}\n").is_test);
        // A mention outside the library annotation does not count.
        assert!(d.extract("test/c_test.dart", "void main() { /* @TestOn('browser') */ }\n").is_test);
    }

    #[test]
    fn path_dependencies_outside_the_project_root_are_external_roots() {
        let d = Dart { root: "app".into(), local_packages: vec![("core".into(), "core".into()), ("inner".into(), "app/packages/inner".into()), ("x".into(), "libs/x".into())], ..plain_dart() };
        assert_eq!(d.external_roots(), vec!["../core".to_string(), "../libs/x".to_string()]);
        let deep = Dart { root: "a/b".into(), local_packages: vec![("c".into(), "a/c".into()), ("z".into(), "z".into())], ..plain_dart() };
        assert_eq!(deep.external_roots(), vec!["../../z".to_string(), "../c".to_string()]);
        let top = Dart { local_packages: vec![("c".into(), "packages/c".into())], ..plain_dart() };
        assert!(top.external_roots().is_empty(), "everything lies under a project at the repo root");
    }

    #[test]
    fn a_no_tests_ran_exit_is_not_a_failure() {
        let d = plain_dart();
        let argv: Vec<String> = ["dart", "test", "test/a_test.dart"].iter().map(|s| s.to_string()).collect();
        assert!(d.tolerates_exit(&argv, 79, "No tests ran.\nNo tests were found.\n"));
        assert!(d.tolerates_exit(&argv, 1, "00:00 +0: loading test/a_test.dart\nNo tests ran.\n"), "flutter test exits 1");
        assert!(!d.tolerates_exit(&argv, 1, "00:01 +2 -1: Some tests failed.\n"), "a real failure stays one");
        assert!(!d.tolerates_exit(&argv, 79, "00:01 +2 -1: Some tests failed.\n"));
    }
}
