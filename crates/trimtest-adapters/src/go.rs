use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;
use trimtest_core::adapter::strip_root;
use trimtest_core::adapter::{join, parent, under_root};
use trimtest_core::Unit;
use trimtest_core::{Adapter, Command, CoverageRun, Covered, Extracted, Index};
use trimtest_graph::go_units;

const GO_STYLE: Style = Style {
    line_comment: "//",
    block_comments: true,
    nested_blocks: false,
    backtick_strings: true,
    triple_quotes: false,
    rust_raw: false,
    zig_multiline: false,
    single_quote: SingleQuote::Char,
    // Build constraints, cgo preambles and exports change what is compiled.
    keep_comment: |c| c.starts_with("//go:") || c.starts_with("//export") || c.starts_with("// +build") || c.starts_with("//+build") || c.starts_with("// #cgo") || c.starts_with("//line "),
};

/// Every extension the go tool compiles into a package besides `.go`: C, C++, Objective-C, assembly, Fortran,
/// SWIG and prebuilt objects. Matched case-insensitively (`.S` is assembly with the C preprocessor).
const NATIVE: &[&str] = &["c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx", "s", "sx", "syso", "m", "mm", "f", "for", "f90", "swig", "swigcxx"];

fn is_native(e: &str) -> bool {
    NATIVE.contains(&e.to_ascii_lowercase().as_str())
}

/// Does this Go file run code when its package loads, outside any instrumented statement? Package-level `var`
/// initializers, `init` functions and blank imports run for every test of an importing package, yet a coverage
/// profile shows them as zero executed blocks. A file the profile saw but never executed is opaque only when it does.
fn runs_at_load(path: &std::path::Path) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"(?m)^(?:var\b|func\s+init\s*\(|import\s+_\s|\s+_\s+")"#).unwrap());
    std::fs::read_to_string(path).map(|t| re.is_match(&t)).unwrap_or(true)
}

/// Does the file `import "C"` (alone or inside an import block)?
fn has_cgo_import(src: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?m)^\s*(?:import\s+)?(?:\w+\s+)?"C"\s*(?://.*)?$"#).unwrap()).is_match(src)
}

