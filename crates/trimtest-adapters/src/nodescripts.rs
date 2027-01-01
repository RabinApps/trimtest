//! JavaScript tests that no package says how to run: test files a command starts directly (`node tests/a.test.js`),
//! and `node:test` files outside every package. Found from what runs them, never from a file name alone, because
//! trimtest runs what it finds.
use crate::jsrunners::source_signal;
use crate::util::{file_name, safe_arg};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use trimtest_core::Command;

type Markers = BTreeMap<String, Vec<String>>;

/// One test file and the command that runs it: `<env> node <flags> <file> <args>` in `cwd`. Paths are repo-relative.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeScript {
    pub rel: String,
    pub cwd: String,
    /// What sets the script's variables before `node`: `env A=1`, or `npx cross-env A=1`.
    pub env: Vec<String>,
    pub flags: Vec<String>,
    pub args: Vec<String>,
}

impl NodeScript {
    /// The command of this test, behind the launcher of an explicit `[runner]` setting.
    pub fn command(&self, launcher: &[String]) -> Command {
        let file = safe_arg(strip_root(&self.cwd, &self.rel));
        let argv = launcher.iter().chain(&self.env).cloned().chain(["node".to_string()]).chain(self.flags.iter().cloned()).chain([file]).chain(self.args.iter().cloned());
        Command { cwd: self.cwd.clone(), argv: argv.collect() }
    }

    /// The files of the repository that `node` loads before the test (`-r ./setup.js`).
    pub fn preloaded(&self) -> impl Iterator<Item = String> + '_ {
        let value = |w: &[String]| if PRELOAD.contains(&w[0].as_str()) { w.get(1).cloned() } else { w[0].split_once('=').filter(|(k, _)| PRELOAD.contains(k)).map(|(_, v)| v.to_string()) };
        let pairs = (0..self.flags.len()).filter_map(move |i| value(&self.flags[i..]));
        pairs.filter(|v| v.starts_with('.')).filter_map(|v| normalize(&join(&self.cwd, &v)))
    }

    /// Does it wait for someone, or write what it should check?
    fn is_for_people(&self) -> bool {
        self.flags.iter().any(|f| f.starts_with("--inspect"))
            || self.env.iter().any(|v| v.starts_with("UPDATE"))
            || self.args.iter().any(|a| matches!(a.as_str(), "-u" | "--update" | "--update-snapshots" | "--accept" | "--write" | "--fix" | "--watch"))
    }
}

/// What starts a file, which tells how likely it is to be a test.
#[derive(Clone, Copy, PartialEq)]
enum Start {
    /// The package script `test`.
    Test,
    /// A package script such as `test:unit`.
    Variant,
    Workflow,
    /// Any other package script.
    Other,
    /// A package script that changes things (`test:reset-db`): only the name of a file makes that one a test.
    Chore,
}

/// What [`find`] found, by the directory of the project it belongs to.
#[derive(Default)]
pub struct Found {
    /// Test files run one by one with `node`.
    pub scripts: BTreeMap<String, Vec<NodeScript>>,
    /// `node:test` files with no package above them. They run from the repository root, as a CI step does.
    pub loose: BTreeMap<String, BTreeSet<String>>,
}

impl Found {
    pub fn dirs(&self) -> BTreeSet<String> {
        self.scripts.keys().chain(self.loose.keys()).cloned().collect()
    }
}

/// Directories whose test files are input or someone else's.
const NOT_OWN: &[&str] = &["fixtures", "__fixtures__", "testdata", "test_data", "test-data", "vendor", "third_party", "node_modules"];

fn is_script(rel: &str) -> bool {
    [".js", ".mjs", ".cjs", ".ts", ".mts", ".cts"].iter().any(|e| rel.ends_with(e)) && !rel.ends_with(".d.ts")
}

fn named_as_test(rel: &str) -> bool {
    let name = file_name(rel);
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    [".test", ".spec", "-test", "_test"].iter().any(|m| stem.ends_with(m))
}

fn in_test_folder(rel: &str) -> bool {
    rel.split('/').rev().skip(1).any(|d| matches!(d, "test" | "tests"))
}

