use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use trimtest_core::adapter::{join, strip_root, under_root};
use trimtest_core::{Adapter, Command, CoverageRun, Covered, Extracted, Index, Unit};
use trimtest_graph::{swift_suites, swift_symbols, swift_units};

pub(crate) const SWIFT_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: true,
    backtick_strings: false,
    triple_quotes: true,
    rust_raw: false,
    zig_multiline: false,
    single_quote: SingleQuote::Char,
    keep_comment: keep_nothing,
};

/// C, Objective-C and C++ sources: comments are `//` and `/* */`, a character literal is `'x'`.
const C_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: false,
    backtick_strings: false,
    triple_quotes: false,
    rust_raw: false,
    zig_multiline: false,
    single_quote: SingleQuote::Char,
    keep_comment: keep_nothing,
};

/// Extensions of the C family a SwiftPM target can hold next to Swift (`.modulemap` is module metadata, not code).
pub(crate) const NATIVE: &[&str] = &["c", "h", "m", "mm", "cpp", "hpp", "cc", "hh", "cxx", "hxx", "modulemap"];
/// C++ family: raw string literals (`R"(..)"`) can hide a `//` or a quote, which the C scanner would misread.
const CXX: &[&str] = &["mm", "cpp", "hpp", "cc", "hh", "cxx", "hxx"];

/// Preprocessor directives end at the newline, so that newline is part of the program: `#define X 1` followed by a
/// line `foo()` is not `#define X 1 foo()`. A sentinel after every directive (continued lines `\` included) keeps
/// the line structure visible to a scanner that otherwise treats newlines as plain whitespace.
fn mark_directives(src: &str) -> String {
    let mut out = String::with_capacity(src.len() + 16);
    let mut continued = false;
    for line in src.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let directive = continued || body.trim_start().starts_with('#');
        out.push_str(line);
        continued = directive && body.ends_with('\\');
        if directive && !continued {
            if !line.ends_with('\n') {
                out.push('\n');
            }
            out.push('\u{1}');
        }
    }
    out
}

/// Fingerprint of a C-family file: comments and formatting do not count; strings, macros and line structure do.
pub(crate) fn fp_native(rel: &str, src: &str) -> String {
    if CXX.contains(&ext(rel)) && src.contains("R\"") {
        return trimtest_core::hash_str(src);
    }
    fp_clike(&mark_directives(src), &C_STYLE)
}

/// A target declared in `Package.swift`.
#[derive(Clone, Debug, Default)]
pub struct SwiftTarget {
    pub name: String,
    /// Directory relative to the package root.
    pub path: String,
    pub test: bool,
    /// A `.macro` target: its uses expand to code that names nothing, so importers depend on all of it.
    pub is_macro: bool,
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
        let t = SwiftTarget { name: name.clone(), path, test: is_test, is_macro: &m[1] == "macro", deps: deps.clone() };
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
    /// The command filters are appended to: `swift test`, or `[runner] swift`.
    pub test_cmd: Vec<String>,
}

/// Objective-C test methods: `- (void)testSomething`, in any spacing.
pub(crate) fn objc_test_method() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?m)^\s*-\s*\(\s*void\s*\)\s*test\w*").unwrap())
}

/// A direct `XCTestCase` subclass whose name says it is a test (a base class is not).
pub(crate) fn objc_named_test_case() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"@interface\s+\w*Tests?\s*:\s*XCTestCase\b").unwrap())
}

/// The classes an Objective-C file implements (categories, `@implementation Foo (Bar)`, are not classes).
pub(crate) fn objc_classes(src: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"(?m)^\s*@implementation\s+(\w+)\s*(?:\{|$|//|/\*)").unwrap());
    r.captures_iter(src).map(|c| c[1].to_string()).collect()
}