/// The patterns of a `//go:embed` line: space-separated, each optionally in `"..."` or backquotes
/// (which may contain spaces).
fn embed_patterns(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = args.trim().chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' || c == '`' {
            chars.next();
            let mut cur = String::new();
            for ch in chars.by_ref() {
                if ch == c {
                    break;
                }
                cur.push(ch);
            }
            out.push(cur);
        } else {
            let mut cur = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                cur.push(ch);
                chars.next();
            }
            out.push(cur);
        }
    }
    out
}

pub struct Go {
    pub root: String,
    pub module: String,
    /// Other local modules this one imports: `replace x => ../x` and `go.work` members
    /// (module path, repo-relative dir). Their sources are part of the graph, their tests are not.
    pub local_modules: Vec<(String, String)>,
    /// Repo-relative dirs of the go.work members inside the repo. Each is a nested module that `./...` skips.
    pub work_dirs: Vec<String>,
}

impl Go {
    fn in_vendor_or_testdata(rel: &str) -> bool {
        rel.split('/').any(|c| c == "vendor" || c == "testdata")
    }
}

impl Adapter for Go {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "go".into()
        } else {
            format!("go@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        // cgo and assembly files are part of their package: editing one changes what is compiled.
        let e = ext(rel);
        (e == "go" || is_native(e)) && !Self::in_vendor_or_testdata(rel) && (under_root(&self.root, rel) || self.local_modules.iter().any(|(_, d)| under_root(d, rel)))
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        // The cgo preamble is a comment, yet it is C source the go tool compiles: hash the raw file.
        if ext(rel) == "go" && has_cgo_import(src) {
            trimtest_core::hash_str(src)
        } else if ext(rel) == "go" {
            fp_clike(src, &GO_STYLE)
        } else {
            trimtest_core::hash_str(src)
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        if ext(rel) != "go" {
            return Extracted::default();
        }
        static QUOTED: OnceLock<Regex> = OnceLock::new();
        static EMBED: OnceLock<Regex> = OnceLock::new();
        let quoted = QUOTED.get_or_init(|| Regex::new(r#""([^"]+)""#).unwrap());
        let embed = EMBED.get_or_init(|| Regex::new(r"(?m)^\s*//go:embed\s+(.+)$").unwrap());
        let mut imports: BTreeSet<String> = BTreeSet::new();
        // Line scanner: an import block ends at the first line that is exactly `)`, and a trailing
        // comment containing `)` must not end it early.
        let mut in_block = false;
        for line in src.lines() {
            let t = line.trim();
            if in_block {
                if t.starts_with(')') {
                    in_block = false;
                } else if !t.starts_with("//") {
                    if let Some(q) = quoted.captures(t) {
                        imports.insert(format!("imp:{}", &q[1]));
                    }
                }
            } else if let Some(rest) = t.strip_prefix("import") {
                let rest = rest.trim_start();
                if rest.starts_with('(') {
                    in_block = !rest.contains(')');
                    for q in quoted.captures_iter(rest) {
                        imports.insert(format!("imp:{}", &q[1]));
                    }
                } else if let Some(q) = quoted.captures(rest) {
                    imports.insert(format!("imp:{}", &q[1]));
                }
            }
        }
        // A package is one unit: files in the same directory see each other.
        imports.insert("pkg:".to_string());
        // `//go:embed dir/*.html all:static` pulls those files into the binary.
        let mut reads = Vec::new();
        for c in embed.captures_iter(src) {
            for tok in embed_patterns(&c[1]) {
                let tok = tok.trim_start_matches("all:");
                if let Some(p) = trimtest_core::adapter::normalize(&join(parent(rel), tok)) {
                    reads.push(format!("{p}/**"));
                    reads.push(p);
                }
            }
        }
        let is_test = rel.ends_with("_test.go") && under_root(&self.root, rel);
        // `plugin.Open` loads a compiled plugin: whatever source built it cannot be traced from here.
        static PLUGIN: OnceLock<Regex> = OnceLock::new();
        if is_test && PLUGIN.get_or_init(|| Regex::new(r"\bplugin\.Open\s*\(").unwrap()).is_match(src) {
            imports.insert(trimtest_core::adapter::ANY_SPEC.to_string());
        }
        Extracted { imports: imports.into_iter().collect(), provides: vec![], is_test, reads }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let non_test = |v: Vec<String>| v.into_iter().filter(|f| !f.ends_with("_test.go")).collect::<Vec<_>>();
        if spec == "pkg:" {
            return non_test(idx.in_dir(parent(from)));
        }
        let Some(path) = spec.strip_prefix("imp:") else { return vec![] };
        let mut modules: Vec<(&str, &str)> = vec![(self.module.as_str(), self.root.as_str())];
        modules.extend(self.local_modules.iter().map(|(m, d)| (m.as_str(), d.as_str())));
        // Longest module path first: `example.com/app/svc` must claim its own imports before `example.com/app` does.
        modules.sort_by_key(|(m, _)| std::cmp::Reverse(m.len()));
        for (module, dir) in modules {
            if module.is_empty() {
                continue;
            }
            let Some(rest) = in_module(path, module) else { continue };
            // The go tool accepts a module candidate only where the package exists: when the longest
            // matching module has no such package, a shorter module may still provide it. A directory
            // with no Go source is no package at all, however many native files it holds; when it does
            // hold Go source, its native files stay among the dependencies (cgo and assembly).
            let hit = non_test(idx.in_dir(&join(dir, rest)));
            if hit.iter().any(|f| ext(f) == "go") {
                return hit;
            }
        }
        // A go.work member outside the repo (recorded as ANY_SPEC) may provide this import: widen to every file.
        if self.local_modules.iter().any(|(m, _)| m == trimtest_core::adapter::ANY_SPEC) {
            return non_test(idx.files.iter().cloned().collect());
        }
        vec![]
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["go.mod", "go.sum", "go.work", "go.work.sum", "vendor/modules.txt"].iter().map(|s| s.to_string()).collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = vec!["go".into(), "test".into()];
        if all {
            argv.push("./...".into());
            // A go.work member is a nested module, which `./...` skips: name its packages as well.
            argv.extend(member_patterns(&self.root, &self.work_dirs, go_work_active()));
        } else {
            let dirs: BTreeSet<String> = rel_args(&self.root, tests)
                .iter()
                .map(|t| {
                    let d = parent(t);
                    if d.is_empty() {
                        ".".to_string()
                    } else {
                        format!("./{d}")
                    }
                })
                .collect();
            argv.extend(dirs);
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        if ext(rel) != "go" {
            return None;
        }
        Some(go_units(src)?.into_iter().map(crate::util::raw_unit).collect())
    }
    fn spawns_processes(&self, src: &str) -> bool {
        starts_a_process(src)
    }
    fn tool_version(&self, abs_root: &std::path::Path) -> String {
        tool_output(&["go", "version"], &abs_root.join(&self.root))
    }
    fn measures_side_by_side(&self) -> bool {
        true
    }
    fn coverage(&self, test: &str, abs_root: &std::path::Path, scratch: &std::path::Path) -> Option<CoverageRun> {
        // Sources of other local modules are outside `./...`: stay on the static graph.
        if !self.local_modules.is_empty() || !test.ends_with("_test.go") || self.module.is_empty() {
            return None;
        }
        static FUNC: OnceLock<Regex> = OnceLock::new();
        let func = FUNC.get_or_init(|| Regex::new(r"(?m)^func\s+((?:Test|Fuzz|Example)[^\s(\[]*)\s*\(").unwrap());
        let src = std::fs::read_to_string(abs_root.join(test)).ok()?;
        let names: Vec<String> = func.captures_iter(&src).map(|c| c[1].to_string()).collect();
        if names.is_empty() {
            return None;
        }
        let out = scratch.join("cover.out");
        let dir = parent(strip_root(&self.root, test));
        let pkg = if dir.is_empty() { ".".to_string() } else { format!("./{dir}") };
        let argv: Vec<String> =
            ["go", "test", "-count=1", "-coverpkg=./...", "-run"].iter().map(|s| s.to_string()).chain([format!("^({})$", names.join("|")), format!("-coverprofile={}", out.display()), pkg]).collect();
        let (root, module, proj) = (abs_root.to_path_buf(), self.module.clone(), self.root.clone());
        let test_dir = parent(test).to_string();
        Some(CoverageRun {
            before: Box::new(|| {}),
            steps: vec![(Command { cwd: self.root.clone(), argv }, vec![])],
            parse: Box::new(move || {
                let text = std::fs::read_to_string(&out)?;
                let mut cov = Covered::default();
                let mut dirs: BTreeSet<String> = BTreeSet::new();
                let mut seen: BTreeSet<String> = BTreeSet::new();
                // A block that ran marks every line it spans as executed: over-approximating is the safe side.
                for (name, blocks) in crate::cov::go_cover_blocks(&text) {
                    let Some(in_mod) = in_module(&name, &module) else { continue };
                    let rel = join(&proj, in_mod);
                    dirs.insert(parent(&rel).to_string());
                    let lines: BTreeSet<u32> = blocks.iter().filter(|b| b.2 > 0).flat_map(|b| b.0..=b.1).collect();
                    if !lines.is_empty() {
                        cov.files.insert(rel.clone());
                        cov.lines.insert(rel.clone(), lines);
                    }
                    seen.insert(rel);
                }
                // Statement-less files (types, constants), test helpers (`_test.go` is never instrumented) and
                // cgo/assembly sources never show in a profile: treat them as executed for any test whose package they belong to.
                for d in &dirs {
                    let Ok(rd) = std::fs::read_dir(root.join(d)) else { continue };
                    for e in rd.flatten() {
                        let n = e.file_name().to_string_lossy().to_string();
                        let rel = join(d, &n);
                        let x = ext(&n);
                        // Go never compiles the test files of another package into this test.
                        if n.ends_with("_test.go") && *d != test_dir {
                            continue;
                        }
                        if (x == "go" && (n.ends_with("_test.go") || !seen.contains(&rel) || (!cov.files.contains(&rel) && runs_at_load(&e.path())))) || is_native(x) {
                            cov.opaque.insert(rel);
                        }
                    }
                }
                // Loaded without running any of its functions, which the profile would show.
                for f in cov.opaque.iter().filter(|f| seen.contains(*f) && !cov.files.contains(*f)) {
                    let Some(units) = std::fs::read_to_string(root.join(f)).ok().and_then(|src| go_units(&src)) else { continue };
                    cov.idle.insert(f.clone(), units.into_iter().map(|u| u.key).collect());
                }
                // The other tests of the package were left out by `-run`.
                cov.idle.extend(tests_left_out(&root.join(&test_dir), &names).into_iter().map(|(file, keys)| (join(&test_dir, &file), keys)));
                Ok(cov)
            }),
        })
    }
}