/// Test folders also hold benchmarks, report writers and database resets that something starts with `node`. So, unless
/// its name or the script `test` says it, a file must also check something: with Node's `assert`, or by its exit code.
fn is_test_file(rel: &str, start: Start, src: &str) -> bool {
    static ASSERT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let asserts = || crate::util::re(&ASSERT, r#"(?:from|require\(|import\(?)\s*['"](?:node:)?assert(?:/strict)?['"]"#).is_match(src);
    let fails = || src.contains("process.exit");
    named_as_test(rel)
        || match start {
            Start::Test => in_test_folder(rel) || file_name(rel).to_ascii_lowercase().contains("test"),
            Start::Variant => in_test_folder(rel) && (asserts() || fails()),
            Start::Workflow => in_test_folder(rel) && asserts() || matches!(file_name(parent(rel)), "test" | "tests") && fails(),
            Start::Other => in_test_folder(rel) && asserts(),
            Start::Chore => false,
        }
}

fn start_of(name: &str) -> Start {
    const CHORES: &[&str] = &["reset", "seed", "clean", "setup", "teardown", "update", "accept", "debug", "watch", "bench", "fix", "record", "snapshot", "snapshots"];
    let mut parts = name.split([':', '-', '_', '.']);
    if parts.clone().any(|p| CHORES.contains(&p)) {
        return Start::Chore;
    }
    if name == "test" {
        Start::Test
    } else if parts.next() == Some("test") {
        Start::Variant
    } else {
        Start::Other
    }
}

/// Does plain `node` run this file? Not one written for a framework, which says so in an import or, in a project that
/// has a framework, by using functions that the file neither declares nor imports (`describe(..)`).
fn runs_plain(src: &str, has_framework: bool) -> bool {
    static CALL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    if source_signal(src).is_some() {
        return false;
    }
    if !has_framework {
        return true;
    }
    let calls: BTreeSet<&str> =
        crate::util::re(&CALL, r#"(?m)^[ \t]*(describe|it|test|suite)(?:\.(?:only|skip|todo|concurrent|serial))?\(\s*['"`]"#).captures_iter(src).filter_map(|c| c.get(1)).map(|m| m.as_str()).collect();
    calls.into_iter().all(|name| {
        let declared = format!(r"(?:function\*?|const|let|var|import)\s+{name}\b|[{{,]\s*(?:\w+\s*(?:as|:)\s*)?{name}\s*[,}}=]|(?:global|globalThis)\.{name}\s*=");
        regex::Regex::new(&declared).is_ok_and(|r| r.is_match(src))
    })
}

pub(crate) fn own(rel: &str) -> bool {
    !rel.split('/').any(|c| NOT_OWN.contains(&c))
}

/// Flags of `node` that load a module before the program.
const PRELOAD: &[&str] = &["-r", "--require", "--import", "--loader", "--experimental-loader"];

/// The file a shell segment such as `CI=1 node --no-warnings tests/a.test.js --fast` starts, as it is written there.
/// `None` for anything that is not one file run by `node` with words known beforehand.
fn node_command(segment: &str, cwd: &str) -> Option<NodeScript> {
    if segment.contains(['$', '`', '*', '{', '\\']) {
        return None;
    }
    let mut words = crate::jsrunners::shell_words(segment).into_iter().peekable();
    let is_assignment = |w: &String| w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    // Words of the shell, and coverage tools that run what follows them.
    while let Some(word) = words.next_if(|w| matches!(w.as_str(), "if" | "then" | "!" | "time" | "c8" | "nyc")) {
        while matches!(word.as_str(), "c8" | "nyc") && words.next_if(|w| w.starts_with('-')).is_some() {}
    }
    let cross = words.next_if(|w| w == "cross-env").is_some();
    let mut env: Vec<String> = std::iter::from_fn(|| words.next_if(is_assignment)).collect();
    if !env.is_empty() {
        let setter: &[&str] = if cross { &["npx", "cross-env"] } else { &["env"] };
        env.splice(0..0, setter.iter().map(|s| s.to_string()));
    }
    if words.next()? != "node" {
        return None;
    }
    let mut flags = Vec::new();
    let file = loop {
        let w = words.next()?;
        if !w.starts_with('-') {
            break w;
        }
        // These run no file, or hand it to another runner.
        if matches!(w.as_str(), "-" | "-e" | "--eval" | "-p" | "--print" | "-c" | "--check" | "--watch" | "--run" | "-i") || w.starts_with("--test") {
            return None;
        }
        let takes_value = PRELOAD.contains(&w.as_str()) || matches!(w.as_str(), "--env-file" | "-C" | "--conditions");
        flags.push(w);
        if takes_value {
            flags.push(words.next()?);
        }
    };
    let rel = normalize(&join(cwd, &file)).filter(|r| under_root(cwd, r))?;
    let args: Vec<String> = words.take_while(|w| !w.contains(['>', '<'])).collect();
    Some(NodeScript { rel, cwd: cwd.to_string(), env, flags, args })
}

/// A line of a shell script without its comment.
fn without_comment(line: &str) -> &str {
    let mut quote = None;
    let mut before = ' ';
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '#' && before.is_whitespace() => return &line[..i],
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None => {}
        }
        before = c;
    }
    line
}