/// Import specs of a C-family file: `mod:<Module>` for `@import M;` and `<M/Header.h>`, `hdr:<path>` for a header named
/// by path (resolved against the including file and, by suffix, every header the package owns). The Swift-generated
/// `<M>-Swift.h` is the module `M`.
pub(crate) fn native_imports(src: &str) -> BTreeSet<String> {
    static INC: OnceLock<Regex> = OnceLock::new();
    static AT: OnceLock<Regex> = OnceLock::new();
    let inc = INC.get_or_init(|| Regex::new(r#"(?m)^[ \t]*#[ \t]*(?:import|include|include_next)[ \t]+(?:<([^>\n]+)>|"([^"\n]+)")"#).unwrap());
    let at = AT.get_or_init(|| Regex::new(r"(?m)^[ \t]*@import[ \t]+([A-Za-z_]\w*)").unwrap());
    let mut out = BTreeSet::new();
    for c in inc.captures_iter(src) {
        let angle = c.get(1).is_some();
        let path = c.get(1).or(c.get(2)).map(|m| m.as_str().trim()).unwrap_or("");
        if let Some(stem) = path.rsplit('/').next().and_then(|n| n.strip_suffix("-Swift.h")) {
            out.insert(format!("mod:{stem}"));
        }
        if angle {
            if let Some((module, _)) = path.split_once('/') {
                out.insert(format!("mod:{module}"));
            }
        }
        out.insert(format!("hdr:{path}"));
    }
    out.extend(at.captures_iter(src).map(|c| format!("mod:{}", &c[1])));
    out
}

/// Modules a Swift file imports (`mod:<Module>`), plus the target-wide `self:` visibility inside a SwiftPM target.
/// `@testable`, `@_exported`, `@preconcurrency`, `public`/`package` access modifiers and `import struct Foo.Bar` forms count.
pub(crate) fn swift_imports(src: &str) -> BTreeSet<String> {
    static IMP: OnceLock<Regex> = OnceLock::new();
    static MACRO: OnceLock<Regex> = OnceLock::new();
    let imp = IMP.get_or_init(|| Regex::new(r"(?m)^[ \t]*(?:@\w+(?:\([^)]*\))?[ \t]+)*(?:(?:public|internal|package|private|fileprivate)[ \t]+)?import[ \t]+(?:(?:class|struct|enum|protocol|typealias|func|var|let)[ \t]+)?([A-Za-z_]\w*)").unwrap());
    let mac = MACRO.get_or_init(|| Regex::new(r#"#externalMacro\(\s*module:\s*"([^"]+)""#).unwrap());
    let mut imports: BTreeSet<String> = imp.captures_iter(src).map(|c| format!("mod:{}", &c[1])).collect();
    imports.extend(mac.captures_iter(src).map(|c| format!("mod:{}", &c[1])));
    // Everything inside a SwiftPM target sees the rest of the target without imports.
    imports.insert("self:".into());
    imports
}

/// Does a Swift file declare XCTest or Swift Testing tests?
pub(crate) fn swift_is_test(src: &str) -> bool {
    static TEST: OnceLock<Regex> = OnceLock::new();
    TEST.get_or_init(|| Regex::new(r"XCTestCase|@Test\b|@Suite\b|import\s+Testing").unwrap()).is_match(src)
}

/// What `--filter` / `-only-testing` name the tests of a Swift file by; empty means the whole target.
pub(crate) fn swift_types(src: &str) -> Vec<String> {
    swift_suites(src).unwrap_or_default()
}

/// Files a `#import "path.h"` / `<Module/path.h>` may name: relative to the including file first, then any owned file
/// that ends in the written path (how a dependency's public headers are found).
pub(crate) fn resolve_header(from: &str, path: &str, idx: &Index) -> Vec<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    if let Some(p) = trimtest_core::adapter::normalize(&join(trimtest_core::adapter::parent(from), path)) {
        if idx.has(&p) {
            out.insert(p);
        }
    }
    let tail = format!("/{}", path.trim_start_matches("./"));
    out.extend(idx.files.iter().filter(|f| f.ends_with(&tail) || f.as_str() == path).cloned());
    out.into_iter().collect()
}

impl Swift {
    /// (directory repo-relative, target name, is test target) of the target containing a file. With
    /// no parsable `Package.swift` the default `Sources/<t>` / `Tests/<t>` layout is assumed.
    fn target_info(&self, rel: &str) -> Option<(String, String, bool)> {
        let r = strip_root(&self.root, rel);
        if !self.targets.is_empty() {
            return self.targets.iter().filter(|t| r.starts_with(&format!("{}/", t.path))).max_by_key(|t| t.path.len()).map(|t| (join(&self.root, &t.path), t.name.clone(), t.test));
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
        let mut filters: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for t in tests {
            let Some((_, target, _)) = self.target_info(t) else { continue };
            let src = std::fs::read_to_string(self.abs.join(strip_root(&self.root, t))).unwrap_or_default();
            let names: Vec<String> = if matches!(ext(t), "m" | "mm") { objc_classes(&src) } else { swift_types(&src) };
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

    /// Can code in `from` use a declaration of `to`? Only a test target's own files see what it declares.
    fn visible(&self, from: &str, to: &str) -> bool {
        match self.target_info(to) {
            Some((_, name, true)) => matches!(self.target_info(from), Some((_, f, _)) if f == name || self.targets.iter().any(|t| t.name == f && t.deps.contains(&name))),
            _ => true,
        }
    }

    /// Files a name used in `from` may refer to (see `SwiftSymbols::declares`).
    fn named(&self, from: &str, name: &str, idx: &Index) -> Vec<String> {
        let ours = |t: &str| idx.provides.contains_key(&format!("type:{t}"));
        let mut out = idx.provided(&format!("n:{name}"));
        if ours(name) {
            out.extend(idx.provided(&format!("ext:{name}")));
        } else {
            out.extend(idx.provided(&format!("xref:{name}")));
        }
        let prefix = format!("conf:{name}:");
        for (key, files) in idx.provides.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)) {
            if !ours(&key[prefix.len()..]) {
                out.extend(files.iter().cloned());
            }
        }
        // Neither side of the conformance is ours: only the extended type's name can lead to it.
        if !ours(name) {
            let prefix = format!("xconf:{name}:");
            for (key, files) in idx.provides.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)) {
                if !ours(&key[prefix.len()..]) {
                    out.extend(files.iter().cloned());
                }
            }
        }
        out.retain(|f| self.visible(from, f));
        out
    }

    /// Extensions of types we do not own whose members run without being named (subscripts, operators).
    fn unnameable(&self, from: &str, idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
        for (key, files) in idx.provides.range("implicit:".to_string()..).take_while(|(k, _)| k.starts_with("implicit:")) {
            if !idx.provides.contains_key(&format!("type:{}", &key["implicit:".len()..])) {
                out.extend(files.iter().filter(|f| self.visible(from, f)).cloned());
            }
        }
        out
    }

    /// Everything a module import or target membership could mean: the whole directory.
    fn module_level(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if spec == "self:" {
            let Some((dir, _, _)) = self.target_info(from) else { return vec![] };
            return idx.under(&dir);
        }
        if let Some(path) = spec.strip_prefix("hdr:") {
            return resolve_header(from, path, idx);
        }
        let Some(m) = spec.strip_prefix("mod:") else { return vec![] };
        idx.under(&self.dir_of_target(m))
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
        if self.root.is_empty() {
            "swiftpm".into()
        } else {
            format!("swiftpm@{}", self.root)
        }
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
        match ext(rel) {
            "swift" => fp_clike(src, &SWIFT_STYLE),
            "modulemap" => trimtest_core::hash_str(src),
            _ => fp_native(rel, src),
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        if ext(rel) != "swift" {
            // Every file of a target shares its module (`self:`); beyond that, what it imports from other targets.
            let mut imports = native_imports(src);
            imports.insert("self:".into());
            // An Objective-C XCTest class: `- (void)testX` methods, in a test target.
            let in_tests = matches!(self.target_info(rel), Some((_, _, true)));
            let is_test = in_tests && matches!(ext(rel), "m" | "mm") && (objc_test_method().is_match(src) || objc_named_test_case().is_match(src));
            return Extracted { imports: imports.into_iter().collect(), provides: vec![], is_test, reads: vec![] };
        }
        let mut imports = swift_imports(src);
        let symbols = swift_symbols(src);
        imports.extend(symbols.references.iter().map(|n| format!("sym:{n}")));
        if symbols.dynamic {
            imports.insert(trimtest_core::adapter::ANY_SPEC.into());
        }
        let is_test = matches!(self.target_info(rel), Some((_, _, true))) && swift_is_test(src);
        Extracted { imports: imports.into_iter().collect(), provides: symbols.declares.into_iter().collect(), is_test, reads: vec![] }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if let Some(name) = spec.strip_prefix("sym:") {
            return self.named(from, name, idx);
        }
        // C-family code is not read for names: it depends, and is depended on, by module.
        if ext(from) != "swift" || spec.starts_with("hdr:") {
            return self.module_level(from, spec, idx);
        }
        let whole = spec.strip_prefix("mod:").is_some_and(|m| self.targets.iter().any(|t| t.name == m && t.is_macro));
        let mut out = self.module_level(from, spec, idx);
        if !whole {
            out.retain(|f| ext(f) != "swift");
        }
        if spec == "self:" {
            out.extend(self.unnameable(from, idx));
        }
        out
    }
    fn coarse_resolve(&self, from: &str, spec: &str, idx: &Index) -> Option<Vec<String>> {
        Some(self.module_level(from, spec, idx))
    }
    fn discovery_key(&self) -> String {
        "swift-symbols-1".into()
    }
    fn full_selection_is_unfiltered(&self) -> bool {
        true
    }
    fn batch_size(&self) -> Option<usize> {
        Some(usize::MAX)
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["Package.swift", "Package.resolved", "*.xcconfig", ".swift-version"].iter().map(|s| s.to_string()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv = self.test_cmd.clone();
        if !all {
            argv.extend(self.filter_args(tests));
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        if ext(rel) != "swift" {
            return None;
        }
        Some(swift_units(src)?.into_iter().map(crate::util::raw_unit).collect())
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        crate::util::re(&RE, r"\bProcess\(\)|\bNSTask\b|posix_spawn|\bPipe\(\)|\bNSPipe\b|\bpopen\(|\bsystem\(|\bfork\(|\bexecv[pe]?\(").is_match(src)
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        tool_output(&["swift", "--version"], &abs_root.join(&self.root))
    }
    fn coverage(&self, test: &str, abs_root: &Path, _scratch: &Path) -> Option<CoverageRun> {
        let (_, _, is_test) = self.target_info(test)?;
        if !is_test || !matches!(ext(test), "swift" | "m" | "mm") {
            return None;
        }
        let mut argv = self.test_cmd.clone();
        argv.push("--enable-code-coverage".into());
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

    fn swift(targets: &str) -> Swift {
        Swift { root: String::new(), abs: PathBuf::new(), targets: parse_package(targets), test_cmd: vec!["swift".into(), "test".into()] }
    }

    const PKG: &str = r#".target(name: "Core"), .target(name: "Feature", dependencies: ["Core"]), .testTarget(name: "FeatureTests", dependencies: ["Feature"])"#;

    #[test]
    fn objc_imports_cover_every_way_to_name_another_target() {
        let src = "#import <Foundation/Foundation.h>\n#import <Core/Core.h>\n#include \"util/helpers.h\"\n  #  import \"Feature.h\"\n@import Core;\n@import Core.Sub;\n#import \"Core-Swift.h\"\n#import <Mixed/Mixed-Swift.h>\n// #import \"commented.h\"\n";
        let got = native_imports(src);
        for want in ["mod:Foundation", "mod:Core", "hdr:Core/Core.h", "hdr:util/helpers.h", "hdr:Feature.h", "mod:Mixed", "hdr:Core-Swift.h"] {
            assert!(got.contains(want), "{want} in {got:?}");
        }
        assert!(!got.contains("mod:util"), "a quoted path is not a module");
    }

    #[test]
    fn objc_test_files_are_found_by_their_methods() {
        let a = swift(PKG);
        let t = |rel: &str, src: &str| a.extract(rel, src).is_test;
        let case = "@interface FeatureTests : XCTestCase\n@end\n@implementation FeatureTests\n- (void)testIt { }\n@end\n";
        assert!(t("Tests/FeatureTests/A.m", case));
        assert!(t("Tests/FeatureTests/A.mm", "@implementation X\n-(void)test_snake_case{}\n@end"));
        assert!(t("Tests/FeatureTests/A.m", "@interface PayTests : BaseCase\n@end\n@implementation PayTests\n- ( void ) testPay\n{ }\n@end"));
        // A named XCTestCase subclass counts even when the methods come from elsewhere; a base class does not.
        assert!(t("Tests/FeatureTests/A.m", "@interface FooTests : XCTestCase\n@end\n@implementation FooTests\n@end"));
        assert!(!t("Tests/FeatureTests/Base.m", "@interface BaseCase : XCTestCase\n@end\n@implementation BaseCase\n- (void)setUp {}\n@end"));
        // Only inside a test target, and only a method that returns void and starts with `test`.
        assert!(!t("Sources/Feature/A.m", case), "a source target holds no tests");
        assert!(!t("Tests/FeatureTests/A.m", "@implementation X\n- (int)testValue { return 1; }\n- (void)contest {}\n@end"));
    }

    #[test]
    fn objc_filters_name_the_implemented_classes_but_not_categories() {
        let src = "@implementation A\n@end\n@implementation B {\n int x;\n}\n@end\n@implementation A (Extra)\n@end\n";
        assert_eq!(objc_classes(src), vec!["A", "B"]);
    }

    #[test]
    fn native_fingerprint_ignores_comments_but_not_strings_or_line_structure() {
        let fp = |s: &str| fp_native("a.m", s);
        assert_eq!(fp("// c\nint f(void) { return 1; } /* x */\n"), fp("int f(void)\n{\n    return 1;\n}\n"));
        assert_ne!(fp("NSString *a = @\"x // y\";"), fp("NSString *a = @\"x\";"));
        assert_ne!(fp("char c = '\"';"), fp("char c = 'x';"));
        // A directive ends at its newline: joining the next line onto it changes the program, though the tokens match.
        let two = "#define LIMIT 5\nint f(void) { return LIMIT; }\n";
        let one = "#define LIMIT 5 int f(void) { return LIMIT; }\n";
        assert_eq!(fp_clike(two, &C_STYLE), fp_clike(one, &C_STYLE), "a plain scanner cannot tell these apart");
        assert_ne!(fp(two), fp(one));
        // A continued directive is one line; a trailing comment does not hide the line end.
        assert_eq!(fp("#define M(x) \\\n  ((x) + 1)\nint a;"), fp("#define M(x) \\\n  ((x) + 1) // note\nint a;"));
        assert_ne!(fp("#define M 1 // note\nint a;"), fp("#define M 1 int a;"));
        // Raw string literals in C++ confuse a C scanner, so those files hash their bytes.
        assert_ne!(fp_native("a.mm", "auto s = R\"(say \"hi\" // x)\";"), fp_native("a.mm", "auto s = R\"(say \"hi\" // y)\";"));
        let _ = fp("int x = '"); // an unterminated literal must not panic
    }

    #[test]
    fn objc_headers_resolve_relative_and_by_suffix() {
        let a = swift(PKG);
        let mut idx = Index::default();
        for f in ["Sources/Core/include/Core.h", "Sources/Core/Core.m", "Sources/Feature/Feature.m", "Sources/Feature/util/h.h", "Sources/Core/include/Core/Umbrella.h"] {
            idx.files.insert(f.to_string());
        }
        assert_eq!(a.resolve("Sources/Feature/Feature.m", "hdr:Core.h", &idx), vec!["Sources/Core/include/Core.h"]);
        assert_eq!(a.resolve("Sources/Feature/Feature.m", "hdr:util/h.h", &idx), vec!["Sources/Feature/util/h.h"]);
        assert_eq!(a.resolve("Sources/Feature/Feature.m", "hdr:Core/Umbrella.h", &idx), vec!["Sources/Core/include/Core/Umbrella.h"]);
        assert!(a.resolve("Sources/Feature/Feature.m", "hdr:Foundation/Foundation.h", &idx).is_empty(), "system headers are not files here");
        assert_eq!(a.resolve("Sources/Feature/Feature.m", "mod:Core", &idx).len(), 3, "a module is every file of its target");
    }

    #[test]
    fn modulemaps_and_cxx_sources_are_owned_inside_targets_only() {
        let a = swift(PKG);
        for f in ["Sources/Core/include/module.modulemap", "Sources/Core/x.hh", "Sources/Core/x.cxx"] {
            assert!(a.owns(f), "{f}");
        }
        assert!(!a.owns("Other/x.m"), "outside any target");
    }

    #[test]
    fn processes_started_from_objective_c_are_seen() {
        let a = swift(PKG);
        for src in ["NSTask *t = [NSTask new];", "FILE *f = popen(\"ls\", \"r\");", "system(\"ls\");", "NSPipe *p = [NSPipe pipe];"] {
            assert!(a.spawns_processes(src), "{src}");
        }
        assert!(!a.spawns_processes("[self.system update]; int filesystem = 1;"));
    }
}
