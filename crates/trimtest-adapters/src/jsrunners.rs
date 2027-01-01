//! The JS runners beyond Jest/Vitest/Playwright: Mocha, `node:test`, Bun, Deno, Cypress, WebdriverIO.
//!
//! Detection (package.json, config files, scripts, a source scan for `node:test`/`bun:test`), the
//! literal parts of each runner's config, per-source ownership (two runners never claim one file) and
//! safe argument construction live here; `js.rs` wires them into the `Js` adapter.
use crate::js::Flavor;
use crate::jsconfig::{strip_jsonc, RE_PREFIX};
use crate::util::{ext, file_name};
use std::collections::BTreeSet;
use std::path::Path;
use trimtest_core::adapter::{join, normalize};

/// The runners configured in one project directory, with the config literals that decide which files
/// each one treats as tests. Shared (identically) by every `Js` adapter of the directory.
#[derive(Clone, Debug, Default)]
pub struct Peers {
    pub flavors: Vec<Flavor>,
    /// Explicitly configured test globs per runner (repo-relative): mocharc `spec`, `specPattern`,
    /// wdio `specs`, deno `test.include`, and the paths of `mocha ...` / `node --test ...` / `bun test ...` scripts.
    pub globs: Vec<(Flavor, Vec<String>)>,
    /// Globs a runner is configured to skip (deno `test.exclude`).
    pub excludes: Vec<(Flavor, Vec<String>)>,
    /// Cypress component-testing spec globs (those run with `--component`).
    pub cy_component: Vec<String>,
    /// Mocha loads TypeScript specs (ts-node, tsx, ...).
    pub mocha_ts: bool,
    /// The WebdriverIO config file name inside the project (`wdio.conf.ts`).
    pub wdio_conf: String,
    /// Permission/config flags `deno test` needs, taken from the project's `test` task.
    pub deno_flags: Vec<String>,
    /// The WebdriverIO config named no literal `specs`: the conventional folders are assumed.
    pub wdio_guess: bool,
    /// A bare `node --test` script: Node picks the files itself, by name and place.
    pub node_default: bool,
    /// Vitest comes with Vite+ and is started with `vp test`; there may be no `vitest` command.
    pub vite_plus: bool,
    /// What the Vitest config includes (`None` without a config file).
    pub vitest: Option<crate::jsdiscovery::VitestRules>,
    /// The further configs that the `test` script runs Vitest with, for every runner of the project: their tests are Vitest's.
    pub vitest_more: Vec<crate::jsdiscovery::VitestRules>,
    /// Does the `test` script only run Vitest with such configs, never with the project's own?
    pub vitest_only_more: bool,
    /// The config that this adapter runs Vitest with, if it is one of those: (path in the project, label).
    pub vitest_config: Option<(String, String)>,
    /// The Playwright config of this adapter, or of a directory's unit runners (`None` without one).
    pub playwright: Option<crate::jsdiscovery::PwRules>,
    /// Claude Code plugins inside this one, which run on their own.
    pub inner_plugins: Vec<String>,
    /// Test files run one by one with `node` (see [`crate::nodescripts`]).
    pub scripts: Vec<crate::nodescripts::NodeScript>,
    /// The `node:test` files of a project without a package. They run from the repository root.
    pub loose: Option<BTreeSet<String>>,
    /// The program that runs the tape tests (`tape`, `babel-tape-runner`) and its flags.
    pub tape: Vec<String>,
}

impl Peers {
    pub fn has(&self, f: Flavor) -> bool {
        self.flavors.contains(&f)
    }
    pub fn any_new(&self) -> bool {
        self.flavors.iter().any(|f| f.is_new() && !matches!(f, Flavor::NodeScript | Flavor::ClaudePlugin))
    }
    /// What the tape script runs, relative to the project.
    pub fn tape_globs(&self, root: &str) -> Vec<String> {
        crate::util::rel_args(root, self.globs_of(Flavor::Tape))
    }
    fn globs_of(&self, f: Flavor) -> &[String] {
        self.globs.iter().find(|(x, _)| *x == f).map(|(_, g)| g.as_slice()).unwrap_or(&[])
    }
    fn excluded(&self, f: Flavor, rel: &str) -> bool {
        self.excludes.iter().any(|(x, g)| *x == f && g.iter().any(|p| trimtest_core::glob::matches(p, rel)))
    }
    fn matches_config(&self, f: Flavor, rel: &str) -> bool {
        self.globs_of(f).iter().any(|g| trimtest_core::glob::matches(g, rel))
    }
}

impl Flavor {
    pub fn is_new(self) -> bool {
        matches!(self, Flavor::Mocha | Flavor::NodeTest | Flavor::Bun | Flavor::Deno | Flavor::Cypress | Flavor::Wdio | Flavor::Tape | Flavor::NodeScript | Flavor::ClaudePlugin)
    }
}