/// Drop a `//` comment and any `/* ... */` comment from a go.mod or go.work line.
/// `dir` written relative to `base`, as a go command pattern: `./sub` below it, `../sibling` beside it.
/// Which go.work `go` reads for this run, from `GOWORK`: `off` disables workspace mode, a path names
/// the workspace file to use, and unset means search the module's ancestors for one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GoWorkspace {
    Off,
    Auto,
    File(std::path::PathBuf),
}

impl GoWorkspace {
    /// Is a workspace file in effect at all (any value but `off`)?
    pub(crate) fn active(&self) -> bool {
        !matches!(self, GoWorkspace::Off)
    }
}

pub(crate) fn go_workspace() -> GoWorkspace {
    match std::env::var("GOWORK") {
        Ok(v) if v == "off" => GoWorkspace::Off,
        Ok(v) if !v.trim().is_empty() => GoWorkspace::File(std::path::PathBuf::from(v)),
        _ => GoWorkspace::Auto,
    }
}

/// Whether `go` reads go.work: `GOWORK=off` disables it, and then a nested member is outside the main module.
pub(crate) fn go_work_active() -> bool {
    go_workspace().active()
}

/// `<member>/...` patterns for a full run, none when the workspace is not in effect.
fn member_patterns(root: &str, dirs: &[String], workspace_active: bool) -> Vec<String> {
    if !workspace_active {
        return Vec::new();
    }
    dirs.iter().map(|d| format!("{}/...", pattern_from(root, d))).collect()
}

fn pattern_from(base: &str, dir: &str) -> String {
    let b: Vec<&str> = base.split('/').filter(|c| !c.is_empty()).collect();
    let t: Vec<&str> = dir.split('/').filter(|c| !c.is_empty()).collect();
    let common = b.iter().zip(&t).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<&str> = vec![".."; b.len() - common];
    parts.extend(&t[common..]);
    if parts.first() == Some(&"..") {
        parts.join("/")
    } else {
        format!("./{}", parts.join("/"))
    }
}

fn strip_go_comments(line: &str) -> String {
    static BLOCK: OnceLock<Regex> = OnceLock::new();
    let line = line.split("//").next().unwrap_or("");
    BLOCK.get_or_init(|| Regex::new(r"/\*.*?\*/").unwrap()).replace_all(line, " ").trim().to_string()
}

/// A go.mod or go.work path token, with optional quotes removed.
fn go_token(t: &str) -> String {
    t.trim().trim_matches('"').trim_matches('`').to_string()
}

/// The module path on the `module` line of a go.mod. A trailing comment is not part of it.
pub fn go_mod_module(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let l = strip_go_comments(l);
        let rest = l.strip_prefix("module")?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let m = go_token(rest);
        (!m.is_empty()).then_some(m)
    })
}