/// The commands of one script, with the directory each runs in.
fn commands(script: &str, cwd: &str) -> Vec<NodeScript> {
    let mut cwd = Some(cwd.to_string());
    let mut outside = None;
    let mut out = Vec::new();
    let script: Vec<String> = script.replace("\\\n", " ").lines().map(|l| without_comment(l).to_string()).collect();
    for segment in script.iter().flat_map(|l| l.split(['&', ';', '|'])) {
        let mut segment = segment.trim();
        if let Some(rest) = segment.strip_prefix('(') {
            outside = Some(cwd.clone());
            segment = rest.trim_start();
        }
        let closes = outside.is_some() && segment.ends_with(')');
        segment = if closes { &segment[..segment.len() - 1] } else { segment };
        if let Some(to) = segment.strip_prefix("cd ") {
            cwd = cwd.filter(|_| !to.contains('$')).and_then(|c| normalize(&join(&c, to.trim().trim_matches(['"', '\'']))));
        } else {
            out.extend(cwd.as_ref().and_then(|c| node_command(segment, c)));
        }
        if closes {
            cwd = outside.take().flatten();
        }
    }
    out
}

/// The file `node <rel>` runs: itself, or what Node makes of a name without extension or a directory.
fn resolve(root: &Path, rel: &str) -> Option<String> {
    let tries = ["", ".js", ".cjs", "/index.js"].map(|end| format!("{rel}{end}"));
    tries.into_iter().find(|r| is_script(r) && root.join(r).is_file())
}

/// The globs, relative to the repository, of the test files that the runner `script` starts: string literals such as
/// `'tests/**/*.test.js'`. `None` when `src` is no runner, or when it names test files in a way that does not say where
/// they are (`endsWith('.test.js')`) or that are left out.
fn runner_globs(script: &NodeScript, src: &str) -> Option<Vec<String>> {
    static LITERAL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    // What a runner leaves out is not read, and a pattern of another shape means tests with other names.
    let leaves_out = src.contains("ignore") || src.contains("exclude");
    if !["readdir", "glob"].iter().any(|w| src.contains(w)) || !src.contains("child_process") || leaves_out {
        return None;
    }
    let literals = crate::util::re(&LITERAL, r#"['"`]([^'"`\s]*(?:\*|\.(?:test|spec)\.[cm]?[jt]s)[^'"`\s]*)['"`]"#).captures_iter(src).map(|c| c[1].to_string());
    let is_test = |g: &String| [".test.", ".spec."].iter().any(|m| file_name(g).contains(m)) && is_script(g);
    let understood = |g: &String| is_test(g) && g.contains("/*") && !g.starts_with(['*', '/', '$', '!']) && !g.contains(['{', '(', '[', '?']);
    let globs: Option<Vec<String>> = literals.map(|g| Some(g).filter(understood).and_then(|g| normalize(&join(&script.cwd, &g)))).collect();
    globs.filter(|g| !g.is_empty())
}

/// The files that the runner `script` starts. `None` when that is not known: then the runner itself is the test.
fn started_by_runner(root: &Path, script: &NodeScript, src: &str) -> Option<Vec<NodeScript>> {
    let globs = runner_globs(script, src)?;
    let mut rels = BTreeSet::new();
    for glob in &globs {
        let base = parent(&glob[..glob.find('*')?]);
        // Here `*` also matches `/`, which it does not in JavaScript.
        let same_depth = |rel: &str| glob.contains("**") || rel.matches('/').count() == glob.matches('/').count();
        let walk = ignore::WalkBuilder::new(root.join(base)).hidden(false).filter_entry(|e| e.file_name() != "node_modules" && e.file_name() != ".git").build();
        for e in walk.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())) {
            let rel = e.path().strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
            if rel != script.rel && own(&rel) && same_depth(&rel) && trimtest_core::glob::matches(glob, &rel) {
                rels.insert(rel);
            }
        }
    }
    // The one directory that is written out; anything else is taken to be the runner's own.
    let cwd = if src.contains("cwd: __dirname") { parent(&script.rel) } else { &script.cwd };
    let found = rels.into_iter().map(|rel| NodeScript { rel, cwd: cwd.to_string(), env: script.env.clone(), flags: vec![], args: vec![] });
    Some(found.collect::<Vec<_>>()).filter(|f| !f.is_empty())
}