/// Which runner a test source is written for, when it says so itself.
pub fn source_signal(src: &str) -> Option<Flavor> {
    static RE: std::sync::OnceLock<Vec<(Flavor, regex::Regex)>> = std::sync::OnceLock::new();
    let res = RE.get_or_init(|| {
        let r = |p: &str| regex::Regex::new(p).unwrap();
        vec![
            (Flavor::NodeTest, r(r#"['"]node:test(?:/[a-z]+)?['"]"#)),
            (Flavor::Bun, r(r#"['"]bun:test['"]"#)),
            (Flavor::Deno, r(r#"\bDeno\.test\s*\(|['"](?:jsr:)?@std/testing[/'"]|deno\.land/std[^'"]*/testing/"#)),
            (Flavor::Cypress, r(r#"\bcy\.[a-zA-Z]|\bCypress\.[a-zA-Z]|types="cypress""#)),
            (Flavor::Mocha, r(r#"(?:from|require\()\s*['"]mocha['"]"#)),
            (Flavor::Vitest, r(r#"from\s*['"](?:vitest|vite-plus/test)['"]|require\(\s*['"](?:vitest|vite-plus/test)['"]|\bvi\.(?:fn|mock|spyOn)\("#)),
            (Flavor::Jest, r(r#"@jest/globals|\bjest\.(?:fn|mock|spyOn|useFakeTimers|requireActual)\b"#)),
        ]
    });
    res.iter().find(|(_, re)| re.is_match(src)).map(|(f, _)| *f)
}

/// Does the source load code through a non-literal `require(x)` / `import(x)`? Static-only runners
/// cannot trace those, so such a test must depend on every project file.
pub fn has_dynamic_load(src: &str) -> bool {
    dynamic_load_at(src).is_some()
}

/// Where the first such load starts.
pub fn dynamic_load_at(src: &str) -> Option<usize> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    // First argument that is not a plain string: an identifier or call, a literal glued to something with `+`,
    // or a template literal with `${}`. `require.context` loads a whole directory, so it always counts.
    RE.get_or_init(|| {
        let arg = r#"(?:[^'"`\s)]|'[^'\n]*'\s*\+|"[^"\n]*"\s*\+|`[^`]*\$\{|`[^`]*`\s*\+)"#;
        regex::Regex::new(&format!(
            r#"\b(?:require|import|(?:jest|vi)\s*\.\s*(?:requireActual|importActual|requireMock|importMock|mock|doMock|unmock|doUnmock))\s*\(\s*{arg}|\brequire\s*\.\s*context\s*\("#
        ))
        .unwrap()
    })
    .find(src)
    .map(|m| m.start())
}

/// Escape glob metacharacters for runners that treat file arguments as globs (Cypress, WebdriverIO,
/// `node --test`). A character that has no bracket form is matched by `?` instead: that can select a
/// neighbouring file too (it runs more, never fewer).
pub fn glob_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '*' | '?' | '{' | '}' | '(' | ')' => {
                out.push('[');
                out.push(c);
                out.push(']');
            }
            '[' => out.push_str("[[]"),
            ']' | '!' | ',' | '\\' | '#' | '^' | '+' | '@' | '|' => out.push('?'),
            _ => out.push(c),
        }
    }
    out
}

pub use crate::util::safe_arg;

/// `./path`: Bun reads a bare argument as a name filter, `./` makes it a path; Deno wants a path too.
pub fn dot_slash(p: &str) -> String {
    if p.starts_with("./") || p.starts_with('/') {
        p.to_string()
    } else {
        format!("./{p}")
    }
}

fn script_ext(rel: &str) -> bool {
    matches!(ext(rel), "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts")
}

fn plain_js(rel: &str) -> bool {
    matches!(ext(rel), "js" | "mjs" | "cjs")
}

/// A path relative to the project, `test/` first segment (Mocha's default folder, Node's `test/**`).
fn under_test_dir(root: &str, rel: &str) -> bool {
    let r = trimtest_core::adapter::strip_root(root, rel);
    r.starts_with("test/") || r.contains("/test/")
}

fn name_has(n: &str, marks: &[&str]) -> bool {
    marks.iter().any(|m| n.contains(m))
}

/// Would runner `f` plausibly pick `rel` up as a test, judged by name and place only?
fn candidate(p: &Peers, f: Flavor, root: &str, rel: &str, in_e2e: bool, test_globs: &[String]) -> bool {
    if !script_ext(rel) {
        return false;
    }
    let n = file_name(rel);
    let stem = crate::util::stem(rel);
    let suffix = name_has(n, &[".test.", ".spec."]);
    let r = trimtest_core::adapter::strip_root(root, rel);
    match f {
        Flavor::Jest => !in_e2e && (suffix || r.starts_with("__tests__/") || r.contains("/__tests__/") || test_globs.iter().any(|g| crate::js::test_glob_matches(g, rel, None))),
        Flavor::Vitest => p.vitest_more.iter().any(|v| v.matches(rel)) || p.vitest.as_ref().map_or(!in_e2e && suffix, |v| v.matches(rel)),
        Flavor::Playwright => in_e2e && (suffix || test_globs.iter().any(|g| trimtest_core::glob::matches(g, rel))),
        Flavor::Bun => !in_e2e && (suffix || stem.ends_with("_test") || stem.ends_with("_spec") || p.matches_config(f, rel)),
        Flavor::Deno => {
            !p.excluded(f, rel)
                && (p.matches_config(f, rel)
                    || (p.globs_of(f).is_empty() && (stem == "test" || stem.ends_with("_test") || stem.ends_with(".test") || n.starts_with("test.") || stem.ends_with("_test"))))
        }
        Flavor::Mocha => !in_e2e && (p.matches_config(f, rel) || (plain_js(rel) || p.mocha_ts) && (under_test_dir(root, rel) || suffix)),
        Flavor::NodeTest => {
            !in_e2e
                && (p.matches_config(f, rel)
                    || p.node_default
                        && (plain_js(rel) || n.ends_with(".ts") || n.ends_with(".mts") || n.ends_with(".cts"))
                        && (suffix || stem.ends_with("-test") || stem.ends_with("_test") || stem.starts_with("test-") || stem == "test" || under_test_dir(root, rel)))
        }
        Flavor::Cypress => {
            !r.starts_with("cypress/support/")
                && !r.starts_with("cypress/fixtures/")
                && !r.starts_with("cypress/plugins/")
                && (n.contains(".cy.") || p.matches_config(f, rel) || r.starts_with("cypress/e2e/") || r.starts_with("cypress/integration/") || r.starts_with("cypress/component/"))
        }
        // Nothing in a file's name says that one of these runs it.
        Flavor::Tape | Flavor::NodeScript | Flavor::ClaudePlugin => p.matches_config(f, rel),
        Flavor::Wdio => {
            p.matches_config(f, rel)
                || (p.globs_of(f).is_empty()
                    && (name_has(n, &[".e2e."]) || r.starts_with("test/specs/") || r.starts_with("tests/specs/") || r.starts_with("specs/") || r.starts_with("e2e/") || r.starts_with("test/e2e/")))
        }
    }
}

/// The one runner that owns `rel`, or `None` when no configured runner treats it as a test.
/// Only called when a new-style runner is configured in the directory; otherwise `Js` keeps its
/// original Jest/Vitest/Playwright rules.
pub fn owner(p: &Peers, root: &str, rel: &str, src: &str, in_e2e: bool, test_globs: &[String]) -> Option<Flavor> {
    if !script_ext(rel) {
        return None;
    }
    // 1. The source says which runner it is written for.
    if let Some(s) = source_signal(src) {
        let qualified = match s {
            // Cypress helpers (`cypress/support`) call `cy.` too: only spec-shaped files are tests.
            Flavor::Cypress => candidate(p, s, root, rel, in_e2e, test_globs),
            Flavor::Jest | Flavor::Vitest | Flavor::Mocha => candidate(p, s, root, rel, in_e2e, test_globs),
            _ => true,
        };
        if p.has(s) && qualified {
            return Some(s);
        }
    }
    // 2. Files the runner's own config names.
    for f in [Flavor::Cypress, Flavor::Wdio, Flavor::Tape, Flavor::Mocha, Flavor::NodeTest, Flavor::Bun, Flavor::Deno] {
        if p.has(f) && p.matches_config(f, rel) && !p.excluded(f, rel) {
            return Some(f);
        }
    }
    // 3. Name and place, most specific runner first. A Jest `testRegex` match is the last resort: a file in
    // another runner's default folder (Mocha's `test/`) stays that runner's. Jest still runs it (`Js::extract`).
    let globs: Vec<String> = test_globs.iter().filter(|g| !g.starts_with(RE_PREFIX)).cloned().collect();
    [Flavor::Cypress, Flavor::Wdio, Flavor::Playwright, Flavor::Jest, Flavor::Vitest, Flavor::Bun, Flavor::Deno, Flavor::Mocha, Flavor::NodeTest]
        .into_iter()
        .find(|f| p.has(*f) && candidate(p, *f, root, rel, in_e2e, &globs))
        .or_else(|| (p.has(Flavor::Jest) && candidate(p, Flavor::Jest, root, rel, in_e2e, test_globs)).then_some(Flavor::Jest))
}

/// Is `rel` written for `node:test`, Bun or Deno, and does one of those run it here? Playwright's default file
/// names match such a file too, but it finds no tests in it ("No tests found", exit 1). Only a file that declares
/// every test with the other runner's functions counts: one that also declares tests with something else
/// (`@playwright/test`, a fixtures module) stays Playwright's.
pub fn runs_outside_playwright(p: &Peers, rel: &str, src: &str) -> bool {
    let Some(module) = source_signal(src).filter(|f| p.has(*f) && script_ext(rel)).and_then(|f| match f {
        Flavor::NodeTest => Some("node:test"),
        Flavor::Bun => Some("bun:test"),
        Flavor::Deno => Some("Deno"),
        _ => None,
    }) else {
        return false;
    };
    let declared = trimtest_graph::Lang::from_path(rel).and_then(|l| trimtest_graph::js_test_modules(l, src));
    declared.is_some_and(|d| !d.is_empty() && d.iter().all(|m| m == module))
}

/// Does every file that this Playwright config matches belong to another runner? Then `playwright test` has nothing
/// to run. False when no file matches: the config may have been misread.
pub fn playwright_has_no_specs(p: &Peers, rules: &crate::jsdiscovery::PwRules, root: &Path, dir: &str) -> bool {
    if !rules.readable || ![Flavor::NodeTest, Flavor::Bun, Flavor::Deno].iter().any(|f| p.has(*f)) {
        return false;
    }
    let walker = ignore::WalkBuilder::new(root.join(dir)).hidden(false).require_git(false).filter_entry(|e| !trimtest_core::select::skip_entry(e)).build();
    let mut matched = false;
    for e in walker.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_file())) {
        let rel = e.path().strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        if !rules.matches(&rel) {
            continue;
        }
        if !std::fs::read_to_string(e.path()).is_ok_and(|src| runs_outside_playwright(p, &rel, &src)) {
            return false;
        }
        matched = true;
    }
    matched
}

// ---- config reading -------------------------------------------------------------------------------

fn read_text(root: &Path, dir: &str, name: &str) -> String {
    std::fs::read_to_string(root.join(join(dir, name))).unwrap_or_default()
}

/// Every quoted string of `s`, or the bare comma/space separated words when it has no quotes.
fn literals(s: &str) -> Vec<String> {
    let q = regex::Regex::new(r#"['"`]([^'"`]+)['"`]"#).unwrap();
    let v: Vec<String> = q.captures_iter(s).map(|c| c[1].to_string()).collect();
    if !v.is_empty() {
        return v;
    }
    s.trim().trim_matches(|c| c == '[' || c == ']').split(|c: char| c == ',' || c.is_whitespace()).map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).collect()
}

/// Values of a config key in JS/JSON/YAML text: `key: [..]`, `key: 'x'`, `key: x`, or a YAML `- x` list.
fn config_values(text: &str, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let inline = regex::Regex::new(&format!(r#"(?m)["']?\b{key}["']?\s*[:=]\s*(\[[^\]]*\]|['"`][^'"`\n]+['"`]|[^\s\[\]{{}}'"`#,][^\n#,]*)"#)).unwrap();
    for c in inline.captures_iter(text) {
        out.extend(literals(&c[1]));
    }
    let list = regex::Regex::new(&format!(r"(?m)^\s*{key}\s*:\s*\n((?:\s*-\s*[^\n]+\n?)+)")).unwrap();
    for c in list.captures_iter(text) {
        for l in c[1].lines() {
            out.extend(literals(l.trim().trim_start_matches('-').trim()));
        }
    }
    out
}

/// The text inside the `{ ... }` that follows `key:` (brace-balanced, strings not considered).
fn block_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let re = regex::Regex::new(&format!(r"\b{key}\s*:\s*\{{")).ok()?;
    let start = re.find(text)?.end();
    let mut depth = 1;
    for (i, c) in text[start..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..start + i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// A config glob or path -> a repo-relative glob. A bare directory (`test`) becomes `test/**`.
fn to_glob(dir: &str, g: &str) -> Option<String> {
    let g = g.trim().trim_start_matches("<rootDir>/");
    if g.is_empty() || g.starts_with('!') || g.starts_with('-') || g.contains("://") {
        return None;
    }
    let bare = !g.contains(['*', '?', '{', '[']) && ext(g).is_empty();
    let p = normalize(&join(dir, g.trim_start_matches("./")))?;
    Some(if bare { format!("{}/**", p.trim_end_matches('/')) } else { p })
}

/// Split a command at whitespace outside quotes, dropping the quotes.
pub fn shell_words(s: &str) -> Vec<String> {
    // `None` between words, so that a quoted empty argument (`''`) is still one.
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None);
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.get_or_insert_with(String::new).push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            None if c.is_whitespace() => words.extend(word.take()),
            None => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    words
}

/// Words of the commands of a script that follow `tool`, flags skipped. `value_flags` take an argument.
fn script_paths(scripts: &[String], tool: &regex::Regex, value_flags: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for s in scripts {
        for seg in s.split(['&', ';', '|']) {
            let Some(m) = tool.find(seg) else { continue };
            let mut skip = false;
            for w in shell_words(&seg[m.end()..]) {
                let w = w.as_str();
                if skip {
                    skip = false;
                } else if w.contains(['>', '<']) {
                    // A shell redirection, not an argument; `>` alone takes the next word as its file.
                    skip = w.ends_with(['>', '<']);
                } else if value_flags.contains(&w) {
                    skip = true;
                } else if w.starts_with('-') || w.starts_with('$') || w.is_empty() {
                } else {
                    out.push(w.to_string());
                }
            }
        }
    }
    out
}

fn package_scripts(pkg: &serde_json::Value) -> Vec<String> {
    pkg["scripts"].as_object().map(|o| o.values().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// The first `.mocharc*` text plus package.json's `mocha` key.
fn mocha_text(root: &Path, dir: &str, names: &[String], pkg: &serde_json::Value) -> String {
    let mut t = String::new();
    for n in names.iter().filter(|n| n.starts_with(".mocharc.")) {
        let text = read_text(root, dir, n);
        // `/**/` inside a YAML glob is not a comment.
        t.push_str(&if n.ends_with("json") || n.ends_with("jsonc") { strip_jsonc(&text) } else { text });
        t.push('\n');
    }
    if pkg["mocha"].is_object() {
        t.push_str(&pkg["mocha"].to_string());
    }
    t
}

/// Setup files Mocha loads before every spec: `require` (relative paths only) and `file`.
pub fn mocha_setup(root: &Path, dir: &str, names: &[String], pkg: &serde_json::Value, scripts: &[String]) -> Vec<String> {
    let t = mocha_text(root, dir, names, pkg);
    let mut out = Vec::new();
    for key in ["require", "file", "import"] {
        for v in config_values(&t, key) {
            if v.starts_with('.') {
                out.extend(normalize(&join(dir, &v)));
            }
        }
    }
    let flag = regex::Regex::new(r"(?:--require|-r|--file|--import)[= ]\s*(\S+)").unwrap();
    for s in scripts.iter().filter(|s| s.contains("mocha")) {
        for c in flag.captures_iter(s) {
            let v = c[1].trim_matches(|c| c == '\'' || c == '"');
            if v.starts_with('.') {
                out.extend(normalize(&join(dir, v)));
            }
        }
    }
    out
}

/// Files Node preloads for `node --test` scripts (`--require`, `--import`).
pub fn node_setup(dir: &str, scripts: &[String]) -> Vec<String> {
    let flag = regex::Regex::new(r"(?:--require|-r|--import)[= ]\s*(\S+)").unwrap();
    let mut out = Vec::new();
    for s in scripts.iter().filter(|s| s.contains("--test")) {
        for c in flag.captures_iter(s) {
            let v = c[1].trim_matches(|c| c == '\'' || c == '"');
            if v.starts_with('.') {
                out.extend(normalize(&join(dir, v)));
            }
        }
    }
    out
}

/// `[test] preload = [..]` of bunfig.toml (relative files only).
pub fn bun_setup(root: &Path, dir: &str) -> Vec<String> {
    let t = read_text(root, dir, "bunfig.toml");
    let mut out = Vec::new();
    for v in config_values(&t, "preload") {
        if v.starts_with('.') {
            out.extend(normalize(&join(dir, &v)));
        }
    }
    out
}

/// `deno.json(c)`: the `imports` map as (prefix, directories) aliases and the exact-file entries.
type DenoImports = (Vec<(String, Vec<String>)>, Vec<(String, String)>);
pub fn deno_imports(root: &Path, dir: &str, names: &[String]) -> DenoImports {
    let mut aliases = Vec::new();
    let mut exact = Vec::new();
    let mut maps: Vec<serde_json::Value> = Vec::new();
    for n in names.iter().filter(|n| matches!(n.as_str(), "deno.json" | "deno.jsonc")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(&read_text(root, dir, n))) {
            if let Some(f) = v["importMap"].as_str() {
                if let Ok(m) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(&read_text(root, dir, f))) {
                    maps.push(m);
                }
            }
            maps.push(v);
        }
    }
    for n in names.iter().filter(|n| n.starts_with("import_map.")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(&read_text(root, dir, n))) {
            maps.push(v);
        }
    }
    for v in maps {
        let Some(o) = v["imports"].as_object() else { continue };
        for (k, t) in o {
            let Some(t) = t.as_str().filter(|t| t.starts_with('.')) else { continue };
            let Some(target) = normalize(&join(dir, t)) else { continue };
            if k.ends_with('/') {
                aliases.push((k.clone(), vec![target]));
            } else {
                exact.push((k.clone(), target));
            }
        }
    }
    (aliases, exact)
}

/// Flags `deno test` needs (permissions, `--config`) from the project's `test` task.
fn deno_test_flags(root: &Path, dir: &str, names: &[String]) -> Vec<String> {
    for n in names.iter().filter(|n| matches!(n.as_str(), "deno.json" | "deno.jsonc")) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(&read_text(root, dir, n))) else { continue };
        let Some(task) = v["tasks"]["test"].as_str() else { continue };
        let Some(i) = task.find("deno test") else { continue };
        let mut out = Vec::new();
        for w in task[i + 9..].split_whitespace() {
            if w.starts_with("--allow-") || w == "-A" || w == "--allow-all" || w.starts_with("--unstable") || w == "--no-check" || w == "--no-prompt" || w.starts_with("--env") {
                out.push(w.to_string());
            }
        }
        return out;
    }
    Vec::new()
}

fn json_strings(v: &serde_json::Value) -> Vec<String> {
    match v {
        serde_json::Value::String(s) => vec![s.clone()],
        serde_json::Value::Array(a) => a.iter().flat_map(json_strings).collect(),
        _ => vec![],
    }
}

/// Bounded scan for sources that import `node:test` / `bun:test` (a project can use them with no config).
/// A directory in `packages` is a project of its own, which finds the runner of its files itself.
fn scan_imports(root: &Path, dir: &str, packages: &BTreeSet<String>) -> (bool, bool) {
    let (mut node, mut bun) = (false, false);
    let nested: BTreeSet<std::path::PathBuf> = packages.iter().filter(|d| *d != dir).map(|d| root.join(d)).collect();
    let walker = ignore::WalkBuilder::new(root.join(dir))
        .hidden(false)
        .require_git(false)
        .max_depth(Some(8))
        .filter_entry(move |e| !trimtest_core::select::skip_entry(e) && (e.depth() == 0 || !nested.contains(e.path())))
        .build();
    let mut seen = 0usize;
    for e in walker.flatten() {
        if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let p = e.path();
        let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !script_ext(n) {
            continue;
        }
        seen += 1;
        if seen > 5000 {
            break;
        }
        if e.metadata().map(|m| m.len() > 512 * 1024).unwrap_or(true) {
            continue;
        }
        let Ok(t) = std::fs::read_to_string(p) else { continue };
        match source_signal(&t) {
            Some(Flavor::NodeTest) => node = true,
            Some(Flavor::Bun) => bun = true,
            _ => {}
        }
        if node && bun {
            break;
        }
    }
    (node, bun)
}

/// The Vitest runs of the package's `test` script: the config each names (`vitest run --config x.ts`), relative to the
/// package, or `None` for the project's own. Scripts that only others start are left out: those often need a database or
/// a browser.
pub fn vitest_runs(pkg: &serde_json::Value) -> BTreeSet<Option<String>> {
    let script = |name: &str| pkg["scripts"][name].as_str().map(String::from);
    let names: Vec<String> = pkg["scripts"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
    // `test:*` of `run-s`, where a star stops at a colon.
    let named = |w: &str| {
        let w = w.strip_prefix("npm:").unwrap_or(w);
        let pattern = w.replace(':', "/");
        names.iter().filter(|n| *n == w || w.contains('*') && trimtest_core::glob::matches(&pattern, &n.replace(':', "/"))).cloned().collect::<Vec<_>>()
    };
    let (mut seen, mut todo, mut out) = (BTreeSet::new(), Vec::from_iter(script("test")), BTreeSet::new());
    while let Some(text) = todo.pop() {
        if !seen.insert(text.clone()) {
            continue;
        }
        for words in commands(&text) {
            // What runs elsewhere is not this package's.
            if words.first().is_some_and(|w| w == "cd") {
                break;
            }
            let tool = |i: &usize| file_name(&words[*i]) == "vitest" || file_name(&words[*i]) == "vp" && words.get(i + 1).is_some_and(|w| w == "test");
            let runs = |w: &String| matches!(file_name(w), "npm" | "pnpm" | "yarn" | "bun" | "npm-run-all" | "run-s" | "run-p" | "concurrently" | "--run");
            // `npm run vitest` starts the script of that name.
            let script_named = |i: &usize| *i > 0 && (words[i - 1] == "run" || words[i - 1] == "--run") && !named(&words[*i]).is_empty();
            let Some(at) = (0..words.len()).find(|i| tool(i) && !script_named(i)) else {
                let elsewhere = words.iter().any(|w| matches!(w.as_str(), "--cwd" | "--prefix" | "--filter" | "-C" | "-F" | "-w" | "--workspace" | "workspace"));
                if words.iter().any(runs) && !elsewhere {
                    todo.extend(words.iter().flat_map(|w| named(w)).filter_map(|n| script(&n)));
                    // `concurrently "npm run a" "npm run b"`
                    todo.extend(words.iter().filter(|w| w.contains(' ')).cloned());
                }
                continue;
            };
            let args = &words[at + 1..];
            if args.iter().any(|a| ["--root", "-r", "--dir"].iter().any(|f| a == f || a.starts_with(&format!("{f}=")))) {
                continue;
            }
            let value = |(i, a): (usize, &String)| if a == "--config" || a == "-c" { args.get(i + 1).cloned() } else { a.strip_prefix("--config=").map(String::from) };
            match args.iter().enumerate().find_map(value) {
                None => out.extend([None]),
                Some(v) => out.extend(normalize(&v).filter(|v| !v.starts_with("..") && !v.starts_with('/')).map(Some)),
            }
        }
    }
    out
}

/// The words of each command of a script. A separator inside quotes belongs to a word.
fn commands(script: &str) -> Vec<Vec<String>> {
    let (mut parts, mut quote) = (vec![String::new()], None);
    for c in script.chars() {
        match quote {
            None if matches!(c, '&' | ';' | '|') => parts.push(String::new()),
            _ => {
                quote = if quote == Some(c) { None } else { quote.or(Some(c).filter(|c| matches!(c, '"' | '\''))) };
                parts.last_mut().unwrap().push(c);
            }
        }
    }
    parts.iter().map(|p| shell_words(p)).filter(|w| !w.is_empty()).collect()
}

/// Does a script of this package run its tests with Vite+ (`vp test`)?
pub fn runs_vite_plus(pkg: &serde_json::Value) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    package_scripts(pkg).iter().any(|s| crate::util::re(&RE, r"(?:^|[\s&;|])vp\s+test\b").is_match(s))
}

/// The scripts without each `bun test` that runs in another project (`bun test --cwd DIR`, `cd DIR && bun test`).
fn bun_scripts_run_here(dir: &str, scripts: &[String], packages: &BTreeSet<String>) -> Vec<String> {
    let elsewhere = |to: &str| normalize(&join(dir, to.trim_end_matches('/'))).is_some_and(|d| d != dir && packages.contains(&d));
    let mut out = Vec::new();
    for s in scripts {
        let mut moved = false;
        for seg in s.split(['&', ';', '|']) {
            let words = shell_words(seg);
            if words.first().is_some_and(|w| w == "cd") {
                moved = words.get(1).is_some_and(|to| elsewhere(to));
                continue;
            }
            let cwd = words.iter().enumerate().find_map(|(i, w)| w.strip_prefix("--cwd=").or_else(|| (w == "--cwd").then(|| words.get(i + 1).map(String::as_str)).flatten()));
            if !cwd.map_or(moved, elsewhere) {
                out.push(seg.to_string());
            }
        }
    }
    out
}

/// Detect the new-style runners of a directory. `names` are the file names in it; `deps` all dependencies;
/// `packages` every directory of the repository with a `package.json`.
pub fn detect(root: &Path, dir: &str, names: &[String], pkg: &serde_json::Value, deps: &[String], has_pkg: bool, packages: &BTreeSet<String>) -> Peers {
    let dep = |ns: &[&str]| deps.iter().any(|d| ns.contains(&d.as_str()));
    let has = |pats: &[&str]| names.iter().any(|n| pats.iter().any(|p| trimtest_core::glob::matches(p, n)));
    let scripts = package_scripts(pkg);
    let script = |re: &str| regex::Regex::new(re).unwrap().is_match(&scripts.join("\n"));
    let mut p = Peers::default();

    // Mocha
    let mocha_cfg = has(&[".mocharc.*"]) || pkg["mocha"].is_object();
    if has_pkg && (dep(&["mocha"]) || mocha_cfg || script(r"(?m)(?:^|[\s&;|])mocha\s")) || (!has_pkg && has(&[".mocharc.*"])) {
        p.flavors.push(Flavor::Mocha);
        let t = mocha_text(root, dir, names, pkg);
        let mut g: Vec<String> = config_values(&t, "spec").iter().filter_map(|v| to_glob(dir, v)).collect();
        let tool = regex::Regex::new(r"(?:^|[\s/])mocha\b").unwrap();
        g.extend(
            script_paths(
                &scripts,
                &tool,
                &[
                    "--require",
                    "-r",
                    "--reporter",
                    "-R",
                    "--timeout",
                    "-t",
                    "--config",
                    "--ui",
                    "-u",
                    "--file",
                    "--grep",
                    "-g",
                    "--extension",
                    "--ignore",
                    "--exclude",
                    "--slow",
                    "-s",
                    "--import",
                    "--node-option",
                    "--reporter-option",
                    "-O",
                    "--retries",
                    "--jobs",
                    "-j",
                    "--package",
                    "--sort",
                ],
            )
            .iter()
            .filter_map(|v| to_glob(dir, v)),
        );
        g.sort();
        g.dedup();
        if !g.is_empty() {
            p.globs.push((Flavor::Mocha, g));
        }
        p.mocha_ts = regex::Regex::new(r"ts-node|tsx\b|esbuild-register|@swc|babel-register|\.ts\b|typescript|\bts\b").unwrap().is_match(&format!("{t} {}", scripts.join(" ")));
    }

    // node:test and Bun: scripts or a source scan
    let (scan_node, scan_bun) = if has_pkg || has(&["bunfig.toml"]) { scan_imports(root, dir, packages) } else { (false, false) };
    // `node --test` with no paths, as opposed to `node --test some/glob`.
    let node_script = regex::Regex::new(r"\bnode\b[^&|;]*\s--test(?:\s|$|[<>])").unwrap();
    // Options of `node` that take the next word: their values are not test paths.
    const NODE_VALUES: &[&str] = &[
        "--require",
        "-r",
        "--import",
        "--loader",
        "--experimental-loader",
        "--env-file",
        "--conditions",
        "-C",
        "--test-name-pattern",
        "--test-skip-pattern",
        "--test-reporter",
        "--test-reporter-destination",
        "--test-concurrency",
        "--test-timeout",
        "--test-shard",
        "--test-global-setup",
        "--test-coverage-include",
        "--test-coverage-exclude",
        "--test-coverage-lines",
        "--test-coverage-branches",
        "--test-coverage-functions",
    ];
    p.node_default = scripts.iter().flat_map(|s| s.split(['&', ';', '|'])).filter(|s| node_script.is_match(s)).any(|s| {
        let tool = regex::Regex::new(r"\bnode\b").unwrap();
        script_paths(&[s.to_string()], &tool, NODE_VALUES).is_empty()
    });
    if has_pkg && (script(r"\bnode\b[^&|;\n]*--test\b") || scan_node) {
        p.flavors.push(Flavor::NodeTest);
        let tool = regex::Regex::new(r"--test\b").unwrap();
        let g: Vec<String> = script_paths(&scripts, &tool, NODE_VALUES).iter().filter_map(|v| to_glob(dir, v)).collect();
        if !g.is_empty() {
            p.globs.push((Flavor::NodeTest, g));
        }
    }
    let bun_test = regex::Regex::new(r"\bbun\s+test\b").unwrap();
    let bun_scripts = bun_scripts_run_here(dir, &scripts, packages);
    if has(&["bunfig.toml"]) || dep(&["@types/bun", "bun-types"]) || bun_scripts.iter().any(|s| bun_test.is_match(s)) || scan_bun {
        p.flavors.push(Flavor::Bun);
        let g: Vec<String> = script_paths(&bun_scripts, &bun_test, &["--preload", "--timeout", "--rerun-each", "--bail", "-t", "--test-name-pattern", "--coverage-reporter", "--coverage-dir"])
            .iter()
            .filter(|v| v.contains('/') || v.contains('*'))
            .filter_map(|v| to_glob(dir, v))
            .collect();
        if !g.is_empty() {
            p.globs.push((Flavor::Bun, g));
        }
    }

    // Deno
    if has(&["deno.json", "deno.jsonc"]) {
        p.flavors.push(Flavor::Deno);
        p.deno_flags = deno_test_flags(root, dir, names);
        let mut inc = Vec::new();
        let mut exc = Vec::new();
        for n in names.iter().filter(|n| matches!(n.as_str(), "deno.json" | "deno.jsonc")) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(&read_text(root, dir, n))) {
                inc.extend(json_strings(&v["test"]["include"]).iter().filter_map(|g| to_glob(dir, g)));
                exc.extend(json_strings(&v["test"]["exclude"]).iter().chain(json_strings(&v["exclude"]).iter()).filter_map(|g| to_glob(dir, g)));
            }
        }
        if !inc.is_empty() {
            p.globs.push((Flavor::Deno, inc));
        }
        if !exc.is_empty() {
            p.excludes.push((Flavor::Deno, exc));
        }
    }

    // Cypress
    if has_pkg && (dep(&["cypress"]) || has(&["cypress.config.*", "cypress.json"])) || (!has_pkg && has(&["cypress.config.*"])) {
        p.flavors.push(Flavor::Cypress);
        let text: String = names.iter().filter(|n| n.starts_with("cypress.config.")).map(|n| read_text(root, dir, n)).collect::<Vec<_>>().join("\n");
        let comp: Vec<String> = block_after(&text, "component").map(|b| config_values(b, "specPattern")).unwrap_or_default().iter().filter_map(|v| to_glob(dir, v)).collect();
        let all: Vec<String> = config_values(&text, "specPattern").iter().filter_map(|v| to_glob(dir, v)).collect();
        let mut g: Vec<String> = all.into_iter().filter(|x| !comp.contains(x)).collect();
        g.extend(comp.iter().cloned());
        g.sort();
        g.dedup();
        if !g.is_empty() {
            p.globs.push((Flavor::Cypress, g));
        }
        p.cy_component = comp;
    }

    // WebdriverIO
    if has_pkg && (dep(&["@wdio/cli"]) || has(&["wdio.conf.*", "wdio.*.conf.*"])) {
        p.flavors.push(Flavor::Wdio);
        let conf = names.iter().find(|n| trimtest_core::glob::matches("wdio.conf.*", n)).or_else(|| names.iter().find(|n| trimtest_core::glob::matches("wdio.*.conf.*", n)));
        p.wdio_conf = conf.cloned().unwrap_or_else(|| "wdio.conf.js".into());
        let text = conf.map(|n| read_text(root, dir, n)).unwrap_or_default();
        let g: Vec<String> = config_values(&text, "specs").iter().filter_map(|v| to_glob(dir, v)).collect();
        if g.is_empty() {
            p.wdio_guess = true;
        } else {
            p.globs.push((Flavor::Wdio, g));
        }
    }

    // tape runs only what its command names, so there is nothing to find without one.
    let tape = regex::Regex::new(r"(?:^|[\s/])(babel-tape-runner|tape)\s").unwrap();
    const TAPE_VALUES: &[&str] = &["-r", "--require", "-i", "--ignore"];
    if let Some((tool, segment)) = scripts.iter().flat_map(|s| s.split(['&', ';', '|'])).find_map(|s| tape.captures(s).map(|c| (c[1].to_string(), s.to_string()))) {
        let g: Vec<String> = script_paths(&scripts, &tape, TAPE_VALUES).iter().filter_map(|v| to_glob(dir, v)).collect();
        if has_pkg && !g.is_empty() {
            p.flavors.push(Flavor::Tape);
            p.globs.push((Flavor::Tape, g));
            let words = shell_words(&segment);
            let loads = words.windows(2).filter(|w| matches!(w[0].as_str(), "-r" | "--require")).flat_map(|w| w.to_vec());
            p.tape = std::iter::once(tool).chain(loads).collect();
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(d: &Path, rel: &str, c: &str) {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, c).unwrap();
    }

    fn names(d: &Path) -> Vec<String> {
        std::fs::read_dir(d).unwrap().flatten().filter(|e| e.path().is_file()).map(|e| e.file_name().to_string_lossy().to_string()).collect()
    }

    fn peers(d: &Path) -> Peers {
        let pkg: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join("package.json")).unwrap_or_default()).unwrap_or_default();
        let mut deps = Vec::new();
        for k in ["dependencies", "devDependencies"] {
            if let Some(o) = pkg[k].as_object() {
                deps.extend(o.keys().cloned());
            }
        }
        detect(d, "", &names(d), &pkg, &deps, d.join("package.json").exists(), &BTreeSet::new())
    }

    #[test]
    fn mocha_detected_from_mocharc_without_dep() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "package.json", "{}");
        write(d.path(), ".mocharc.yml", "spec:\n  - spec/**/*.js\nrequire: ./spec/setup.js\n");
        let p = peers(d.path());
        assert_eq!(p.flavors, vec![Flavor::Mocha]);
        assert_eq!(p.globs_of(Flavor::Mocha), ["spec/**/*.js"]);
        assert_eq!(mocha_setup(d.path(), "", &names(d.path()), &serde_json::json!({}), &[]), ["spec/setup.js"]);
    }

    #[test]
    fn mocha_spec_globs_come_from_scripts_without_config() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "package.json", r#"{"scripts":{"test":"mocha --require ./hook.js --timeout 5000 'lib/**/*.spec.js' && echo done"}}"#);
        let p = peers(d.path());
        assert!(p.has(Flavor::Mocha));
        assert_eq!(p.globs_of(Flavor::Mocha), ["lib/**/*.spec.js"]);
    }

    #[test]
    fn node_test_detected_from_script_or_from_a_source_importing_it() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "package.json", r#"{"scripts":{"test":"node --test test/"}}"#);
        let p = peers(d.path());
        assert!(p.has(Flavor::NodeTest) && p.globs_of(Flavor::NodeTest) == ["test/**"], "{p:?}");
        let e = tempfile::tempdir().unwrap();
        write(e.path(), "package.json", "{}");
        assert!(!peers(e.path()).has(Flavor::NodeTest));
        write(e.path(), "src/a.test.js", "const test = require('node:test');\n");
        assert!(peers(e.path()).has(Flavor::NodeTest));
    }

    #[test]
    fn node_test_owned_only_when_source_imports_node_test() {
        let p = Peers { flavors: vec![Flavor::Jest, Flavor::NodeTest], ..Default::default() };
        let node = "import test from 'node:test';\ntest('x', () => {});\n";
        let jest = "describe('x', () => { it('y', () => {}); });\n";
        // Both files look like tests by name; the import decides.
        assert_eq!(owner(&p, "", "src/a.test.js", node, false, &[]), Some(Flavor::NodeTest));
        assert_eq!(owner(&p, "", "src/b.test.js", jest, false, &[]), Some(Flavor::Jest));
        // A node:test file in a place Jest would never look is still a test.
        assert_eq!(owner(&p, "", "scripts/check.js", node, false, &[]), Some(Flavor::NodeTest));
        // Not a test at all.
        assert_eq!(owner(&p, "", "src/util.js", "export const x = 1;\n", false, &[]), None);
    }

    #[test]
    fn two_runners_never_claim_one_file() {
        let p = Peers { flavors: vec![Flavor::Jest, Flavor::Vitest, Flavor::Bun, Flavor::Mocha, Flavor::NodeTest, Flavor::Cypress], ..Default::default() };
        for (rel, src) in [
            ("a.test.ts", "import { test } from 'bun:test';"),
            ("test/b.js", "const test = require('node:test');"),
            ("test/c.js", "describe('x', () => {});"),
            ("c.test.ts", "import { it } from 'vitest';"),
            ("d.spec.ts", "describe('x', () => {});"),
            ("cypress/e2e/e.cy.ts", "cy.visit('/');"),
        ] {
            let owners: Vec<Flavor> = p.flavors.iter().copied().filter(|f| owner(&p, "", rel, src, false, &[]) == Some(*f)).collect();
            assert_eq!(owners.len(), 1, "{rel}: {owners:?}");
        }
        assert_eq!(owner(&p, "", "a.test.ts", "import { test } from 'bun:test';", false, &[]), Some(Flavor::Bun));
        assert_eq!(owner(&p, "", "c.test.ts", "import { it } from 'vitest';", false, &[]), Some(Flavor::Vitest));
        assert_eq!(owner(&p, "", "cypress/e2e/e.cy.ts", "cy.visit('/');", false, &[]), Some(Flavor::Cypress));
    }

    #[test]
    fn jest_test_regex_claims_file_when_another_runner_is_configured() {
        // Jest's `testRegex` is a regex, not a glob: `tests/a.unit.js` is Jest's test. `test/a.unit.js` sits in
        // Mocha's default folder, which Mocha selected before any regex existed, so Mocha keeps it (Jest still
        // runs it through its own regex rule in `Js::extract`).
        let p = Peers { flavors: vec![Flavor::Jest, Flavor::Mocha], ..Default::default() };
        let src = "test('x', () => {});\n";
        let globs = ["re:/tests?/.*\\.unit\\.js$".to_string()];
        assert_eq!(owner(&p, "", "tests/a.unit.js", src, false, &globs), Some(Flavor::Jest));
        assert_eq!(owner(&p, "", "test/a.unit.js", src, false, &globs), Some(Flavor::Mocha));
    }

    #[test]
    fn cypress_support_files_are_not_tests() {
        let p = Peers { flavors: vec![Flavor::Cypress], ..Default::default() };
        assert_eq!(owner(&p, "", "cypress/support/commands.ts", "Cypress.Commands.add('x', () => cy.get('a'));", false, &[]), None);
        assert_eq!(owner(&p, "", "cypress/fixtures/x.ts", "export const a = 1;", false, &[]), None);
        assert_eq!(owner(&p, "", "cypress/e2e/login.cy.ts", "it('x', () => cy.visit('/'));", false, &[]), Some(Flavor::Cypress));
    }

    #[test]
    fn config_globs_decide_between_runners() {
        // mocha's `spec` names the file, so a `.spec.js` goes to Mocha even though Jest also matches by name.
        let p = Peers { flavors: vec![Flavor::Jest, Flavor::Mocha], globs: vec![(Flavor::Mocha, vec!["lib/**/*.spec.js".into()])], ..Default::default() };
        assert_eq!(owner(&p, "", "lib/a/x.spec.js", "describe('x', () => {});", false, &[]), Some(Flavor::Mocha));
        assert_eq!(owner(&p, "", "src/y.spec.js", "describe('x', () => {});", false, &[]), Some(Flavor::Jest));
    }

    #[test]
    fn deno_project_detected_with_imports_flags_and_excludes() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "deno.jsonc", "{\n // c\n \"tasks\": {\"test\": \"deno test --allow-read --allow-net -q\"},\n \"imports\": {\"@/\": \"./src/\", \"lib\": \"./lib/mod.ts\", \"std\": \"jsr:@std/assert@1\"},\n \"test\": {\"exclude\": [\"vendor/\"]}\n}\n");
        let p = peers(d.path());
        assert_eq!(p.flavors, vec![Flavor::Deno]);
        assert_eq!(p.deno_flags, ["--allow-read", "--allow-net"]);
        let (al, ex) = deno_imports(d.path(), "", &names(d.path()));
        assert_eq!(al, vec![("@/".to_string(), vec!["src".to_string()])]);
        assert_eq!(ex, vec![("lib".to_string(), "lib/mod.ts".to_string())]);
        assert_eq!(owner(&p, "", "src/a_test.ts", "Deno.test('x', () => {});", false, &[]), Some(Flavor::Deno));
        assert_eq!(owner(&p, "", "src/helper.ts", "export const x = 1;", false, &[]), None);
    }

    #[test]
    fn bun_detected_from_bunfig_types_or_script() {
        for pkg in [r#"{"devDependencies":{"@types/bun":"1"}}"#, r#"{"scripts":{"test":"bun test"}}"#] {
            let d = tempfile::tempdir().unwrap();
            write(d.path(), "package.json", pkg);
            assert!(peers(d.path()).has(Flavor::Bun), "{pkg}");
        }
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "package.json", "{}");
        write(d.path(), "bunfig.toml", "[test]\npreload = [\"./setup.ts\"]\n");
        assert!(peers(d.path()).has(Flavor::Bun));
        assert_eq!(bun_setup(d.path(), ""), ["setup.ts"]);
    }

    #[test]
    fn wdio_and_cypress_config_literals() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "package.json", r#"{"devDependencies":{"@wdio/cli":"9","cypress":"13"}}"#);
        write(d.path(), "wdio.conf.ts", "export const config = { specs: ['./test/specs/**/*.ts'], runner: 'local' };\n");
        write(d.path(), "cypress.config.ts", "export default defineConfig({ e2e: { specPattern: 'cy/e2e/**/*.cy.ts' }, component: { specPattern: 'src/**/*.cy.tsx' } });\n");
        let p = peers(d.path());
        assert_eq!(p.wdio_conf, "wdio.conf.ts");
        assert_eq!(p.globs_of(Flavor::Wdio), ["test/specs/**/*.ts"]);
        assert!(!p.wdio_guess);
        assert_eq!(p.globs_of(Flavor::Cypress), ["cy/e2e/**/*.cy.ts", "src/**/*.cy.tsx"]);
        assert_eq!(p.cy_component, ["src/**/*.cy.tsx"]);
    }

    #[test]
    fn dynamic_loads_are_recognised() {
        assert!(has_dynamic_load("const m = require(name);"));
        assert!(has_dynamic_load("await import(path)"));
        assert!(!has_dynamic_load("const m = require('./a'); await import(\"./b.js\");"));
        // a literal glued to a variable, or a template literal with a substitution, is still computed
        assert!(has_dynamic_load("require('../src/' + n)"));
        assert!(has_dynamic_load("await import(\"./x/\" + n + '.js')"));
        assert!(has_dynamic_load("require(`../src/${n}`)"));
        assert!(has_dynamic_load("import(`./${n}`)"));
        assert!(!has_dynamic_load("require(`./fixed`); require('./a' )"));
        // mocking and `*Actual` helpers load by path too; `require.context` always loads a whole directory
        assert!(has_dynamic_load("jest.requireActual('../src/' + n)"));
        assert!(has_dynamic_load("jest.mock(path.join(dir, 'a'))"));
        assert!(has_dynamic_load("vi.importActual(name)"));
        assert!(has_dynamic_load("vi.mock(`../${n}`)"));
        assert!(has_dynamic_load("require.context('./src', true, /\\.js$/)"));
        assert!(!has_dynamic_load("jest.mock('./a'); vi.mock(\"./b\"); jest.requireActual('./c');"));
    }

    #[test]
    fn glob_escape_neutralises_metacharacters() {
        assert_eq!(glob_escape("e2e/[id]/a (1).cy.ts"), "e2e/[[]id?/a [(]1[)].cy.ts");
        assert_eq!(glob_escape("a,b.cy.ts"), "a?b.cy.ts");
        assert_eq!(glob_escape("plain/a.cy.ts"), "plain/a.cy.ts");
        assert_eq!(safe_arg("-x.js"), "./-x.js");
        assert_eq!(dot_slash("src/a.test.ts"), "./src/a.test.ts");
    }
}