/// The directories named by the `use` directives of a go.work file: `use ./svc`, `use svc`, and `use ( ... )` blocks.
/// Comments are dropped; a line that is not a `use` directive is ignored.
pub fn go_work_uses(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_block = false;
    for raw in text.lines() {
        let t = strip_go_comments(raw);
        if t.is_empty() {
            continue;
        }
        if in_block {
            if t == ")" {
                in_block = false;
            } else {
                out.push(go_token(&t));
            }
        } else if let Some(rest) = t.strip_prefix("use").filter(|r| r.starts_with(char::is_whitespace)) {
            let rest = rest.trim();
            if rest == "(" {
                in_block = true;
            } else if !rest.is_empty() {
                out.push(go_token(rest));
            }
        }
    }
    out.retain(|d| !d.is_empty());
    out
}

/// The test functions in the `_test.go` files of `dir` that a run limited to `names` does not start, by file name. Only the
/// ones no other test code names, which could call them.
fn tests_left_out(dir: &std::path::Path, names: &[String]) -> Vec<(String, BTreeSet<String>)> {
    static WORD: OnceLock<Regex> = OnceLock::new();
    let word = crate::util::re(&WORD, r"\b(?:Test|Benchmark|Fuzz|Example)\w*");
    let sources: Vec<(String, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with("_test.go"))
        .filter_map(|n| std::fs::read_to_string(dir.join(&n)).ok().map(|src| (n, src)))
        .collect();
    let mut mentions: std::collections::HashMap<&str, usize> = Default::default();
    for (_, src) in &sources {
        for line in src.lines().filter(|l| !l.trim_start().starts_with("//")) {
            word.find_iter(line).for_each(|m| *mentions.entry(m.as_str()).or_default() += 1);
        }
    }
    let left_out = |name: &str| name != "TestMain" && mentions.get(name) == Some(&1) && !names.iter().any(|n| n == name);
    sources
        .iter()
        .filter_map(|(file, src)| {
            let keys: BTreeSet<String> = go_units(src)?.into_iter().map(|u| u.key).filter(|k| left_out(k)).collect();
            (!keys.is_empty()).then(|| (file.clone(), keys))
        })
        .collect()
}

/// The place of an import path inside a module. The packages of Go's own `std` module are imported without its name: `strings`,
/// not `std/strings`.
fn in_module<'a>(path: &'a str, module: &str) -> Option<&'a str> {
    if module == "std" {
        return Some(path);
    }
    let rest = path.strip_prefix(module)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix('/')
    }
}