/// The framework a runner script hands its files to.
fn framework_of_runner(src: &str) -> Option<&str> {
    static NAME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let calls = crate::util::re(&NAME, r#"(?:\[\s*['"`]|spawn\w*\(\s*['"`]|npx |\.bin/)(jest|mocha|vitest|playwright|cypress)\b|['"](--test)['"]"#);
    calls.captures(src).filter(|_| src.contains("child_process")).and_then(|c| c.get(1).or(c.get(2))).map(|m| m.as_str())
}

/// The directories of packages, and how to find the one a file belongs to.
struct Packages(BTreeSet<String>);

impl Packages {
    /// Deno and Bun projects need no `package.json`, and their own runner takes their tests.
    fn new(markers: &Markers) -> Packages {
        let marks = |n: &String| matches!(n.as_str(), "package.json" | "deno.json" | "deno.jsonc" | "bunfig.toml") || n.starts_with(".mocharc.");
        Packages(markers.iter().filter(|(_, n)| n.iter().any(marks)).map(|(d, _)| d.clone()).collect())
    }

    /// The nearest package at or above `dir`.
    fn of(&self, dir: &str) -> Option<String> {
        let mut at = dir;
        loop {
            if self.0.contains(at) {
                return Some(at.to_string());
            }
            if at.is_empty() {
                return None;
            }
            at = parent(at);
        }
    }

    /// The highest directory from `dir` up that has no package in it: the widest project that overlaps no other.
    fn loose_root(&self, dir: &str) -> String {
        let mut at = dir;
        while !at.is_empty() && !self.0.iter().any(|p| under_root(parent(at), p)) {
            at = parent(at);
        }
        at.to_string()
    }
}

/// Every `node` command of the package scripts and the workflows that could start a test.
fn started(root: &Path, markers: &Markers) -> Vec<(Start, NodeScript)> {
    let mut out = Vec::new();
    for dir in markers.iter().filter(|(_, n)| n.iter().any(|n| n == "package.json")).map(|(d, _)| d) {
        let pkg: serde_json::Value = serde_json::from_str(&crate::read(root, dir, "package.json")).unwrap_or_default();
        for (name, script) in pkg["scripts"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k, v.as_str()?))) {
            let start = start_of(name);
            out.extend(commands(script, dir).into_iter().map(|s| (start, s)));
        }
    }
    for name in markers.get(".github/workflows").into_iter().flatten().filter(|n| n.ends_with(".yml") || n.ends_with(".yaml")) {
        for step in crate::workflow::steps(&crate::read(root, ".github/workflows", name)) {
            let in_dir = normalize(&step.dir).filter(|d| !d.contains('$')).map(|d| commands(&step.script, &d)).unwrap_or_default();
            // A step may run in a second checkout of this repository (`path: pub`), where the root is that directory.
            let known = |found: &Vec<NodeScript>| found.iter().any(|s| resolve(root, &s.rel).is_some());
            let found = Some(in_dir).filter(known).unwrap_or_else(|| commands(&step.script, ""));
            out.extend(found.into_iter().map(|s| (Start::Workflow, s)));
        }
    }
    out.retain(|(_, s)| !s.is_for_people());
    out.into_iter().filter_map(|(start, s)| Some((start, NodeScript { rel: resolve(root, &s.rel).filter(|r| own(r))?, ..s }))).collect()
}

/// The tests among what is started, with every way each is run. A script that is not about tests (`smoke`, `verify`)
/// counts only for a file that no test script or workflow starts.
fn plain_scripts(root: &Path, markers: &Markers) -> BTreeMap<String, Vec<NodeScript>> {
    let read = |rel: &str| std::fs::read_to_string(root.join(rel)).unwrap_or_default();
    let packages = Packages::new(markers);
    // The frameworks that the package of a file, or one above it, depends on, whose tests are found through them.
    let uses = |rel: &str, name: &str| {
        let above = std::iter::successors(packages.of(parent(rel)), |d| packages.of(Some(d.as_str()).filter(|d| !d.is_empty()).map(parent)?));
        above.into_iter().any(|d| crate::read(root, &d, "package.json").contains(&format!("\"{name}\"")))
    };
    let has_framework = |rel: &str| ["jest", "mocha", "vitest", "@playwright/test", "jasmine", "ava", "cypress"].iter().any(|n| uses(rel, n));
    let mut scripts: BTreeMap<String, Vec<NodeScript>> = BTreeMap::new();
    let (others, sure): (Vec<_>, Vec<_>) = started(root, markers).into_iter().partition(|(s, _)| matches!(s, Start::Other | Start::Chore));
    let mut add = |s: NodeScript, only_if_new: bool| {
        let ways = scripts.entry(s.rel.clone()).or_default();
        let known = ways.iter().any(|w| (&w.env, &w.flags, &w.args) == (&s.env, &s.flags, &s.args));
        if !known && (ways.is_empty() || !only_if_new) {
            ways.push(s);
        }
    };
    for (start, s) in sure.into_iter().chain(others) {
        let src = read(&s.rel);
        if !is_test_file(&s.rel, start, &src) || !runs_plain(&src, has_framework(&s.rel)) {
            continue;
        }
        // A file that is named as a test is one, whatever else it starts.
        let runner = !named_as_test(&s.rel);
        if runner && framework_of_runner(&src).is_some_and(|name| name == "--test" || uses(&s.rel, name)) {
            continue;
        }
        match started_by_runner(root, &s, &src).filter(|_| runner) {
            Some(files) => files.into_iter().filter(|f| runs_plain(&read(&f.rel), has_framework(&f.rel))).for_each(|f| add(f, true)),
            None => add(s, matches!(start, Start::Other | Start::Chore)),
        }
    }
    scripts
}