/// Does this source start a process, rather than only import `os/exec` or name it in a comment (to look a program up, or
/// to tell its errors apart)?
fn starts_a_process(src: &str) -> bool {
    static STARTS: OnceLock<Regex> = OnceLock::new();
    static ALIAS: OnceLock<Regex> = OnceLock::new();
    static CMD: OnceLock<Regex> = OnceLock::new();
    static RUNS: OnceLock<Regex> = OnceLock::new();
    if crate::util::re(&STARTS, r"exec(?:abs)?\.Command|os\.StartProcess|syscall\.(?:Exec|ForkExec|StartProcess)").is_match(src) {
        return true;
    }
    // Under another name its uses are not recognizable.
    if crate::util::re(&ALIAS, r#"([\w.]+)\s*["`]os/exec["`]"#).captures_iter(src).any(|c| !matches!(&c[1], "import" | "exec")) {
        return true;
    }
    // A command can also be filled in by hand, or come from elsewhere and be started here. A pointer to one, or its type
    // for reflection, starts nothing.
    let mut commands = crate::util::re(&CMD, r"\bexec\.Cmd\b").find_iter(src).map(|m| src[..m.start()].trim_end()).peekable();
    commands.peek().is_some() && (crate::util::re(&RUNS, r"\.\s*(?:Run|Start|Output|CombinedOutput)\b").is_match(src) || commands.any(|before| !before.ends_with('*') && !before.ends_with("TypeFor[")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &std::path::Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// Resolve the imports of `test` against the Go adapter `detect` builds for `root`, indexing `files`.
    fn resolved_from(root: &std::path::Path, test: &str, files: &[&str]) -> Vec<String> {
        resolved_in("go", root, test, files)
    }

    fn resolved_in(project: &str, root: &std::path::Path, test: &str, files: &[&str]) -> Vec<String> {
        let adapters = crate::detect(root, &trimtest_core::config::Config::default());
        let go = adapters.iter().find(|a| a.name() == project).expect("the go adapter");
        let idx = Index { files: files.iter().map(|f| f.to_string()).collect(), ..Default::default() };
        let src = std::fs::read_to_string(root.join(test)).unwrap();
        let mut out = Vec::new();
        for imp in go.extract(test, &src).imports {
            out.extend(go.resolve(test, &imp, &idx));
        }
        out
    }

    #[test]
    fn tests_left_out_by_run_are_those_nothing_else_calls() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "p/a_test.go", "package p\n\nfunc TestA(t *testing.T) {\n\tTestShared(t)\n}\n");
        write(d.path(), "p/b_test.go", "package p\n\n// TestB is alone.\nfunc TestB(t *testing.T) {\n\thelp()\n}\n\nfunc TestShared(t *testing.T) {\n\thelp()\n}\n\nfunc TestMain(m *testing.M) {\n\thelp()\n}\n\nfunc help() {\n\tprintln()\n}\n");
        write(d.path(), "p/p.go", "package p\n\nfunc TestNot() {\n\tprintln()\n}\n");
        let left = tests_left_out(&d.path().join("p"), &["TestA".to_string()]);
        assert_eq!(left, vec![("b_test.go".to_string(), BTreeSet::from(["TestB".to_string()]))]);
    }

    #[test]
    fn importing_or_naming_os_exec_does_not_start_a_process() {
        for src in [
            "package a\n\n// Env is the os/exec environment.\nfunc Env() {}\n",
            "package a\n\nimport \"os/exec\"\n\nfunc Has() bool { _, err := exec.LookPath(\"node\"); return err == nil }\n",
            "package a\n\nimport (\n\t\"os\"\n\t\"os/exec\"\n)\n\nvar t = reflect.TypeFor[exec.Cmd]()\n\ntype W struct{ c *exec.Cmd }\n",
        ] {
            assert!(!starts_a_process(src), "{src}");
        }
        for src in [
            "exec.Command(\"ls\")",
            "f := exec.CommandContext",
            "import e \"os/exec\"\nfunc a() { e.Command(\"ls\") }",
            "import . \"os/exec\"\nfunc a() { Command(\"ls\") }",
            "import (\n\t\"os\"\n\trun \"os/exec\"\n)",
            "c := &exec.Cmd{Path: p}",
            "var c exec.Cmd",
            "c := new(exec.Cmd)",
            "func start(c *exec.Cmd) error { return c.Start() }",
            "os.StartProcess(p, a, nil)",
            "syscall.ForkExec(p, a, nil)",
        ] {
            assert!(starts_a_process(src), "{src}");
        }
    }

    #[test]
    fn go_mod_module_line_with_trailing_comment_keeps_import_edges() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app // main\n\ngo 1.22\n");
        write(d.path(), "util/util.go", "package util\n");
        write(d.path(), "app/app_test.go", "package app\n\nimport \"example.com/app/util\"\n");
        let got = resolved_from(d.path(), "app/app_test.go", &["util/util.go", "app/app_test.go"]);
        assert!(got.contains(&"util/util.go".to_string()), "importing test lost its edge: {got:?}");
    }

    /// Go's own repository: `import "strings"` is `src/strings` there.
    #[test]
    fn packages_of_the_standard_library_import_each_other() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module std\n\ngo 1.22\n");
        write(d.path(), "strings/builder.go", "package strings\n");
        write(d.path(), "bytes/bytes_test.go", "package bytes_test\n\nimport \"strings\"\n");
        let got = resolved_from(d.path(), "bytes/bytes_test.go", &["strings/builder.go", "bytes/bytes_test.go"]);
        assert!(got.contains(&"strings/builder.go".to_string()), "the import was not followed: {got:?}");
    }

    #[test]
    fn go_commands_import_the_standard_library_next_to_them() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "src/go.mod", "module std\n\ngo 1.22\n");
        write(d.path(), "src/strings/builder.go", "package strings\n");
        write(d.path(), "src/cmd/go.mod", "module cmd\n\ngo 1.22\n");
        write(d.path(), "src/cmd/internal/obj/obj.go", "package obj\n");
        write(d.path(), "src/cmd/vet/vet_test.go", "package main\n\nimport (\n\t\"cmd/internal/obj\"\n\t\"strings\"\n)\n");
        let files = ["src/strings/builder.go", "src/cmd/internal/obj/obj.go", "src/cmd/vet/vet_test.go"];
        let got = resolved_in("go@src/cmd", d.path(), "src/cmd/vet/vet_test.go", &files);
        assert!(files[..2].iter().all(|f| got.contains(&f.to_string())), "an import was not followed: {got:?}");
    }

    #[test]
    fn go_work_use_line_with_trailing_comment_is_read() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(d.path(), "go.work", "go 1.22\n\nuse ./svc // x\n");
        write(d.path(), "svc/go.mod", "module example.com/svc\n\ngo 1.22\n");
        write(d.path(), "svc/lib/lib.go", "package lib\n");
        write(d.path(), "app/app_test.go", "package app\n\nimport \"example.com/svc/lib\"\n");
        let got = resolved_from(d.path(), "app/app_test.go", &["svc/lib/lib.go", "app/app_test.go"]);
        assert!(got.contains(&"svc/lib/lib.go".to_string()), "go.work member with a comment was dropped: {got:?}");
    }

    #[test]
    fn go_work_bare_use_line_is_read() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(d.path(), "go.work", "go 1.22\n\nuse svc\n");
        write(d.path(), "svc/go.mod", "module example.com/svc\n\ngo 1.22\n");
        write(d.path(), "svc/lib/lib.go", "package lib\n");
        write(d.path(), "app/app_test.go", "package app\n\nimport \"example.com/svc/lib\"\n");
        let got = resolved_from(d.path(), "app/app_test.go", &["svc/lib/lib.go", "app/app_test.go"]);
        assert!(got.contains(&"svc/lib/lib.go".to_string()), "bare go.work use line was dropped: {got:?}");
    }

    #[test]
    fn go_work_absolute_use_inside_the_repo_is_read_as_repo_relative() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(d.path(), "svc/go.mod", "module example.com/svc\n\ngo 1.22\n");
        write(d.path(), "svc/lib/lib.go", "package lib\n");
        write(d.path(), "app/app_test.go", "package app\n\nimport \"example.com/svc/lib\"\n");
        let abs = d.path().join("svc").display().to_string();
        write(d.path(), "go.work", &format!("go 1.22\n\nuse {abs}\n"));
        let got = resolved_from(d.path(), "app/app_test.go", &["svc/lib/lib.go", "app/app_test.go"]);
        assert!(got.contains(&"svc/lib/lib.go".to_string()), "in-repo absolute go.work use was joined onto the go.work dir: {got:?}");
    }

    #[test]
    fn go_work_absolute_use_outside_the_repo_widens_instead_of_being_rerooted() {
        // The module behind an outside path is unknown, so any import it might provide must reach every file.
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(outside.path(), "go.mod", "module example.com/outside\n\ngo 1.22\n");
        write(outside.path(), "lib/lib.go", "package lib\n");
        write(d.path(), "go.work", &format!("go 1.22\n\nuse {}\n", outside.path().join("svc").display()));
        write(d.path(), "other/other.go", "package other\n");
        write(d.path(), "app/app_test.go", "package app\n\nimport \"example.com/outside/lib\"\n");
        let got = resolved_from(d.path(), "app/app_test.go", &["other/other.go", "app/app_test.go"]);
        assert!(got.contains(&"other/other.go".to_string()), "an outside go.work use must widen to every file: {got:?}");
    }

    /// A full run is `go test ./...` from the root module, and that pattern does not reach a nested module. A
    /// go.work member has its own go.mod, so the full run must name its packages too, or its tests never run.
    #[test]
    fn a_full_run_includes_go_work_members_that_are_nested_modules() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(d.path(), "go.work", "go 1.22\n\nuse components/service\n");
        write(d.path(), "components/service/go.mod", "module example.com/svc\n\ngo 1.22\n");
        write(d.path(), "components/service/svc.go", "package svc\n");
        write(d.path(), "app/app_test.go", "package app\n");
        let adapters = crate::detect(d.path(), &trimtest_core::config::Config::default());
        let go = adapters.iter().find(|a| a.name() == "go").expect("a root go adapter");
        let argv = go.run_commands(&[], true).remove(0).argv;
        assert!(argv.contains(&"./...".to_string()), "{argv:?}");
        assert!(argv.contains(&"./components/service/...".to_string()), "a go.work member was left out of the full run: {argv:?}");
    }

    /// `GOWORK=off` ignores go.work, and a nested member is then outside the main module. Naming its packages in the
    /// full run would fail a run that succeeds without them (CodeRabbit 4831818535).
    #[test]
    fn go_work_member_patterns_follow_the_effective_workspace() {
        let dirs = vec!["components/service".to_string()];
        assert!(member_patterns("/repo", &dirs, false).is_empty(), "workspace mode off must add no member patterns");
        let on = member_patterns("/repo", &dirs, true);
        assert_eq!(on.len(), 1, "{on:?}");
        assert!(on[0].ends_with("components/service/..."), "{on:?}");
    }

    /// Where a module path is a prefix of another (`example.com/app` and `example.com/app/svc`), the longer one owns
    /// the import. Matching the root first sends `svc/lib` to the root's directory instead of the member's.
    #[test]
    fn the_longest_module_path_owns_an_import() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(d.path(), "go.work", "go 1.22\n\nuse components/service\n");
        write(d.path(), "components/service/go.mod", "module example.com/app/svc\n\ngo 1.22\n");
        write(d.path(), "components/service/lib/lib.go", "package lib\n");
        write(d.path(), "svc/lib/lib.go", "package lib\n");
        write(d.path(), "app/app_test.go", "package app\n\nimport \"example.com/app/svc/lib\"\n");
        let got = resolved_from(d.path(), "app/app_test.go", &["components/service/lib/lib.go", "svc/lib/lib.go", "app/app_test.go"]);
        assert!(got.contains(&"components/service/lib/lib.go".to_string()), "the member's package lost its edge: {got:?}");
        assert!(!got.contains(&"svc/lib/lib.go".to_string()), "the root module claimed the member's import: {got:?}");
    }

    /// When the longer matching module has no such package, the import belongs to a shorter module:
    /// `example.com/app/svc/lib` resolves through the root module when the `example.com/app/svc` member
    /// has no `lib` package (the go tool accepts a candidate only where the package exists).
    #[test]
    fn an_import_falls_through_when_the_longer_module_has_no_such_package() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(d.path(), "go.work", "go 1.22\n\nuse components/service\n");
        write(d.path(), "components/service/go.mod", "module example.com/app/svc\n\ngo 1.22\n");
        write(d.path(), "components/service/svc.go", "package svc\n");
        write(d.path(), "svc/lib/lib.go", "package lib\n");
        write(d.path(), "app/app_test.go", "package app\n\nimport \"example.com/app/svc/lib\"\n");
        let got = resolved_from(d.path(), "app/app_test.go", &["svc/lib/lib.go", "app/app_test.go"]);
        assert!(got.contains(&"svc/lib/lib.go".to_string()), "the root module's package lost its edge: {got:?}");
    }

    /// A native file in the longer module's candidate directory does not make that directory a Go
    /// package: `example.com/app/svc/lib` still belongs to the root module's `svc/lib/lib.go` when the
    /// `example.com/app/svc` member has only a header there (the go tool accepts a candidate only
    /// where the package exists, CodeRabbit 4846531999).
    #[test]
    fn a_native_file_in_the_longer_module_does_not_claim_an_import() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(d.path(), "go.work", "go 1.22\n\nuse components/service\n");
        write(d.path(), "components/service/go.mod", "module example.com/app/svc\n\ngo 1.22\n");
        write(d.path(), "components/service/lib/config.h", "/* header */\n");
        write(d.path(), "svc/lib/lib.go", "package lib\n");
        write(d.path(), "app/app_test.go", "package app\n\nimport \"example.com/app/svc/lib\"\n");
        let got = resolved_from(d.path(), "app/app_test.go", &["components/service/lib/config.h", "svc/lib/lib.go", "app/app_test.go"]);
        assert!(got.contains(&"svc/lib/lib.go".to_string()), "the root module package lost the import to a header: {got:?}");
        assert!(!got.contains(&"components/service/lib/config.h".to_string()), "the header claimed the import: {got:?}");
    }

    /// With workspace mode off (`GOWORK=off`) the nested member is outside the main module: discovery must
    /// give it its own adapter so its tests run, and the root full run must not name its packages.
    #[test]
    fn a_member_of_a_disabled_workspace_gets_its_own_adapter() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(d.path(), "go.work", "go 1.22\n\nuse components/service\n");
        write(d.path(), "components/service/go.mod", "module example.com/svc\n\ngo 1.22\n");
        write(d.path(), "components/service/svc.go", "package svc\n");
        write(d.path(), "components/service/svc_test.go", "package svc\n");
        write(d.path(), "app/app_test.go", "package app\n");
        let adapters = crate::detect_with(d.path(), &trimtest_core::config::Config::default(), &GoWorkspace::Off);
        let names: Vec<String> = adapters.iter().map(|a| a.name()).collect();
        assert!(names.contains(&"go".to_string()), "no root go adapter: {names:?}");
        assert!(names.contains(&"go@components/service".to_string()), "the member was suppressed with the workspace off: {names:?}");
        let go = adapters.iter().find(|a| a.name() == "go").unwrap();
        let argv = go.run_commands(&[], true).remove(0).argv;
        assert_eq!(argv, vec!["go".to_string(), "test".to_string(), "./...".to_string()], "{argv:?}");
    }

    /// `GOWORK` naming a workspace file selects that file, not the nearest repo go.work: when the named
    /// workspace includes only the root, the `components/service` member of the repo go.work is outside
    /// the effective workspace, so it gets its own adapter and the root full run does not name its
    /// packages (the go tool would reject the pattern) (CodeRabbit 4846532045).
    #[test]
    fn a_gowork_file_naming_a_narrower_workspace_wins() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(d.path(), "go.work", "go 1.22\n\nuse components/service\n");
        write(d.path(), "narrow.work", "go 1.22\n\nuse .\n");
        write(d.path(), "components/service/go.mod", "module example.com/svc\n\ngo 1.22\n");
        write(d.path(), "components/service/svc.go", "package svc\n");
        write(d.path(), "components/service/svc_test.go", "package svc\n");
        write(d.path(), "app/app_test.go", "package app\n");
        let ws = GoWorkspace::File(d.path().join("narrow.work"));
        let adapters = crate::detect_with(d.path(), &trimtest_core::config::Config::default(), &ws);
        let names: Vec<String> = adapters.iter().map(|a| a.name()).collect();
        assert!(names.contains(&"go".to_string()), "no root go adapter: {names:?}");
        assert!(names.contains(&"go@components/service".to_string()), "the member was suppressed by the repo go.work, not the selected one: {names:?}");
        let go = adapters.iter().find(|a| a.name() == "go").unwrap();
        let argv = go.run_commands(&[], true).remove(0).argv;
        assert_eq!(argv, vec!["go".to_string(), "test".to_string(), "./...".to_string()], "the full run named a member the selected workspace excludes: {argv:?}");
    }

    /// A `GOWORK` file outside the repo keeps relative members relative to *its* directory: when a
    /// workspace above the checkout uses `repo` and `repo/svc`, both joins land back inside the repo
    /// and must be named repo-relative. Serializing the absolute join as if it were repo-relative
    /// (`base/repo/svc`) names a directory that does not exist, so `svc` stops being a member and the
    /// root full run tests a bogus pattern (CodeRabbit follow-up on 4846532045).
    #[test]
    fn a_gowork_file_outside_the_repo_names_its_relative_members() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        write(&root, "go.mod", "module example.com/app\n\ngo 1.22\n");
        write(&root, "svc/go.mod", "module example.com/svc\n\ngo 1.22\n");
        write(&root, "svc/svc.go", "package svc\n");
        write(&root, "svc/svc_test.go", "package svc\n");
        write(&root, "app/app_test.go", "package app\n");
        write(base.path(), "go.work", "go 1.22\n\nuse repo\nuse repo/svc\n");
        let ws = GoWorkspace::File(base.path().join("go.work"));
        let adapters = crate::detect_with(&root, &trimtest_core::config::Config::default(), &ws);
        let names: Vec<String> = adapters.iter().map(|a| a.name()).collect();
        assert!(!names.contains(&"go@svc".to_string()), "svc is a member of the workspace the GOWORK file names: {names:?}");
        let go = adapters.iter().find(|a| a.name() == "go").unwrap();
        let argv = go.run_commands(&[], true).remove(0).argv;
        assert_eq!(argv, vec!["go".to_string(), "test".to_string(), "./...".to_string(), "./svc/...".to_string()], "relative members resolve against the workspace file: {argv:?}");
    }

    #[test]
    fn go_mod_module_reads_the_bare_path() {
        assert_eq!(go_mod_module("module example.com/app\n").as_deref(), Some("example.com/app"));
        assert_eq!(go_mod_module("module example.com/app // main\n").as_deref(), Some("example.com/app"));
        assert_eq!(go_mod_module("module   \"example.com/app\"  // x\n").as_deref(), Some("example.com/app"));
        assert_eq!(go_mod_module("module example.com/app /* block */\n").as_deref(), Some("example.com/app"));
        assert_eq!(go_mod_module("  module example.com/app\n").as_deref(), Some("example.com/app"));
        assert_eq!(go_mod_module("// module fake/x\nmodule real/y\n").as_deref(), Some("real/y"));
    }

    #[test]
    fn go_mod_module_ignores_other_directives() {
        assert_eq!(go_mod_module("modules example.com/app\n"), None);
        assert_eq!(go_mod_module("go 1.22\nrequire x v1\n"), None);
        assert_eq!(go_mod_module("module // nothing here\n"), None);
    }

    #[test]
    fn go_work_reads_single_line_and_block_uses() {
        let w = "go 1.22\n\nuse ./svc // x\nuse svc\nuse ../other\nuse (\n\t./a // a\n\tb\n\t\"c d\"\n)\nreplace x => ./y\n";
        assert_eq!(go_work_uses(w), vec!["./svc", "svc", "../other", "./a", "b", "c d"]);
    }

    #[test]
    fn go_work_ignores_non_use_lines() {
        assert!(go_work_uses("go 1.22\ntoolchain go1.22.1\n// use ./nope\nreplace a => ./b\n").is_empty());
        assert!(go_work_uses("useful ./x\n").is_empty());
    }

    fn go_adapter() -> Go {
        Go { root: String::new(), module: "ex.com/m".into(), local_modules: vec![], work_dirs: vec![] }
    }

    #[test]
    fn a_seen_file_with_no_executed_block_is_opaque() {
        let repo = tempfile::tempdir().unwrap();
        write(repo.path(), "a/a.go", "package a\nfunc A() { println(1) }\n");
        write(repo.path(), "a/b.go", "package a\nvar X = B()\nfunc B() int { println(2); return 1 }\n");
        write(repo.path(), "a/c.go", "package a\nfunc C() { println(3) }\n");
        let scratch = tempfile::tempdir().unwrap();
        let run = go_adapter().coverage("a/a_test.go", repo.path(), scratch.path());
        // a_test.go has no tests, so coverage() declines; give it one.
        assert!(run.is_none());
        write(repo.path(), "a/a_test.go", "package a\nfunc TestA(t *testing.T) { A() }\n");
        let run = go_adapter().coverage("a/a_test.go", repo.path(), scratch.path()).unwrap();
        // The profile lists b.go (instrumented) but no block of it ran: the test may still depend on it.
        std::fs::write(scratch.path().join("cover.out"), "mode: set\nex.com/m/a/a.go:2.12,2.30 1 1\nex.com/m/a/b.go:3.12,3.30 1 0\nex.com/m/a/c.go:2.12,2.30 1 0\n").unwrap();
        let cov = (run.parse)().unwrap();
        assert!(cov.opaque.contains("a/b.go"), "{:?}", cov.opaque);
        // A function-only file the test never ran stays precise: nothing of it can have run.
        assert!(!cov.opaque.contains("a/c.go"), "{:?}", cov.opaque);
    }

    #[test]
    fn cgo_preamble_edits_change_the_fingerprint() {
        let a = "package a\n\n/*\n#include <stdio.h>\nint f(void) { return 1; }\n*/\nimport \"C\"\n\nfunc F() int { return int(C.f()) }\n";
        let b = a.replace("return 1", "return 2");
        let go = go_adapter();
        assert_ne!(go.fingerprint("a/a.go", a), go.fingerprint("a/a.go", &b));
    }

    #[test]
    fn go_owns_every_extension_the_go_tool_compiles() {
        let go = go_adapter();
        for f in ["a/x.hh", "a/x.hxx", "a/x.f90", "a/x.f", "a/x.for", "a/x.S", "a/x.sx", "a/x.swig", "a/x.swigcxx", "a/x.mm"] {
            assert!(go.owns(f), "{f}");
        }
    }

    #[test]
    fn quoted_go_embed_paths_keep_their_spaces() {
        let go = go_adapter();
        let src = "package a\n\nimport \"embed\"\n\n//go:embed \"my file.txt\" `other dir/x.json` plain.txt\nvar f embed.FS\n";
        let reads = go.extract("a/a.go", src).reads;
        assert!(reads.contains(&"a/my file.txt".to_string()), "{reads:?}");
        assert!(reads.contains(&"a/other dir/x.json".to_string()), "{reads:?}");
        assert!(reads.contains(&"a/plain.txt".to_string()), "{reads:?}");
    }
}