pub fn find(root: &Path, markers: &Markers) -> Found {
    let packages = Packages::new(markers);
    let mut found = Found::default();
    for (rel, ways) in plain_scripts(root, markers) {
        let dir = packages.of(parent(&rel)).unwrap_or_else(|| packages.loose_root(parent(&rel)));
        found.scripts.entry(dir).or_default().extend(ways);
    }
    for (dir, names) in markers.iter().filter(|(d, _)| own(&format!("{d}/")) && packages.of(d).is_none()) {
        for rel in names.iter().map(|n| join(dir, n)).filter(|r| is_script(r) && (named_as_test(r) || in_test_folder(r))) {
            if source_signal(&std::fs::read_to_string(root.join(&rel)).unwrap_or_default()) == Some(crate::js::Flavor::NodeTest) {
                found.loose.entry(packages.loose_root(dir)).or_default().insert(rel);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(files: &[(&str, &str)]) -> Found {
        let d = tempfile::tempdir().unwrap();
        let mut markers = Markers::new();
        for (rel, text) in files {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
            markers.entry(parent(rel).to_string()).or_default().push(file_name(rel).to_string());
        }
        find(d.path(), &markers)
    }

    fn rels(f: &Found, dir: &str) -> Vec<String> {
        f.scripts.get(dir).into_iter().flatten().map(|s| s.rel.clone()).collect()
    }

    const ASSERT: &str = "const assert = require('assert');\nassert(1);\n";

    #[test]
    fn a_test_file_a_package_script_starts_is_found_with_its_flags_and_arguments() {
        let f = found(&[
            ("pkg/package.json", r#"{"scripts":{"test":"CI=1 node --no-warnings test/a.js --fast && node b.test.js > out.txt; node build.js"}}"#),
            ("pkg/test/a.js", ASSERT),
            ("pkg/b.test.js", ASSERT),
            ("pkg/build.js", ""),
            ("pkg/c.test.js", ASSERT),
        ]);
        assert_eq!(rels(&f, "pkg"), ["pkg/b.test.js", "pkg/test/a.js"], "not the build, and not a file nothing starts");
        let a = &f.scripts["pkg"][1];
        assert_eq!((a.cwd.as_str(), a.flags.join(" ").as_str(), a.args.join(" ").as_str()), ("pkg", "--no-warnings", "--fast"));
        assert!(f.scripts["pkg"][0].args.is_empty(), "a redirect is no argument");
    }

    #[test]
    fn a_test_file_a_workflow_starts_is_found_without_a_package() {
        let yml = "jobs:\n  a:\n    steps:\n      - run: node tests/one.mjs --no-browser\n      - working-directory: sub\n        run: |\n          # node tests/off.mjs\n          node tests/two.mjs\n          node --test tests/three.mjs\n          node tests/${{ matrix.x }}.mjs\n";
        let f = found(&[(".github/workflows/ci.yml", yml), ("tests/one.mjs", ASSERT), ("tests/off.mjs", ASSERT), ("sub/tests/two.mjs", ASSERT), ("tests/three.mjs", ASSERT)]);
        assert_eq!(rels(&f, ""), ["sub/tests/two.mjs", "tests/one.mjs"]);
        assert_eq!((f.scripts[""][0].cwd.as_str(), f.scripts[""][1].cwd.as_str()), ("sub", ""));
    }

    #[test]
    fn the_files_a_runner_starts_are_the_tests_and_the_runner_is_not() {
        let runner = "const { spawnSync } = require('child_process');\nconst fs = require('fs');\nfs.readdirSync(__dirname);\nconst GLOB = 'tests/**/*.test.js';\n";
        let f = found(&[
            ("package.json", r#"{"scripts":{"test":"node tests/run-all.js"}}"#),
            ("tests/run-all.js", runner),
            ("tests/lib/a.test.js", ASSERT),
            ("tests/fixtures/b.test.js", ASSERT),
            ("tests/c.test.js", "const test = require('node:test');\n"),
            ("src/d.test.js", ASSERT),
        ]);
        assert_eq!(rels(&f, ""), ["tests/lib/a.test.js"], "no fixture, no file of a framework, none outside the runner's folder");
    }

    #[test]
    fn a_framework_keeps_its_files_and_a_changed_directory_is_followed() {
        let f = found(&[
            ("package.json", r#"{"scripts":{"a":"node a.test.js","b":"cd web && node b.test.js","c":"cd $DIR && node c.test.js"}}"#),
            ("a.test.js", "import { test } from 'vitest';\n"),
            ("web/b.test.js", ASSERT),
            ("c.test.js", ASSERT),
        ]);
        assert_eq!(rels(&f, ""), ["web/b.test.js"]);
        assert_eq!(f.scripts[""][0].cwd, "web");
    }

    #[test]
    fn a_benchmark_or_a_build_step_in_a_test_folder_is_no_test() {
        let f = found(&[
            ("package.json", r#"{"scripts":{"bench":"node test/bench.js","testdata":"node test/gen.js","smoke":"node test/smoke.js","test:e2e":"node test/runner.js"}}"#),
            ("test/bench.js", "console.log(1)"),
            ("test/gen.js", "console.log(1)"),
            ("test/smoke.js", "import assert from 'node:assert/strict';"),
            ("test/runner.js", "process.exit(0)"),
        ]);
        assert_eq!(rels(&f, ""), ["test/runner.js", "test/smoke.js"]);
        let yml = "- run: node tests/style.mjs\n- run: node tests/report.mjs\n- run: node tests/utils/summary.mjs\n";
        let f = found(&[(".github/workflows/ci.yml", yml), ("tests/style.mjs", "process.exit(bad ? 1 : 0)"), ("tests/report.mjs", ""), ("tests/utils/summary.mjs", "process.exit(1)")]);
        assert_eq!(rels(&f, ""), ["tests/style.mjs"], "a CI step that can fail, right in the test folder");
    }

    #[test]
    fn node_test_files_without_a_package_make_the_widest_project_that_overlaps_none() {
        let t = "import test from 'node:test';\n";
        let f = found(&[(".github/scripts/x/a.test.mjs", t), ("app/package.json", "{}"), ("app/b.test.mjs", t), (".github/scripts/helper.mjs", t), (".github/fixtures/c.test.mjs", t)]);
        assert_eq!(f.loose.iter().map(|(d, v)| (d.as_str(), v.len())).collect::<Vec<_>>(), [(".github", 1)], "the app has a package, a helper is no test");
        let alone = found(&[("netlify/tests/a.test.mts", t)]);
        assert_eq!(alone.loose.keys().collect::<Vec<_>>(), [""]);
    }

    /// The commands of a project at the root, as one line each.
    fn lines(f: &Found) -> Vec<String> {
        f.scripts.values().flatten().map(|s| format!("{}> {}", s.cwd, s.command(&[]).argv.join(" "))).collect()
    }

    #[test]
    fn every_way_the_tests_start_a_file_is_kept_and_others_count_only_without_one() {
        let f = found(&[
            (
                "package.json",
                r#"{"scripts":{"accept":"node tests/gold.test.js --all","debug":"node --inspect-brk tests/gold.test.js","test":"node tests/gold.test.js","test:a":"node tests/r.test.js a","test:b":"node tests/r.test.js b","test:c":"node tests/r.test.js b",
                "regold":"node tests/only.test.js --update","smoke":"node tests/smoke.test.js 1","verify":"node tests/smoke.test.js 2"}}"#,
            ),
            ("tests/gold.test.js", ASSERT),
            ("tests/r.test.js", ASSERT),
            ("tests/only.test.js", ASSERT),
            ("tests/smoke.test.js", ASSERT),
        ]);
        assert_eq!(lines(&f), ["> node tests/gold.test.js", "> node tests/r.test.js a", "> node tests/r.test.js b", "> node tests/smoke.test.js 1"]);
    }

    #[test]
    fn a_chore_called_test_something_is_no_test() {
        let f = found(&[
            ("package.json", r#"{"scripts":{"test:reset-db":"node tests/reset.js","test:data":"node tests/data.js","test:api":"node tests/api.js"}}"#),
            ("tests/reset.js", "process.exit(1)"),
            ("tests/data.js", "write()"),
            ("tests/api.js", "process.exitCode = 1"),
        ]);
        assert_eq!(rels(&f, ""), ["tests/api.js"]);
    }

    #[test]
    fn a_file_for_a_framework_is_left_to_it_and_so_is_a_runner_that_calls_one() {
        let runner = "const { spawnSync } = require('child_process');\nfor (const f of require('fs').readdirSync(__dirname)) if (f.endsWith('.test.js')) spawnSync('npx', ['mocha', f]);\n";
        let f = found(&[
            ("package.json", r#"{"devDependencies":{"mocha":"11"},"scripts":{"test":"node test/run.js","a":"node a.test.js","b":"node b.test.js","c":"node c.test.js","d":"node loop.test.js"}}"#),
            ("test/run.js", runner),
            ("test/x.test.js", "describe('x', () => {});\n"),
            ("a.test.js", "describe('a', () => { it('b', () => {}); });\n"),
            ("b.test.js", "function test(name, f) { f(); }\ntest('a', () => {});\n"),
            ("loop.test.js", "const assert = require('assert');\nfor (const test of tests) {\n  test();\n  test.set('a', 1);\n}\n"),
            ("c.test.js", "const { test, run: it } = require('./mini');\ntest('a', () => {});\nit('b');\n"),
        ]);
        assert_eq!(rels(&f, ""), ["b.test.js", "c.test.js", "loop.test.js"], "its own `test` function is no framework");
    }

    #[test]
    fn a_framework_of_the_workspace_keeps_the_files_of_a_member() {
        let f = found(&[
            ("package.json", r#"{"devDependencies":{"jest":"31"}}"#),
            ("packages/a/package.json", r#"{"scripts":{"test":"node tests/a.test.js"}}"#),
            ("packages/a/tests/a.test.js", "describe('a', () => {});\n"),
        ]);
        assert!(f.scripts.is_empty());
    }

    #[test]
    fn a_runner_that_looks_elsewhere_is_the_test_and_one_that_changes_directory_is_followed() {
        let runner = |extra: &str| format!("const cp = require('child_process');\nconst all = require('fs').readdirSync('src').filter((f) => f.endsWith('.test.js'));\n{extra}");
        let (plain, moved) = (runner(""), runner("").replace("'.test.js'", "'deep/test/**/*.test.js'") + "cp.spawnSync('node', all, { cwd: __dirname });");
        let files = [
            ("package.json", r#"{"scripts":{"test":"node tests/run.js && node deep/test/run.js"}}"#),
            ("tests/run.js", plain.as_str()),
            ("src/a.test.js", ASSERT),
            ("deep/test/run.js", moved.as_str()),
            ("deep/test/1/2/3/4/5/6/7/b.test.js", ASSERT),
        ];
        assert_eq!(lines(&found(&files)), ["deep/test> node 1/2/3/4/5/6/7/b.test.js", "> node tests/run.js"]);
    }

    #[test]
    fn variables_are_set_as_the_script_sets_them() {
        let f = found(&[("package.json", r#"{"scripts":{"test":"MODE=test node tests/a.js","test:b":"cross-env X=1 node tests/b.test.js"}}"#), ("tests/a.js", ""), ("tests/b.test.js", "")]);
        assert_eq!(lines(&f), ["> env MODE=test node tests/a.js", "> npx cross-env X=1 node tests/b.test.js"]);
    }

    #[test]
    fn the_script_called_test_may_name_a_file_as_node_resolves_it() {
        let run = |script: &str, file: &str| lines(&found(&[("package.json", &format!(r#"{{"scripts":{{"test":"{script}"}}}}"#)), (file, "")]));
        assert_eq!(run("node test.js", "test.js"), ["> node test.js"]);
        assert_eq!(run("node test", "test/index.js"), ["> node test/index.js"]);
        assert_eq!(run("node ./test/all", "test/all.js"), ["> node test/all.js"]);
        assert!(run("node build.js", "build.js").is_empty());
    }

    #[test]
    fn workflow_steps_keep_their_directories_lines_and_comments() {
        let yml = "jobs:\n  a:\n    steps:\n      - run: node tests/s.test.js\n        working-directory: a\n      - run: node tests/s.test.js\n        working-directory: b\n      - run: |\n          cd c\n          node tests/s.test.js # slow\n      - run: \"node q.test.js\"\n      - run: node z.test.js\n        working-directory: second-checkout\n";
        let f = found(&[(".github/workflows/ci.yml", yml), ("a/tests/s.test.js", ASSERT), ("b/tests/s.test.js", ASSERT), ("c/tests/s.test.js", ASSERT), ("q.test.js", ASSERT), ("z.test.js", ASSERT)]);
        assert_eq!(lines(&f), ["a> node tests/s.test.js", "b> node tests/s.test.js", "c> node tests/s.test.js", "> node q.test.js", "> node z.test.js"]);
    }

    #[test]
    fn a_preloaded_file_is_known() {
        let f = found(&[("package.json", r#"{"scripts":{"test":"node -r ./setup.js --import=./more.mjs -r dotenv/config tests/a.js"}}"#), ("tests/a.js", "")]);
        assert_eq!(f.scripts[""][0].preloaded().collect::<Vec<_>>(), ["setup.js", "more.mjs"]);
    }

    #[test]
    fn deno_and_bun_projects_keep_their_node_test_files() {
        let t = "import test from 'node:test';\n";
        for marker in ["deno.json", "deno.jsonc", "bunfig.toml"] {
            assert!(found(&[(marker, ""), ("tests/a.test.ts", t)]).loose.is_empty(), "{marker}");
        }
        assert!(found(&[("app/deno.json", ""), ("app/a.test.ts", t)]).loose.is_empty());
    }

    const RUNS: &str = "const cp = require('child_process');\nconst files = require('glob').sync(";

    #[test]
    fn a_runner_starts_only_what_its_globs_name() {
        let runner = format!("{RUNS}'src/**/*.test.js').concat(glob('lib/*.test.mjs'));");
        let f = found(&[
            ("package.json", r#"{"scripts":{"test":"node test.js"}}"#),
            ("test.js", runner.as_str()),
            ("src/a/a.test.js", ASSERT),
            ("lib/b.test.mjs", ASSERT),
            ("lib/deep/c.test.mjs", ASSERT),
            ("examples/x/z.test.js", ASSERT),
        ]);
        assert_eq!(rels(&f, ""), ["lib/b.test.mjs", "src/a/a.test.js"]);
    }

    #[test]
    fn a_runner_that_does_not_say_where_it_looks_is_the_test() {
        for names in [
            "'**/*.test.js')",
            "'tests/**/*.test.js').filter((f) => f.endsWith('.test.mjs'))",
            "`${dir}/*.test.js`)",
            "'tests/**/*.test.js', { ignore: 'tests/wip/*.test.js' })",
            "'tests/**/*.test.js').concat(glob('it/**/*.e2e.js'))",
        ] {
            let runner = format!("{RUNS}{names};");
            let f = found(&[
                ("package.json", r#"{"scripts":{"test":"node scripts/run-tests.js"}}"#),
                ("scripts/run-tests.js", runner.as_str()),
                ("scripts/a.test.js", ASSERT),
                ("tests/b.test.js", ASSERT),
            ]);
            assert_eq!(rels(&f, ""), ["scripts/run-tests.js"], "{names}");
        }
    }

    #[test]
    fn a_test_by_name_is_no_runner_whatever_it_starts() {
        let cli = format!("{RUNS}'tests/*.test.js');\ncp.execFileSync('node', ['bin.js', '--test']);\n");
        let f = found(&[("package.json", r#"{"scripts":{"test":"node tests/cli.test.js"}}"#), ("tests/cli.test.js", cli.as_str()), ("tests/wip.test.js", ASSERT)]);
        assert_eq!(rels(&f, ""), ["tests/cli.test.js"]);
    }

    #[test]
    fn a_framework_trimtest_does_not_know_runs_through_its_runner() {
        let runner = "const { spawnSync } = require('child_process');\nspawnSync('npx', ['ava', ...require('fs').readdirSync('test')]);\n";
        let f = found(&[("package.json", r#"{"devDependencies":{"ava":"7"},"scripts":{"test":"node test/run.js"}}"#), ("test/run.js", runner)]);
        assert_eq!(rels(&f, ""), ["test/run.js"]);
    }

    #[test]
    fn a_harness_may_provide_the_functions_of_a_framework() {
        let f = found(&[("package.json", r#"{"scripts":{"test":"node tests/a.test.js"}}"#), ("tests/a.test.js", "require('./harness');\ntest('x', () => {});\n")]);
        assert_eq!(rels(&f, ""), ["tests/a.test.js"]);
    }

    #[test]
    fn the_name_of_a_test_wins_over_a_chore_but_a_switch_to_update_does_not_run() {
        let f = found(&[
            ("package.json", r#"{"scripts":{"test:record":"node tests/record.test.js","test:snapshots":"UPDATE_SNAPSHOTS=1 node tests/g.test.js","test":"node tests/g.test.js"}}"#),
            ("tests/record.test.js", ASSERT),
            ("tests/g.test.js", ASSERT),
        ]);
        assert_eq!(lines(&f), ["> node tests/g.test.js", "> node tests/record.test.js"]);
    }

    #[test]
    fn a_test_is_found_behind_shell_words_coverage_tools_and_subshells() {
        let found_in = |script: &str| commands(script, "").iter().map(|s| format!("{}>{}", s.cwd, s.rel)).collect::<Vec<_>>();
        assert_eq!(found_in("c8 node a.test.js"), [">a.test.js"]);
        assert_eq!(found_in("c8 --reporter=lcov node a.test.js"), [">a.test.js"]);
        assert_eq!(found_in("if ! node a.test.js; then exit 1; fi"), [">a.test.js"]);
        assert_eq!(found_in("(cd sub && node a.test.js) && node b.test.js"), ["sub>sub/a.test.js", ">b.test.js"]);
    }
}
