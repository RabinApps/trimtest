use crate::jsconfig::{compile_js_regex, WsPkg, RE_PREFIX, UNREADABLE, UNREADABLE_TESTS};
use crate::util::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use trimtest_core::{hash_str, Adapter, Command, CoverageRun, Covered, EnvVars, Extracted, FuncNames, Index, Unit};
use trimtest_graph::{js_has_decorator, js_imports, js_module_functions, js_package_use, js_units, token_stream, Lang};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flavor {
    Jest,
    Vitest,
    Playwright,
    Mocha,
    NodeTest,
    Bun,
    Deno,
    Cypress,
    Wdio,
    Tape,
    /// A test file run as a plain program: `node tests/a.test.js`.
    NodeScript,
    /// The tests of a Claude Code plugin: `claude plugin test <dir>`.
    ClaudePlugin,
}

pub struct Js {
    pub root: String,
    /// Absolute path of the project directory: Node runs a dash-named root test by its absolute path.
    pub abs: PathBuf,
    pub flavor: Flavor,
    /// Directories (repo-relative) holding Playwright specs. Unit runners skip these.
    pub e2e_dirs: Vec<String>,
    /// Path aliases (tsconfig `paths`, Vite `resolve.alias`, Jest `moduleNameMapper`/`modulePaths`), see
    /// [`crate::jsconfig::bundler_aliases`]: (prefix, replacement dirs) with the trailing `*` removed. A
    /// `re:` prefix is a regex and its targets expand `$n` captures; an [`UNREADABLE`] target marks an
    /// alias that cannot be read.
    pub aliases: Vec<(String, Vec<String>)>,
    /// Both Jest and Vitest are configured here: each test file belongs to exactly one of them.
    pub peer_unit_runner: bool,
    /// Readable Playwright configs of this directory: unit runners leave exactly the files they match.
    pub e2e_rules: Vec<crate::jsdiscovery::PwRules>,
    /// Launcher prefix (`pnpm exec`, `yarn`, `bunx`); empty = `npx`.
    pub prefix: Vec<String>,
    /// tsconfig `baseUrl` (repo-relative): bare specifiers are also tried against it.
    pub base_url: Option<String>,
    /// Workspace packages (`@org/shared` -> packages/shared).
    pub workspace: Vec<WsPkg>,
    /// Workspace member directories outside this project that it can import from; their sources
    /// are part of the graph (never their tests).
    pub extra_dirs: Vec<String>,
    /// Single files outside this project and its workspace that it imports, see [`crate::jsreach::outside_files`].
    pub outside: BTreeSet<String>,
    /// Extra test-file globs from jest/vitest config.
    pub test_globs: Vec<String>,
    /// Setup files every test loads (a change there affects every test).
    pub setup_files: Vec<String>,
    /// Every runner configured in this directory (new-style runners decide ownership per source).
    pub peers: crate::jsrunners::Peers,
    /// Specifiers that name one file, from Deno `imports` and a Wrangler config: (specifier, repo-relative file).
    pub exact_imports: Vec<(String, String)>,
    /// Is `[playwright] by_function` set? Then Playwright files are split into functions too.
    pub by_function: bool,
}

/// Does this test source use Vitest (imports it, or uses the `vi` global)?
fn uses_vitest(src: &str) -> bool {
    ["vitest", "vite-plus/test"].iter().any(|m| [format!("from '{m}'"), format!("from \"{m}\""), format!("require('{m}')"), format!("require(\"{m}\")")].iter().any(|t| src.contains(t)))
        || src.contains("vi.fn(")
        || src.contains("vi.mock(")
        || src.contains("vi.spyOn(")
}

pub(crate) const EXTS: &[&str] = &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"];
/// Single-file components and assets that scripts import: tracked so a change reaches importers.
pub(crate) const OTHER_EXTS: &[&str] = &["vue", "svelte", "astro", "json", "css", "scss", "sass", "less", "graphql", "gql"];

pub(crate) fn tracked(rel: &str) -> bool {
    let e = ext(rel);
    (EXTS.contains(&e) || OTHER_EXTS.contains(&e)) && !matches!(file_name(rel), "package-lock.json" | "npm-shrinkwrap.json")
}

/// Imports of a non-script file: `<script>` blocks of components, `@import` in stylesheets.
pub(crate) fn other_imports(rel: &str, src: &str) -> Vec<String> {
    static SCRIPT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static CSS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let script = SCRIPT.get_or_init(|| regex::Regex::new(r#"(?:\bfrom\s*|\bimport\s*\(?\s*|\brequire\(\s*)['"]([^'"]+)['"]"#).unwrap());
    let css = CSS.get_or_init(|| regex::Regex::new(r#"@(?:import|use|forward)\s+(?:url\()?['"]([^'"]+)['"]"#).unwrap());
    let re = match ext(rel) {
        "vue" | "svelte" | "astro" => script,
        "css" | "scss" | "sass" | "less" => css,
        _ => return vec![],
    };
    re.captures_iter(src).map(|c| c[1].to_string()).collect()
}

/// Synthetic import: this test loads code through a computed path and depends on every project file.
const ANY: &str = trimtest_core::adapter::ANY_SPEC;
use trimtest_core::adapter::SERVER_SPEC;

fn is_test_candidate(rel: &str, flavor: Flavor) -> bool {
    let n = file_name(rel);
    let suffix = n.contains(".test.") || n.contains(".spec.");
    // Jest also runs every file under __tests__; Vitest and Playwright only match by name.
    suffix || (flavor == Flavor::Jest && (rel.contains("/__tests__/") || rel.starts_with("__tests__/")))
}

/// Does a `test_globs` entry (a glob, or a `re:` regex from Jest `testRegex`) name this repo-relative path?
/// Jest matches `testRegex` against the absolute path `abs` when it is known; the repo-relative path and `/` +
/// it are tried too, so that a pattern which is only anchored one way still matches (never fewer runs).
pub(crate) fn test_glob_matches(g: &str, rel: &str, abs: Option<&str>) -> bool {
    match g.strip_prefix(RE_PREFIX) {
        Some(src) => compile_js_regex(src).is_some_and(|re| re.is_match(rel) || re.is_match(&format!("/{rel}")) || abs.is_some_and(|a| re.is_match(a))),
        None => trimtest_core::glob::matches(g, rel),
    }
}

/// `$1` style captures of a Jest mapper target, expanded from the regex match.
fn expand_captures(target: &str, caps: &regex::Captures) -> String {
    static DOLLAR: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let dollar = DOLLAR.get_or_init(|| regex::Regex::new(r"\$(\d+)").unwrap());
    dollar.replace_all(target, |c: &regex::Captures| caps.get(c[1].parse().unwrap_or(0)).map_or(String::new(), |m| m.as_str().to_string())).into_owned()
}

/// Does an alias that could not be read cover this import? Regex aliases match by their pattern; plain
/// prefixes cover bare specifiers only. Synthetic specifiers (`trimtest:...`) are never covered.
fn covered_by_unreadable_alias(aliases: &[(String, Vec<String>)], spec: &str) -> bool {
    if spec.starts_with("trimtest:") {
        return false;
    }
    let bare = !spec.starts_with('.') && !spec.starts_with('/');
    aliases.iter().any(|(prefix, dirs)| {
        if !dirs.iter().any(|d| d == UNREADABLE) {
            return false;
        }
        match prefix.strip_prefix(RE_PREFIX) {
            Some(src) => compile_js_regex(src).is_some_and(|re| re.is_match(spec)),
            None => bare && spec.starts_with(prefix.as_str()),
        }
    })
}

/// Backslash-escape regex metacharacters.
fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl Js {
    /// Does any vitest/vite config of this project contain `needle`?
    fn config_mentions(&self, abs_root: &Path, needle: &str) -> bool {
        let dir = abs_root.join(&self.root);
        let Ok(rd) = std::fs::read_dir(dir) else { return false };
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            (n.starts_with("vitest.config.") || n.starts_with("vite.config.") || n.starts_with("vitest.workspace.")) && std::fs::read_to_string(e.path()).map(|t| t.contains(needle)).unwrap_or(false)
        }) || self.other_configs_mention(abs_root, needle)
    }

    /// Does a config that this project's Vitest config refers to or imports contain `needle`?
    fn other_configs_mention(&self, abs_root: &Path, needle: &str) -> bool {
        self.flavor == Flavor::Vitest && self.peers.vitest.as_ref().is_some_and(|v| v.mentions(abs_root, needle))
    }

    /// Does this runner type-check the TypeScript it loads (ts-jest, Vitest `typecheck`)? Then a type error in a file
    /// the test never executes still fails it.
    fn typechecks(&self, abs_root: &Path) -> bool {
        let dir = abs_root.join(&self.root);
        let Ok(rd) = std::fs::read_dir(&dir) else { return false };
        let needle = match self.flavor {
            Flavor::Jest => "ts-jest",
            Flavor::Vitest => "typecheck",
            _ => return false,
        };
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            (n == "package.json" || n.starts_with("jest.config.") || n.starts_with("vitest.config.") || n.starts_with("vite.config.") || n.starts_with("vitest.workspace."))
                && std::fs::read_to_string(e.path()).map(|t| t.contains(needle)).unwrap_or(false)
        }) || self.other_configs_mention(abs_root, needle)
    }

    /// Does Vitest only remove the types of this project's TypeScript? Not when it type-checks, when a plugin sees the
    /// source (Vue compiles `defineProps<Props>()` from the type), or when decorators keep type
    /// metadata. The option for that does nothing in a project without decorators.
    fn only_strips_types(&self, sources: &BTreeMap<String, String>) -> bool {
        self.repo_root().is_some_and(|root| !self.typechecks(root)) && self.runs_without_types(sources)
    }

    fn repo_root(&self) -> Option<&Path> {
        self.abs.ancestors().nth(self.root.split('/').filter(|d| !d.is_empty()).count())
    }

    /// The same for the code that runs, whether or not a type check runs beside it.
    fn runs_without_types(&self, sources: &BTreeMap<String, String>) -> bool {
        let Some(root) = self.repo_root() else { return false };
        self.flavor == Flavor::Vitest
            && self.peers.vitest.as_ref().is_none_or(|v| v.unreadable.is_none())
            && !self.config_mentions(root, "plugins")
            && !crate::jsconfig::bundler_config_delegates(root, &self.root)
            && !((self.config_mentions(root, "emitDecoratorMetadata") || crate::jsconfig::tsconfig_may_mention(root, "emitDecoratorMetadata"))
                && sources.iter().any(|(rel, src)| Lang::from_path(rel).is_some_and(|l| matches!(l, Lang::TypeScript | Lang::Tsx) && js_has_decorator(l, src))))
    }

    fn in_e2e(&self, rel: &str) -> bool {
        self.e2e_dirs.iter().any(|d| under_root(d, rel)) || self.e2e_rules.iter().any(|r| r.matches_exactly(rel))
    }

    fn try_path(p: &str, idx: &Index, out: &mut Vec<String>) {
        let Some(p) = normalize(p) else { return };
        if idx.has(&p) {
            out.push(p.clone());
        }
        // TS-style imports spell the compiled extension.
        let swaps: &[(&str, &[&str])] = &[(".js", &[".ts", ".tsx"]), (".jsx", &[".tsx"]), (".mjs", &[".mts"]), (".cjs", &[".cts"])];
        for (from, tos) in swaps {
            if let Some(stem) = p.strip_suffix(from) {
                for to in *tos {
                    let c = format!("{stem}{to}");
                    if idx.has(&c) {
                        out.push(c);
                    }
                }
            }
        }
        for e in EXTS {
            let c = format!("{p}.{e}");
            if idx.has(&c) {
                out.push(c);
            }
            let i = if p.is_empty() { format!("index.{e}") } else { format!("{p}/index.{e}") };
            if idx.has(&i) {
                out.push(i);
            }
        }
        // A directory that is a package of its own (`require('../pkg')`) enters through its `main`, which is not
        // known here: without an index file every file below it may be the entry, so trace to all of them.
        if out.is_empty() {
            let manifest = if p.is_empty() { "package.json".to_string() } else { format!("{p}/package.json") };
            if idx.has(&manifest) {
                out.extend(idx.under(&p).into_iter().filter(|f| *f != manifest));
            }
        }
    }
}

/// The Playwright worker hook (see its header): records the scripts Chromium executes.
const PW_HOOK: &str = include_str!("pw_cov.cjs");
/// The Vitest hook (see its header): type-checks the project once while its tests are measured.
const CHECK_HOOK: &str = include_str!("vitest_check.cjs");

/// `NODE_OPTIONS` that loads `hook` into every Node process of a run, after what the user set.
fn node_options_with(hook: &Path) -> (String, String) {
    let quoted = hook.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    let mut node_options = format!("--require \"{quoted}\"");
    if let Ok(existing) = std::env::var("NODE_OPTIONS") {
        node_options = format!("{existing} {node_options}");
    }
    ("NODE_OPTIONS".to_string(), node_options)
}

impl Js {
    /// Browser coverage for one spec file. The hook is loaded into the Playwright worker through
    /// `NODE_OPTIONS`, not through a wrapper config: Playwright resolves `testDir`, `outputDir`,
    /// `webServer.cwd` and friends against the config file's own directory, so a config generated
    /// elsewhere would change what the user's suite does.
    fn playwright_coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        // A spec that runs its own JS coverage would collide with ours.
        if std::fs::read_to_string(abs_root.join(test)).map(|t| t.contains("startJSCoverage")).unwrap_or(false) {
            return None;
        }
        let dir = scratch.join("pw");
        let hook = scratch.join("pw-hook.cjs");
        let env = vec![node_options_with(&hook), ("TRIMTEST_PW_COV_DIR".to_string(), dir.to_string_lossy().to_string())];
        let steps = self
            .run_commands(&[test.to_string()], false)
            .into_iter()
            .map(|mut c| {
                // One worker: every page the run opens belongs to this spec file.
                c.argv.push("--workers=1".into());
                (c, env.clone())
            })
            .collect();
        let (d1, d2) = (dir.clone(), dir);
        let (root, project, spec) = (abs_root.to_path_buf(), abs_root.join(&self.root), test.to_string());
        Some(CoverageRun {
            before: Box::new(move || {
                let _ = std::fs::remove_dir_all(&d1);
                let _ = std::fs::create_dir_all(&d1);
                let _ = std::fs::write(&hook, PW_HOOK);
            }),
            steps,
            parse: Box::new(move || {
                let out = crate::cov::playwright_output(&d2)?;
                // Not measured (no page, not Chromium, page lost): the spec keeps its static graph. When only some pages
                // were not Chromium, the others still say which files the spec uses, though not that it uses no more.
                let partial = out.unsupported;
                if (out.pages.is_empty() && (out.node.is_none() || partial)) || out.incomplete {
                    return Ok(Covered::default());
                }
                let seen = crate::cov::browser_files(&root, &project, &out.pages);
                if seen.unmapped {
                    eprintln!("  {spec}: could not trace {} to a repository file (use a dev server or build with source maps)", seen.untraced.join(", "));
                }
                let mut cov = Covered { extends_static: true, partial, unmapped: seen.unmapped || out.worker, files: seen.files, funcs: seen.funcs, unnamed: seen.unnamed, ..Default::default() };
                cov.files.insert(spec.clone());
                if let Some(node) = out.node {
                    let mut own: BTreeMap<String, FuncNames> = BTreeMap::new();
                    for (url, names) in node {
                        if let Some(rel) = crate::cov::to_repo_rel(&root, &root, &url) {
                            own.insert(rel, names);
                        }
                    }
                    // A worker that did not load the spec measured something else.
                    if !own.contains_key(&spec) {
                        return Ok(if out.pages.is_empty() { Covered::default() } else { cov });
                    }
                    let passed = passed_on(&root, &own);
                    cov.loaded = Some(own.keys().cloned().collect());
                    for (rel, names) in own {
                        let e = cov.funcs.entry(rel).or_default();
                        e.ran.extend(names.ran);
                        e.all.extend(names.all);
                    }
                    for names in cov.funcs.values_mut() {
                        names.ran.extend(names.all.intersection(&passed).cloned().collect::<Vec<_>>());
                    }
                }
                if partial {
                    // The functions another engine ran are not known, so whole files count.
                    cov.funcs.clear();
                }
                Ok(cov)
            }),
        })
    }
}

/// Mark which callbacks ran (see [`trimtest_graph::js_units`]) by their place among the module's functions. A file whose
/// functions do not line up exactly with what V8 lists is left alone, and then all its callbacks count as run.
fn place_callbacks(flavor: Flavor, root: &Path, rel: &str, names: &mut FuncNames) {
    // Vitest wraps a module in one more function and puts a getter for each export first. Node runs a file as it is.
    let (depth, getters) = match flavor {
        Flavor::Vitest => (2, true),
        Flavor::Mocha | Flavor::NodeTest | Flavor::NodeScript if matches!(ext(rel), "js" | "mjs" | "cjs") => (1, false),
        _ => return,
    };
    let Some(module) = Lang::from_path(rel).zip(std::fs::read_to_string(root.join(rel)).ok()).and_then(|(l, src)| js_module_functions(l, &src)) else { return };
    let getters = if getters { module.exports } else { 0 };
    if names.outer.is_empty() {
        return;
    }
    let mut called: BTreeSet<&String> = BTreeSet::new();
    for load in &names.outer {
        let listed: Vec<&(u8, String, bool)> = load.iter().filter(|f| f.0 == depth).collect();
        let wrapped = depth == 1 || load.iter().filter(|f| f.0 == 1).count() == 1;
        if !wrapped || listed.len() != getters + module.functions.len() {
            return;
        }
        let (first, own) = listed.split_at(getters);
        // For a function without a name V8 sometimes makes one up from what surrounds it (`module.define.check`).
        let named = |v8: &str, name: &str| v8 == name || (name.is_empty() && v8.contains('.'));
        let same = own.iter().zip(&module.functions).all(|(v8, (name, _))| name.as_ref().is_none_or(|n| named(&v8.1, n)));
        if !same || !first.iter().all(|f| f.1.is_empty() || f.1 == "get") {
            return;
        }
        called.extend(own.iter().zip(&module.functions).filter(|(v8, _)| v8.2).filter_map(|(_, (_, key))| key.as_ref()));
    }
    names.ran.extend(called.into_iter().cloned());
    names.all.extend(module.functions.iter().filter_map(|(_, key)| key.clone()));
}

/// Every name that the code which ran mentions, imports and re-exports aside. A function can run where the worker's
/// coverage does not see it (`page.evaluate(readState)` sends its text to the browser), but only if code that ran
/// names it, so such a function counts as run.
fn passed_on(root: &Path, ran: &BTreeMap<String, FuncNames>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (rel, names) in ran {
        let Some(units) = Lang::from_path(rel).zip(std::fs::read_to_string(root.join(rel)).ok()).and_then(|(l, src)| js_units(l, &src)) else { continue };
        let executed = trimtest_core::executed_by_name(&units.iter().cloned().map(crate::util::raw_unit).collect::<Vec<_>>(), names);
        for u in units {
            let ran = u.kind != trimtest_graph::RawKind::Func || executed.as_ref().is_none_or(|e| e.contains(&u.key));
            let mut words = u.tokens.split('\u{1}');
            let link = match words.next() {
                Some("import") => true,
                Some("export") => matches!(words.next(), Some("*" | "{")) || matches!(u.tokens.strip_prefix("export\u{1}type\u{1}"), Some(t) if t.starts_with('{')),
                _ => false,
            };
            if ran && !link {
                out.extend(u.refs);
            }
        }
    }
    out
}

impl Js {
    /// Commands of the new runners. An explicit `[runner]` prefix wins; else the npm-installed ones run
    /// through `npx`, and `node`, `bun` and `deno` run directly.
    fn new_runner_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        use crate::jsrunners::{dot_slash, glob_escape, safe_arg};
        use crate::util::safe_glob_arg;
        let launcher: Vec<String> = if !self.prefix.is_empty() {
            self.prefix.clone()
        } else if matches!(self.flavor, Flavor::Mocha | Flavor::Cypress | Flavor::Wdio | Flavor::Tape) {
            vec!["npx".to_string()]
        } else {
            vec![]
        };
        let rel = rel_args(&self.root, tests);
        let mut argv: Vec<String> = launcher;
        match self.flavor {
            Flavor::Mocha => {
                // Mocha takes an existing file literally (no glob expansion), so no escaping is needed.
                argv.push("mocha".into());
                if !all {
                    argv.extend(rel.iter().map(|t| safe_arg(t)));
                }
            }
            Flavor::NodeTest => {
                // `node --test` treats arguments as globs.
                argv.extend(["node".to_string(), "--test".to_string()]);
                if let Some(loose) = &self.peers.loose {
                    // Without a package there is no suite to call: every run names its files, from the repository root.
                    let files: Vec<&String> = if all { loose.iter().collect() } else { tests.iter().collect() };
                    argv.extend(files.into_iter().map(|t| safe_arg(&glob_escape(t))));
                    return vec![Command { cwd: String::new(), argv }];
                }
                if !all {
                    // Node reads a leading-`-` argument as an option (`bad option: -x.test.js`) even
                    // with a `./` prefix, so such a file is passed by its absolute path instead. It is
                    // still glob-escaped: node takes globs.
                    let abs = self.abs.to_string_lossy().replace('\\', "/");
                    let abs = abs.trim_end_matches('/');
                    for t in &rel {
                        if t.starts_with('-') {
                            argv.push(glob_escape(&format!("{abs}/{t}")));
                        } else {
                            argv.push(safe_arg(&glob_escape(t)));
                        }
                    }
                }
            }
            Flavor::Bun => {
                // A bare argument is a substring filter; the `./` makes it a path.
                argv.extend(["bun".to_string(), "test".to_string()]);
                if !all {
                    argv.extend(rel.iter().map(|t| dot_slash(t)));
                }
            }
            Flavor::Deno => {
                argv.extend(["deno".to_string(), "test".to_string()]);
                argv.extend(self.peers.deno_flags.iter().cloned());
                if !all {
                    argv.extend(rel.iter().map(|t| dot_slash(t)));
                }
            }
            Flavor::Cypress => {
                // One `cypress run` per kind (e2e / component); `--spec` is a comma-separated list of globs.
                let comp = |t: &String| self.peers.cy_component.iter().any(|g| trimtest_core::glob::matches(g, t)) || t.contains("/component/") || t.starts_with("cypress/component/");
                let mut cmds = Vec::new();
                let groups: Vec<(bool, Vec<String>)> = if all {
                    if self.peers.cy_component.is_empty() {
                        vec![(false, vec![])]
                    } else {
                        vec![(false, vec![]), (true, vec![])]
                    }
                } else {
                    let (c, e): (Vec<String>, Vec<String>) = tests.iter().cloned().partition(comp);
                    [(false, e), (true, c)].into_iter().filter(|(_, v)| !v.is_empty()).collect()
                };
                for (component, specs) in groups {
                    let mut a = argv.clone();
                    a.extend(["cypress".to_string(), "run".to_string()]);
                    if component {
                        a.push("--component".into());
                    }
                    if !all {
                        let list: Vec<String> = rel_args(&self.root, &specs).iter().map(|t| glob_escape(&safe_arg(t))).collect();
                        a.extend(["--spec".to_string(), list.join(",")]);
                    }
                    cmds.push(Command { cwd: self.root.clone(), argv: a });
                }
                return cmds;
            }
            Flavor::Wdio => {
                argv.extend(["wdio".to_string(), "run".to_string(), self.peers.wdio_conf.clone()]);
                if !all {
                    for t in &rel {
                        argv.extend(["--spec".to_string(), safe_glob_arg(glob_escape(t))]);
                    }
                }
            }
            Flavor::Tape => {
                argv.extend(self.peers.tape.iter().cloned());
                // tape takes globs, and has no default: a full run names what the script does.
                let files = if all { self.peers.tape_globs(&self.root) } else { rel.iter().map(|t| glob_escape(t)).collect() };
                argv.extend(files.iter().map(|t| safe_arg(t)));
            }
            Flavor::NodeScript => {
                let wanted = self.peers.scripts.iter().filter(|s| all || tests.contains(&s.rel));
                return wanted.map(|s| s.command(&argv)).collect();
            }
            // It takes directories only, and runs every test of the plugin.
            Flavor::ClaudePlugin => {
                argv.extend(["claude".to_string(), "plugin".into(), "test".into(), if self.root.is_empty() { ".".into() } else { safe_arg(&self.root) }]);
                return vec![Command { cwd: String::new(), argv }];
            }
            _ => unreachable!("not a new-style runner"),
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
}

impl Js {
    /// Where the source first says it starts processes.
    fn spawn_at(&self, src: &str) -> Option<std::ops::Range<usize>> {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        static RUNTIME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let found = crate::util::re(&RE, r#"child_process|\bexeca\b|\bcross-spawn\b|\bnew\s+Worker\s*\(|worker_threads|\bcluster\.fork\b|\bshelljs\b|\bzx\b"#).find(src);
        let found = found.or_else(|| {
            let runtime = crate::util::re(&RUNTIME, r#"\bDeno\.(?:Command|run|bundle)\b|\bBun\.(?:spawn|spawnSync|build|\$)\b|\bBun\.\$|from\s+['"]bun['"]"#);
            runtime.find(src).filter(|_| matches!(self.flavor, Flavor::Bun | Flavor::Deno))
        });
        found.map(|m| m.range())
    }
}

/// Packages that read a project's files themselves when a test calls them. What goes into a bundle is named by a
/// path, by a string of code or by what a build left behind, never by an import of the test, and V8 does not see it run.
const BUNDLERS: &[&str] = &[
    "esbuild",
    "esbuild-wasm",
    "rollup",
    "@rollup/browser",
    "@rollup/wasm-node",
    "rolldown",
    "vite",
    "rolldown-vite",
    "webpack",
    "@rspack/core",
    "@rsbuild/core",
    "@rslib/core",
    "@parcel/core",
    "tsup",
    "tsdown",
    "unbuild",
    "microbundle",
    "browserify",
    "metro",
    "@vercel/ncc",
];

/// What they export that works on its arguments only.
const NOT_BUNDLING: &[&str] = &[
    "analyzeMetafile",
    "analyzeMetafileSync",
    "createFilter",
    "createLogger",
    "defineConfig",
    "formatMessages",
    "formatMessagesSync",
    "loadEnv",
    "mergeConfig",
    "normalizePath",
    "parseAst",
    "parseAstAsync",
    "searchForWorkspaceRoot",
    "transform",
    "transformSync",
    "transformWithEsbuild",
    "transformWithOxc",
    "version",
];

/// Where the source first uses a bundler, and the name it uses.
fn bundler_at(src: &str) -> Option<(usize, String)> {
    // Parsing is the slow part, and few files name a bundler.
    let named = |p: &&str| ['"', '\'', '`'].iter().any(|q| src.contains(&format!("{q}{p}{q}")));
    BUNDLERS.iter().any(named).then(|| js_package_use(src, BUNDLERS, NOT_BUNDLING)).flatten()
}

impl Adapter for Js {
    fn name(&self) -> String {
        let f = match self.flavor {
            Flavor::Jest => "jest",
            Flavor::Vitest => "vitest",
            Flavor::Playwright => "playwright",
            Flavor::Mocha => "mocha",
            Flavor::NodeTest => "node-test",
            Flavor::Bun => "bun",
            Flavor::Deno => "deno",
            Flavor::Cypress => "cypress",
            Flavor::Wdio => "wdio",
            Flavor::Tape => "tape",
            Flavor::NodeScript => "node-script",
            Flavor::ClaudePlugin => "claude-plugin",
        };
        let name = if self.root.is_empty() { f.to_string() } else { format!("{f}@{}", self.root) };
        match (self.flavor, &self.peers.playwright) {
            (Flavor::Playwright, Some(pw)) if !pw.default => format!("{name}#{}", pw.label),
            (Flavor::Vitest, _) => self.peers.vitest_config.iter().fold(name, |n, (_, label)| format!("{n}#{label}")),
            _ => name,
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn opened_app(&self) -> Option<String> {
        let pw = self.peers.playwright.as_ref().filter(|p| self.flavor == Flavor::Playwright && p.app.opened)?;
        Some(join(&self.root, &pw.config))
    }
    fn owns(&self, rel: &str) -> bool {
        // Claude Code loads the whole plugin: scripts in any language, prompts, settings.
        if self.flavor == Flavor::ClaudePlugin && under_root(&self.root, rel) {
            return true;
        }
        tracked(rel) && (under_root(&self.root, rel) || self.extra_dirs.iter().any(|d| under_root(d, rel)) || self.outside.contains(rel))
    }
    /// A plugin holds every file below it, also those that the tests of another runner read or lie beside.
    fn holds_projects(&self) -> bool {
        self.flavor != Flavor::ClaudePlugin
    }
    fn runs_for_any_file(&self) -> bool {
        self.flavor == Flavor::ClaudePlugin
    }
    fn shares_data(&self, _rel: &str) -> bool {
        self.flavor == Flavor::ClaudePlugin
    }
    fn borrows(&self, rel: &str) -> bool {
        self.outside.contains(rel)
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        match Lang::from_path(rel).and_then(|l| token_stream(l, src)) {
            Some(t) => hash_str(&t),
            None => hash_str(src),
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let mut imports = match Lang::from_path(rel) {
            Some(l) => js_imports(l, src),
            None => other_imports(rel, src),
        };
        let reads = crate::jsreach::source_reads(&self.root, rel, src, &imports);
        // A bare specifier that a configured alias could not be read for may resolve to any file.
        if imports.iter().any(|spec| covered_by_unreadable_alias(&self.aliases, spec)) {
            imports.push(ANY.to_string());
        }
        // Tests belong to this project only; workspace siblings are sources here.
        // The absolute path of the file (forward slashes); lossy for a non-UTF-8 directory name.
        let abs = self.abs.join(strip_root(&self.root, rel)).to_string_lossy().replace('\\', "/");
        let regex_names = || self.test_globs.iter().any(|g| test_glob_matches(g, rel, Some(&abs)));
        let by_name = || is_test_candidate(rel, self.flavor) || regex_names();
        let candidate = under_root(&self.root, rel)
            && match (self.flavor, &self.peers.vitest) {
                (Flavor::Vitest, Some(v)) => v.matches(rel),
                _ => by_name(),
            };
        // An explicit Vitest `include` says what runs, wherever it lies.
        let skip_e2e = !(self.flavor == Flavor::Vitest && self.peers.vitest.is_some()) && self.in_e2e(rel);
        let is_test = if self.flavor == Flavor::NodeScript {
            self.peers.scripts.iter().any(|s| s.rel == rel)
        } else if self.flavor == Flavor::ClaudePlugin {
            under_root(&self.root, rel)
                && crate::nodescripts::own(strip_root(&self.root, rel))
                && !self.peers.inner_plugins.iter().any(|p| under_root(p, rel))
                && crate::claudeplugins::is_test(rel, src)
        } else if let (Flavor::NodeTest, Some(loose)) = (self.flavor, &self.peers.loose) {
            loose.contains(rel)
        } else if let (Flavor::Playwright, Some(pw)) = (self.flavor, &self.peers.playwright) {
            under_root(&self.root, rel) && pw.matches(rel) && !crate::jsrunners::runs_outside_playwright(&self.peers, rel, src)
        } else if self.peers.any_new() {
            // Another runner than Jest/Vitest/Playwright is configured here: one owner per source. The owner
            // matches globs only, so a Jest `testRegex` match counts for Jest even when another runner's config
            // owns the file too: Jest's command must still run it (over-counting only adds selection).
            under_root(&self.root, rel) && {
                let owner = crate::jsrunners::owner(&self.peers, &self.root, rel, src, self.in_e2e(rel), &self.test_globs);
                owner == Some(self.flavor) || (self.flavor == Flavor::Jest && !self.in_e2e(rel) && regex_names())
            }
        } else {
            match self.flavor {
                Flavor::Playwright => candidate && self.in_e2e(rel),
                Flavor::Vitest if self.peer_unit_runner => candidate && !skip_e2e && uses_vitest(src),
                Flavor::Jest if self.peer_unit_runner => candidate && !self.in_e2e(rel) && !uses_vitest(src),
                _ => candidate && !skip_e2e,
            }
        };
        // Vitest runs once for each config, and each run has the tests of that config.
        let by_other_config =
            self.flavor == Flavor::Vitest && self.peers.vitest_more.iter().any(|v| v.matches(rel)) && (!candidate || self.peers.vitest_config.is_none() && self.peers.vitest_only_more);
        let is_test = is_test && !by_other_config;
        if is_test {
            if let Some(pw) = self.peers.playwright.as_ref().filter(|_| self.flavor == Flavor::Playwright) {
                imports.extend(pw.app.entries.iter().map(|p| format!("{SERVER_SPEC}{p}")));
            }
            imports.extend(self.setup_files.iter().map(|p| format!("setup:{p}")));
            if let Some(v) = self.peers.vitest.as_ref().filter(|_| self.flavor == Flavor::Vitest) {
                imports.extend(v.setup_imports.iter().cloned());
            }
            // Code loaded through a computed path cannot be traced statically: depend on everything.
            // A script or binary started as a child process is not in the import graph either.
            if crate::jsrunners::has_dynamic_load(src) || self.spawns_processes(src) || self.flavor == Flavor::ClaudePlugin {
                imports.push(ANY.to_string());
            }
        }
        Extracted { imports, provides: vec![], is_test, reads }
    }
    fn types_matter(&self, sources: &BTreeMap<String, String>) -> bool {
        !self.only_strips_types(sources)
    }
    fn checks_types_apart(&self, sources: &BTreeMap<String, String>) -> bool {
        self.repo_root().is_some_and(|root| self.typechecks(root)) && self.runs_without_types(sources)
    }
    fn type_checks(&self, test: &str) -> Option<Vec<String>> {
        self.peers.vitest.as_ref().filter(|_| self.flavor == Flavor::Vitest)?.type_checks(test)
    }
    fn reads_only_when_run(&self, rel: &str) -> bool {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        let list = (name.starts_with("tsconfig") || name.starts_with("jsconfig")) && name.ends_with(".json");
        list || matches!(name.rsplit_once('.').map(|(_, x)| x), Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts"))
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        let by_function = self.flavor == Flavor::Playwright && self.by_function;
        if !by_function && !matches!(self.flavor, Flavor::Jest | Flavor::Vitest | Flavor::Mocha | Flavor::NodeTest | Flavor::NodeScript) {
            return None;
        }
        Some(js_units(Lang::from_path(rel)?, src)?.into_iter().map(crate::util::raw_unit).collect())
    }
    fn discovery_key(&self) -> String {
        // Everything outside a source file that decides how it is extracted.
        // A `re:` test pattern is matched against the absolute path too, so a moved project changes the key. Plain
        // globs do not depend on the location, and their key stays the same wherever the project is.
        let abs = self.test_globs.iter().any(|g| g.starts_with(crate::jsconfig::RE_PREFIX)).then(|| self.abs.display().to_string());
        format!("{:?}", (&self.peers, &self.test_globs, &self.e2e_dirs, &self.e2e_rules, &self.setup_files, self.peer_unit_runner, &self.aliases, abs))
    }
    fn run_all_reason(&self, total_tests: usize) -> Option<String> {
        if self.test_globs.iter().any(|g| g == UNREADABLE_TESTS) {
            match self.flavor {
                Flavor::Jest => return Some("cannot read which tests the Jest config runs (testMatch or testRegex is computed)".to_string()),
                Flavor::Vitest => return Some("cannot read which tests the Vitest config runs (testMatch or testRegex is computed)".to_string()),
                _ => {}
            }
        }
        if self.flavor == Flavor::Vitest {
            return self.peers.vitest.as_ref().and_then(|v| v.unreadable.as_ref()).map(|c| format!("cannot read which tests {c} includes"));
        }
        let pw = self.peers.playwright.as_ref().filter(|_| self.flavor == Flavor::Playwright)?;
        let config = join(&self.root, &pw.config);
        if !pw.readable {
            Some(format!("cannot read which tests {config} runs"))
        } else if total_tests == 0 {
            Some(format!("{config} is configured but no test file was found for it"))
        } else {
            None
        }
    }
    fn full_run_needs_files(&self) -> bool {
        // A bare `node --test` globs every test-like file, including other runners'.
        // So does a bare `vitest run`, when its tests belong to a run with another config.
        matches!(self.flavor, Flavor::NodeTest | Flavor::NodeScript) || self.flavor == Flavor::Vitest && self.peers.vitest_only_more && self.peers.vitest_config.is_none()
    }
    fn records_test_file(&self) -> bool {
        !matches!(self.flavor, Flavor::Bun | Flavor::Deno | Flavor::Cypress | Flavor::Wdio | Flavor::Tape | Flavor::ClaudePlugin)
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        let tool: &[&str] = match self.flavor {
            Flavor::Bun => &["bun", "--version"],
            Flavor::Deno => &["deno", "--version"],
            _ => &["node", "--version"],
        };
        let version = crate::util::tool_output(tool, &abs_root.join(&self.root));
        // Recordings from before this text miss what a page ran before it reloaded or went elsewhere.
        if self.flavor == Flavor::Playwright {
            return format!("{version} (every document)");
        }
        version
    }
    fn spawns_processes(&self, src: &str) -> bool {
        self.spawn_at(src).is_some() || bundler_at(src).is_some()
    }
    fn bundles_code(&self) -> bool {
        true
    }
    fn every_file_cause(&self, rel: &str, src: &str, is_test: bool) -> Option<String> {
        let line = |at: usize| src[..at].matches('\n').count() + 1;
        if let Some(m) = self.spawn_at(src) {
            return Some(format!("which starts processes (line {}: {})", line(m.start), &src[m]));
        }
        if let Some((at, name)) = bundler_at(src) {
            return Some(format!("which bundles code (line {}: {name})", line(at)));
        }
        if let Some(at) = crate::jsrunners::dynamic_load_at(src).filter(|_| is_test) {
            let text = src[at..].lines().next().unwrap_or("").trim();
            return Some(format!("which loads code through a computed path (line {}: {})", line(at), text.chars().take(80).collect::<String>()));
        }
        if is_test && self.flavor == Flavor::ClaudePlugin {
            return Some("which loads the whole plugin".to_string());
        }
        let imports = js_imports(Lang::from_path(rel)?, src);
        if imports.iter().any(|spec| spec == ANY) {
            return Some("which does not parse, so its imports cannot be read".to_string());
        }
        imports.iter().find(|spec| covered_by_unreadable_alias(&self.aliases, spec)).map(|spec| format!("which imports `{spec}` through a path alias that cannot be read"))
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
        if spec == ANY {
            // `select::scan` adds every non-test file for this spec; there is nothing adapter-specific to add.
            return Vec::new();
        }
        if let Some(p) = spec.strip_prefix("setup:").or_else(|| spec.strip_prefix(SERVER_SPEC)) {
            Self::try_path(p, idx, &mut out);
            out.sort();
            out.dedup();
            return out;
        }
        // `?raw`, `?worker`, `?inline` query suffixes are bundler instructions, not part of the path.
        let spec = spec.split('?').next().unwrap_or(spec);
        // Jest `moduleNameMapper` applies to every module name, relative ones included.
        for (prefix, dirs) in &self.aliases {
            let Some(src) = prefix.strip_prefix(RE_PREFIX) else { continue };
            if dirs.iter().any(|d| d == UNREADABLE) {
                continue;
            }
            if let Some(caps) = compile_js_regex(src).and_then(|re| re.captures(spec)) {
                for d in dirs {
                    Self::try_path(&expand_captures(d, &caps), idx, &mut out);
                }
            }
        }
        if spec.starts_with('.') {
            Self::try_path(&join(parent(from), spec), idx, &mut out);
        } else {
            for (name, target) in &self.exact_imports {
                if spec == name {
                    Self::try_path(target, idx, &mut out);
                }
            }
            for (prefix, dirs) in &self.aliases {
                if prefix.starts_with(RE_PREFIX) {
                    continue;
                }
                if let Some(rest) = spec.strip_prefix(prefix.as_str()) {
                    // `@` and `@/` both name the directory: Vite's alias key has no trailing slash
                    let rest = rest.trim_start_matches('/');
                    for d in dirs.iter().filter(|d| *d != UNREADABLE) {
                        Self::try_path(&join(d, rest), idx, &mut out);
                    }
                }
            }
            for p in &self.workspace {
                if spec == p.name {
                    for e in &p.entries {
                        Self::try_path(e, idx, &mut out);
                    }
                    for guess in ["src/index", "index", "src"] {
                        Self::try_path(&join(&p.dir, guess), idx, &mut out);
                    }
                } else if let Some(sub) = spec.strip_prefix(&format!("{}/", p.name)) {
                    // A declared `exports` subpath names its files exactly (`*` patterns expand).
                    for (key, files) in &p.subpaths {
                        if key == sub {
                            for f in files {
                                Self::try_path(f, idx, &mut out);
                            }
                        } else if let Some((pre, post)) = key.split_once('*') {
                            if let Some(star) = sub.strip_prefix(pre).and_then(|r| r.strip_suffix(post)) {
                                for f in files {
                                    Self::try_path(&f.replace('*', star), idx, &mut out);
                                }
                            }
                        }
                    }
                    Self::try_path(&join(&p.dir, sub), idx, &mut out);
                    Self::try_path(&join(&join(&p.dir, "src"), sub), idx, &mut out);
                }
            }
            if let Some(base) = &self.base_url {
                Self::try_path(&join(base, spec), idx, &mut out);
            }
        }
        out.sort();
        out.dedup();
        out
    }
    fn path_dependencies(&self, repo: &std::path::Path) -> Vec<String> {
        crate::pathdeps::closure([self.root.clone()], |d| crate::pathdeps::npm(repo, d))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let extra: &[&str] = match self.flavor {
            Flavor::Mocha => &[".mocharc*", "mocha.opts", ".nycrc*", "nyc.config.*"],
            Flavor::NodeTest => &[".nycrc*"],
            Flavor::Bun => &["bunfig.toml", ".env", ".env.*"],
            Flavor::Deno => &["deno.json", "deno.jsonc", "deno.lock", "import_map.json", "import_map.*", "jsr.json"],
            Flavor::Cypress => &["cypress.config.*", "cypress.json", "cypress.env.json", "cypress/support/", "cypress/fixtures/", "cypress/plugins/"],
            Flavor::Wdio => &["wdio.conf.*", "wdio.*.conf.*", "wdio.*"],
            _ => &[],
        };
        // Vitest's project list may name configs, and those may import others, that no pattern below matches.
        let read = self.peers.vitest.iter().filter(|_| self.flavor == Flavor::Vitest).flat_map(|v| v.files.iter()).map(|f| crate::jsrunners::glob_escape(f));
        extra
            .iter()
            .copied()
            .chain([
                "package.json",
                "package-lock.json",
                "yarn.lock",
                "pnpm-lock.yaml",
                "bun.lockb",
                "bun.lock",
                "tsconfig*.json",
                "jest.config.*",
                "vitest.config.*",
                "vitest.workspace.*",
                "vite.config.*",
                "playwright.config.*",
                "playwright.*.config.*",
                "babel.config.*",
                ".babelrc",
                "*.setup.*",
                "setupTests.*",
                "setup-tests.*",
                "global-setup.*",
                "global-teardown.*",
                "__mocks__/",
                "jest.preset.*",
                "babel.config.*",
                ".swcrc",
            ])
            .map(|s| s.to_string())
            .chain(read)
            .collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        if self.flavor.is_new() {
            return self.new_runner_commands(tests, all);
        }
        let launcher: Vec<String> = if self.prefix.is_empty() { vec!["npx".to_string()] } else { self.prefix.clone() };
        let tool: &[&str] = match self.flavor {
            Flavor::Jest => &["jest"],
            Flavor::Vitest if self.peers.vite_plus => &["vp", "test", "run"],
            Flavor::Vitest => &["vitest", "run"],
            Flavor::Playwright => &["playwright", "test"],
            _ => unreachable!("new-style runners build their own commands"),
        };
        let mut argv: Vec<String> = launcher.into_iter().chain(tool.iter().map(|s| s.to_string())).collect();
        if self.flavor == Flavor::Playwright {
            if let Some(pw) = self.peers.playwright.as_ref().filter(|p| !p.default) {
                argv.extend(["-c".to_string(), pw.config.clone()]);
            }
        }
        if let Some(v) = self.peers.vitest_config.as_ref().filter(|_| self.flavor == Flavor::Vitest) {
            argv.extend(["--config".to_string(), v.0.clone()]);
        }
        if !all {
            if self.flavor == Flavor::Jest {
                argv.push("--runTestsByPath".into());
            }
            if self.flavor == Flavor::Playwright {
                // Playwright treats arguments as regular expressions: `[id].spec.ts` or `(auth)/x`
                // would otherwise match nothing.
                argv.extend(rel_args(&self.root, tests).iter().map(|t| crate::util::safe_regex_arg(regex_escape(t))));
            } else {
                // Vitest included: `./-x.test.js` selects the file in vitest 1, 2, 3 and 5; `/-x.test.js` finds nothing.
                argv.extend(rel_args(&self.root, tests).iter().map(|t| crate::util::safe_arg(t)));
            }
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn measures_side_by_side(&self) -> bool {
        matches!(self.flavor, Flavor::Jest | Flavor::Vitest | Flavor::Mocha | Flavor::NodeTest | Flavor::NodeScript)
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        // Bun and Deno report lcov, not V8 coverage; Cypress and WebdriverIO have no recording here.
        if matches!(self.flavor, Flavor::Bun | Flavor::Deno) {
            return self.lcov_coverage(test, abs_root, scratch);
        }
        // `babel-tape-runner` compiles what it runs, so V8 reports code that no source file holds.
        if matches!(self.flavor, Flavor::Cypress | Flavor::Wdio | Flavor::Tape | Flavor::ClaudePlugin) {
            return None;
        }
        if self.flavor == Flavor::Playwright {
            return self.playwright_coverage(test, abs_root, scratch);
        }
        // `poolMatchGlobs` overrides `--pool` per file, so forked workers could still lose their coverage.
        if self.flavor == Flavor::Vitest && self.config_mentions(abs_root, "poolMatchGlobs") {
            eprintln!("trimtest: warning: {} sets poolMatchGlobs, which overrides the pool trimtest needs for measuring; using the static graph", self.name());
            return None;
        }
        let dir = scratch.join("v8");
        let mut env = vec![("NODE_V8_COVERAGE".to_string(), dir.to_string_lossy().to_string())];
        let typechecks = self.typechecks(abs_root);
        let hook = (typechecks && self.flavor == Flavor::Vitest).then(|| scratch.join("vitest-check.cjs"));
        if let Some(hook) = &hook {
            // Shared by every test of this recording, and by no other: one left behind would skip the check.
            let checked = scratch.parent().unwrap_or(scratch).join(format!("type-checked-{}", std::process::id()));
            env.push(node_options_with(hook));
            env.push(("TRIMTEST_TYPE_CHECK_DIR".to_string(), checked.to_string_lossy().to_string()));
        }
        let steps = self
            .run_commands(&[test.to_string()], false)
            .into_iter()
            .map(|mut c| {
                if self.flavor == Flavor::Vitest {
                    // Forked workers are killed without flushing V8 coverage; worker threads flush.
                    c.argv.push("--pool=threads".into());
                }
                (c, env.clone())
            })
            .collect();
        let (d1, d2, root) = (dir.clone(), dir, abs_root.to_path_buf());
        let flavor = self.flavor;
        Some(CoverageRun {
            before: Box::new(move || {
                let _ = std::fs::remove_dir_all(&d1);
                let _ = std::fs::create_dir_all(&d1);
                if let Some(hook) = &hook {
                    let _ = std::fs::write(hook, CHECK_HOOK);
                }
            }),
            steps,
            parse: Box::new(move || {
                let mut cov = Covered::default();
                for (url, names) in crate::cov::v8_scripts(&d2)? {
                    if let Some(rel) = crate::cov::to_repo_rel(&root, &root, &url) {
                        cov.files.insert(rel.clone());
                        let e: &mut FuncNames = cov.funcs.entry(rel).or_default();
                        e.ran.extend(names.ran);
                        e.all.extend(names.all);
                        e.outer.extend(names.outer);
                    }
                }
                for (rel, names) in &mut cov.funcs {
                    place_callbacks(flavor, &root, rel, names);
                }
                // A script that ran from build output (`pkg/dist/index.js`) is its source's execution too.
                for rel in cov.files.clone() {
                    cov.files.extend(build_sources(&root, &rel));
                }
                // V8 reports scripts only: a JSON, CSS or GraphQL file the test loads leaves no trace. Keep them
                // (only those in the test's static closure take effect). A runner that type-checks (ts-jest,
                // Vitest typecheck) also reads TypeScript that never ran, so TS stays opaque too.
                const CODE: &[&str] = &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"];
                let is_ts = |rel: &str| matches!(rel.rsplit_once('.').map(|(_, x)| x), Some("ts" | "tsx" | "mts" | "cts"));
                let kind: &'static str = if typechecks { "v8-check" } else { "v8" };
                cov.opaque = (*crate::cov::untraceable_files(&root, kind, CODE, &|rel, _| typechecks && is_ts(rel))).clone();
                if typechecks && flavor == Flavor::Vitest {
                    cov.checked = cov.opaque.iter().filter(|f| is_ts(f)).cloned().collect();
                }
                Ok(cov)
            }),
        })
    }
}

/// Source files a build-output path stands for: `pkg/dist/index.js` -> `pkg/src/index.ts` (first `dist`, `build`,
/// `lib` or `out` directory replaced by `src`, any script extension), when the file exists.
fn build_sources(root: &Path, rel: &str) -> Vec<String> {
    let parts: Vec<&str> = rel.split('/').collect();
    let mut out = Vec::new();
    for (i, seg) in parts.iter().enumerate().take(parts.len().saturating_sub(1)) {
        if !matches!(*seg, "dist" | "build" | "lib" | "out") {
            continue;
        }
        let mut p = parts.clone();
        p[i] = "src";
        let base = p.join("/");
        let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(&base);
        for x in ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"] {
            let cand = format!("{stem}.{x}");
            if cand != rel && root.join(&cand).is_file() {
                out.push(cand);
            }
        }
    }
    out
}

/// A file that was loaded but left no trace in an lcov report: Bun inlines constants and Deno reports
/// nothing for a module with no statements. A source with no call, function or class is such a candidate.
fn has_code(src: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    crate::util::re(&RE, r"[A-Za-z0-9_$\]\)>]\s*\(|=>|\bclass\b|\bfunction\b|\bnew\s+[A-Z]").is_match(src)
}

impl Js {
    /// Bun (`bun test --coverage`) and Deno (`deno test --coverage` then `deno coverage --lcov`).
    /// Both leave out the test file itself, anything inlined or erased at load, and every non-script file a
    /// module imports (JSON, text, CSS): those are kept as opaque, the ones the test statically depends on.
    fn lcov_coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let proj = abs_root.join(&self.root);
        let bun = self.flavor == Flavor::Bun;
        // Config that filters the report or the instrumented files would hide executed code.
        if bun && std::fs::read_to_string(proj.join("bunfig.toml")).map(|t| t.contains("coverage")).unwrap_or(false) {
            return None;
        }
        let flags = &self.peers.deno_flags;
        if !bun && flags.iter().any(|f| f.starts_with("--coverage") || f == "--watch" || f.starts_with("--parallel") || f.starts_with("--shuffle")) {
            return None;
        }
        let dir = scratch.join("lcov");
        let lcov = scratch.join("lcov.info");
        let mut steps: Vec<(Command, EnvVars)> = Vec::new();
        for mut c in self.run_commands(&[test.to_string()], false) {
            if bun {
                c.argv.extend(["--coverage".to_string(), "--coverage-reporter=lcov".to_string(), format!("--coverage-dir={}", dir.display())]);
            } else {
                c.argv.push(format!("--coverage={}", dir.display()));
            }
            steps.push((c, vec![]));
        }
        if !bun {
            steps.push((Command { cwd: self.root.clone(), argv: vec!["deno".into(), "coverage".into(), "--lcov".into(), format!("--output={}", lcov.display()), dir.display().to_string()] }, vec![]));
        }
        let lcov_path = if bun { dir.join("lcov.info") } else { lcov };
        // `deno test` type-checks the module graph (every statically reachable file, executed or not), so a
        // changed type in a file the runtime never loaded can still fail the test: keep those unless checking is off.
        let checks = !bun && !flags.iter().any(|f| f.starts_with("--no-check"));
        let (d1, root, test) = (dir, abs_root.to_path_buf(), test.to_string());
        Some(CoverageRun {
            before: Box::new(move || {
                let _ = std::fs::remove_dir_all(&d1);
                let _ = std::fs::create_dir_all(&d1);
            }),
            steps,
            parse: Box::new(move || {
                let mut cov = Covered::default();
                let Ok(text) = std::fs::read_to_string(&lcov_path) else {
                    // No report at all (a crash, a runtime too old for the reporter): nothing was measured.
                    cov.unmapped = true;
                    return Ok(cov);
                };
                for (f, _, _) in crate::cov::lcov_files(&text) {
                    if let Some(rel) = crate::cov::to_repo_rel(&root, &proj, &f) {
                        cov.files.insert(rel);
                    }
                }
                cov.files.insert(test.clone());
                const CODE: &[&str] = &["js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts"];
                let (kind, ts): (&'static str, bool) = if checks { ("lcov-check", true) } else { ("lcov", false) };
                cov.opaque =
                    (*crate::cov::untraceable_files(&root, kind, CODE, &|rel, src| (ts && matches!(rel.rsplit_once('.').map(|(_, x)| x), Some("ts" | "tsx" | "mts" | "cts"))) || !has_code(src)))
                        .clone();
                Ok(cov)
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playwright(root: &str) -> Js {
        Js {
            root: root.into(),
            abs: PathBuf::from("/repo").join(root),
            flavor: Flavor::Playwright,
            e2e_dirs: vec![if root.is_empty() { "e2e".into() } else { format!("{root}/e2e") }],
            aliases: vec![],
            peer_unit_runner: false,
            e2e_rules: Vec::new(),
            prefix: vec![],
            base_url: None,
            workspace: vec![],
            extra_dirs: vec![],
            outside: Default::default(),
            test_globs: vec![],
            setup_files: vec![],
            peers: Default::default(),
            exact_imports: vec![],
            by_function: false,
        }
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("web/e2e")).unwrap();
        std::fs::create_dir_all(d.path().join("web/public")).unwrap();
        std::fs::write(d.path().join("web/e2e/a.spec.ts"), "import { test } from '@playwright/test';\ntest('a', async ({ page }) => { await page.goto('/'); });\n").unwrap();
        std::fs::write(d.path().join("web/public/used.js"), "window.x = 1;\n").unwrap();
        d
    }

    #[test]
    fn the_playwright_recorded_tier_runs_one_spec_on_one_worker_with_the_hook_loaded() {
        let (d, scratch) = (repo(), tempfile::tempdir().unwrap());
        let run = playwright("web").coverage("web/e2e/a.spec.ts", d.path(), scratch.path()).expect("a Chromium-capable spec is measured");
        (run.before)();
        assert_eq!(run.steps.len(), 1);
        let (cmd, env) = &run.steps[0];
        assert_eq!(cmd.cwd, "web");
        assert_eq!(cmd.argv[..3], ["npx", "playwright", "test"], "{:?}", cmd.argv);
        assert!(cmd.argv.contains(&"e2e/a\\.spec\\.ts".to_string()) && cmd.argv.contains(&"--workers=1".to_string()), "{:?}", cmd.argv);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
        assert!(get("NODE_OPTIONS").contains("--require"), "{env:?}");
        assert!(!get("TRIMTEST_PW_COV_DIR").is_empty());
        let hook = scratch.path().join("pw-hook.cjs");
        assert!(hook.is_file(), "the hook is generated into the scratch directory");
        // NODE_OPTIONS quotes the path, so a Windows path has its backslashes doubled.
        assert!(get("NODE_OPTIONS").contains(&*hook.to_string_lossy().replace('\\', "\\\\")), "{env:?}");
    }

    #[test]
    fn a_type_checked_vitest_project_is_measured_with_the_check_hook() {
        let d = tempfile::tempdir().unwrap();
        let env = |text: &str, name: &str| {
            std::fs::write(d.path().join("vitest.config.ts"), text).unwrap();
            let scratch = d.path().join("tmp").join(name);
            std::fs::create_dir_all(&scratch).unwrap();
            let run = runner(Flavor::Vitest, "", all_peers(&[Flavor::Vitest])).coverage("a.test.ts", d.path(), &scratch).unwrap();
            (run.before)();
            let env: BTreeMap<String, String> = run.steps[0].1.iter().cloned().collect();
            (env, scratch.join("vitest-check.cjs").is_file())
        };
        let check = "export default { test: { typecheck: { enabled: true } } };\n";
        let ((a, hook), (b, _)) = (env(check, "vitest-1"), env(check, "vitest-2"));
        assert!(hook && a["NODE_OPTIONS"].contains("vitest-check.cjs"), "{a:?}");
        assert_eq!(a["TRIMTEST_TYPE_CHECK_DIR"], b["TRIMTEST_TYPE_CHECK_DIR"], "one check for the whole recording");
        let (plain, hook) = env("export default { test: {} };\n", "vitest-3");
        assert!(!hook && !plain.contains_key("NODE_OPTIONS"), "{plain:?}");
    }

    fn record(d: &tempfile::TempDir, scratch: &Path, pages: &[(&str, &[&str])], marks: &[&str]) -> Covered {
        let run = playwright("web").coverage("web/e2e/a.spec.ts", d.path(), scratch).unwrap();
        (run.before)();
        let out = scratch.join("pw");
        std::fs::create_dir_all(&out).unwrap();
        for (i, (page, scripts)) in pages.iter().enumerate() {
            let sc: Vec<String> = scripts.iter().map(|u| format!("{{\"url\":\"{u}\"}}")).collect();
            std::fs::write(out.join(format!("page-1-{i}.json")), format!("{{\"pageUrls\":[\"{page}\"],\"scripts\":[{}]}}", sc.join(","))).unwrap();
        }
        for (i, m) in marks.iter().enumerate() {
            std::fs::write(out.join(format!("mark-1-{i}.json")), format!("{{\"mark\":\"{m}\"}}")).unwrap();
        }
        (run.parse)().unwrap()
    }

    #[test]
    fn browser_execution_adds_to_the_static_graph_and_includes_the_spec() {
        let (d, scratch) = (repo(), tempfile::tempdir().unwrap());
        let cov = record(&d, scratch.path(), &[("http://localhost:5173/", &["http://localhost:5173/used.js"])], &[]);
        assert_eq!(cov.files.iter().cloned().collect::<Vec<_>>(), ["web/e2e/a.spec.ts", "web/public/used.js"]);
        assert!(cov.extends_static, "the recording must never drop a static edge");
        assert!(!cov.unmapped);
    }

    #[test]
    fn an_untraceable_script_means_depend_on_everything() {
        let (d, scratch) = (repo(), tempfile::tempdir().unwrap());
        let cov = record(&d, scratch.path(), &[("http://localhost:5173/", &["http://localhost:5173/assets/index-9a8b7c.js"])], &[]);
        assert!(cov.unmapped);
        assert!(cov.extends_static);
    }

    #[test]
    fn specs_that_were_not_measured_keep_the_static_graph() {
        let (d, scratch) = (repo(), tempfile::tempdir().unwrap());
        let page: &[(&str, &[&str])] = &[("http://localhost:5173/", &["http://localhost:5173/used.js"])];
        // Never opened a page.
        assert!(record(&d, scratch.path(), &[], &[]).files.is_empty());
        // Only non-Chromium pages, a page that was still open at exit.
        for (page, mark) in [(&[][..], "unsupported"), (page, "incomplete")] {
            let cov = record(&d, scratch.path(), page, &[mark]);
            assert!(cov.files.is_empty(), "{mark}: {:?}", cov.files);
        }
        // Chromium and WebKit pages: what Chromium ran counts, and the recording says that it is not all.
        let cov = record(&d, scratch.path(), page, &["unsupported"]);
        assert!(cov.partial && cov.files.contains("web/public/used.js") && cov.funcs.is_empty());
        // A web worker the page measurement did not see: the spec may depend on anything.
        let cov = record(&d, scratch.path(), page, &["worker"]);
        assert!(cov.unmapped);
    }

    #[test]
    fn a_spec_that_collects_its_own_coverage_is_left_alone() {
        let (d, scratch) = (repo(), tempfile::tempdir().unwrap());
        std::fs::write(d.path().join("web/e2e/a.spec.ts"), "test('a', async ({ page }) => { await page.coverage.startJSCoverage(); });\n").unwrap();
        assert!(playwright("web").coverage("web/e2e/a.spec.ts", d.path(), scratch.path()).is_none());
    }

    // ---- new-style runners ------------------------------------------------------------------------

    fn runner(flavor: Flavor, root: &str, peers: crate::jsrunners::Peers) -> Js {
        Js {
            root: root.into(),
            abs: PathBuf::from("/repo").join(root),
            flavor,
            e2e_dirs: vec![],
            aliases: vec![],
            peer_unit_runner: false,
            e2e_rules: Vec::new(),
            prefix: vec![],
            base_url: None,
            workspace: vec![],
            extra_dirs: vec![],
            outside: Default::default(),
            test_globs: vec![],
            setup_files: vec![],
            peers,
            exact_imports: vec![],
            by_function: false,
        }
    }

    fn all_peers(fs: &[Flavor]) -> crate::jsrunners::Peers {
        crate::jsrunners::Peers { flavors: fs.to_vec(), wdio_conf: "wdio.conf.ts".into(), ..Default::default() }
    }

    fn argv(j: &Js, tests: &[&str], all: bool) -> Vec<Vec<String>> {
        j.run_commands(&tests.iter().map(|s| s.to_string()).collect::<Vec<_>>(), all).into_iter().map(|c| c.argv).collect()
    }

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn adapter_names_and_two_runners_in_one_dir_split_the_tests() {
        let peers = all_peers(&[Flavor::Jest, Flavor::NodeTest]);
        let jest = runner(Flavor::Jest, "pkg", peers.clone());
        let node = runner(Flavor::NodeTest, "pkg", peers);
        assert_eq!(node.name(), "node-test@pkg");
        let n = "import test from 'node:test';\ntest('x', () => {});\n";
        let j = "describe('x', () => {});\n";
        assert!(node.extract("pkg/a.test.js", n).is_test && !jest.extract("pkg/a.test.js", n).is_test);
        assert!(jest.extract("pkg/b.test.js", j).is_test && !node.extract("pkg/b.test.js", j).is_test);
    }

    #[test]
    fn bun_args_carry_dot_slash_prefix() {
        let b = runner(Flavor::Bun, "web", all_peers(&[Flavor::Bun]));
        assert_eq!(argv(&b, &["web/src/a[1].test.ts"], false), vec![v(&["bun", "test", "./src/a[1].test.ts"])]);
        assert_eq!(argv(&b, &[], true), vec![v(&["bun", "test"])]);
    }

    #[test]
    fn deno_args_and_flags() {
        let mut p = all_peers(&[Flavor::Deno]);
        p.deno_flags = v(&["--allow-read"]);
        let d = runner(Flavor::Deno, "", p);
        assert_eq!(argv(&d, &["src/a_test.ts"], false), vec![v(&["deno", "test", "--allow-read", "./src/a_test.ts"])]);
    }

    #[test]
    fn vitest_filter_for_dash_named_file_is_dot_slash() {
        // Real vitest 1, 2, 3 and 5: `./-x.test.js` selects the file, `/-x.test.js` finds no test files.
        let vt = runner(Flavor::Vitest, "", all_peers(&[Flavor::Vitest]));
        assert_eq!(argv(&vt, &["-x.test.js"], false), vec![v(&["npx", "vitest", "run", "./-x.test.js"])]);
    }

    #[test]
    fn node_test_args_escape_globs() {
        let n = runner(Flavor::NodeTest, "", all_peers(&[Flavor::NodeTest]));
        assert_eq!(argv(&n, &["test/b[1].js", "-x.js"], false), vec![v(&["node", "--test", "test/b[[]1?.js", "/repo/-x.js"])]);
    }

    #[test]
    fn plain_scripts_run_one_by_one_as_the_project_starts_them() {
        let script = |rel: &str, args: &[&str]| crate::nodescripts::NodeScript { rel: rel.into(), cwd: "pkg".into(), env: vec![], flags: v(&["--no-warnings"]), args: v(args) };
        let mut peers = all_peers(&[Flavor::NodeScript]);
        peers.scripts = vec![script("pkg/tests/a.js", &["--fast"]), script("pkg/-b.test.js", &[])];
        let j = runner(Flavor::NodeScript, "pkg", peers);
        assert_eq!(argv(&j, &["pkg/tests/a.js"], false), vec![v(&["node", "--no-warnings", "tests/a.js", "--fast"])]);
        assert_eq!(argv(&j, &[], true), vec![v(&["node", "--no-warnings", "tests/a.js", "--fast"]), v(&["node", "--no-warnings", "./-b.test.js"])]);
        assert!(j.extract("pkg/tests/a.js", "require('../src');").is_test && !j.extract("pkg/tests/c.test.js", "").is_test, "only what something starts");
    }

    #[test]
    fn node_test_files_without_a_package_run_from_the_repository_root() {
        let mut peers = all_peers(&[Flavor::NodeTest]);
        peers.loose = Some([".github/scripts/a.test.mjs".to_string()].into());
        let j = runner(Flavor::NodeTest, ".github", peers);
        let c = j.run_commands(&[".github/scripts/a.test.mjs".to_string()], false);
        assert_eq!((c[0].cwd.as_str(), c[0].argv.clone()), ("", v(&["node", "--test", ".github/scripts/a.test.mjs"])));
        assert_eq!(j.run_commands(&[], true), c, "a full run names the files as well");
    }

    #[test]
    fn tape_runs_the_files_its_script_names_with_the_same_program() {
        let d = tempfile::tempdir().unwrap();
        let pkg = serde_json::json!({"scripts": {"test": "babel-tape-runner -r ./hook.js ./test/test-*.js | tap-spec"}});
        let peers = crate::jsrunners::detect(d.path(), "pkg", &["package.json".to_string()], &pkg, &[], true, &Default::default());
        assert_eq!(peers.flavors, [Flavor::Tape]);
        let j = runner(Flavor::Tape, "pkg", peers);
        assert!(j.extract("pkg/test/test-base.js", "import test from 'tape';").is_test && !j.extract("pkg/test/requires.js", "").is_test);
        assert_eq!(argv(&j, &["pkg/test/test-base.js"], false), vec![v(&["npx", "babel-tape-runner", "-r", "./hook.js", "test/test-base.js"])]);
        assert_eq!(argv(&j, &[], true), vec![v(&["npx", "babel-tape-runner", "-r", "./hook.js", "test/test-*.js"])]);
        let none = crate::jsrunners::detect(d.path(), "pkg", &["package.json".to_string()], &serde_json::json!({"scripts": {"test": "node x.js | tape-run"}}), &[], true, &Default::default());
        assert!(none.flavors.is_empty(), "{:?}", none.flavors);
    }

    #[test]
    fn mocha_args_are_literal_paths_through_npx() {
        let m = runner(Flavor::Mocha, "api", all_peers(&[Flavor::Mocha]));
        assert_eq!(argv(&m, &["api/test/a.js"], false), vec![v(&["npx", "mocha", "test/a.js"])]);
        let mut pnpm = runner(Flavor::Mocha, "", all_peers(&[Flavor::Mocha]));
        pnpm.prefix = v(&["pnpm", "exec"]);
        assert_eq!(argv(&pnpm, &[], true), vec![v(&["pnpm", "exec", "mocha"])]);
    }

    #[test]
    fn cypress_spec_arg_escapes_brackets_and_commas() {
        let c = runner(Flavor::Cypress, "", all_peers(&[Flavor::Cypress]));
        assert_eq!(argv(&c, &["cypress/e2e/[id], a.cy.ts", "cypress/e2e/b.cy.ts"], false), vec![v(&["npx", "cypress", "run", "--spec", "cypress/e2e/[[]id?? a.cy.ts,cypress/e2e/b.cy.ts"])]);
        let mut p = all_peers(&[Flavor::Cypress]);
        p.cy_component = v(&["src/**/*.cy.tsx"]);
        let c = runner(Flavor::Cypress, "", p);
        assert_eq!(
            argv(&c, &["cypress/e2e/a.cy.ts", "src/b.cy.tsx"], false),
            vec![v(&["npx", "cypress", "run", "--spec", "cypress/e2e/a.cy.ts"]), v(&["npx", "cypress", "run", "--component", "--spec", "src/b.cy.tsx"])]
        );
    }

    #[test]
    fn cypress_full_run_includes_component_specs() {
        let mut p = all_peers(&[Flavor::Cypress]);
        p.cy_component = v(&["src/**/*.cy.tsx"]);
        let c = runner(Flavor::Cypress, "", p);
        assert_eq!(argv(&c, &[], true), vec![v(&["npx", "cypress", "run"]), v(&["npx", "cypress", "run", "--component"])]);
        let e = runner(Flavor::Cypress, "", all_peers(&[Flavor::Cypress]));
        assert_eq!(argv(&e, &[], true), vec![v(&["npx", "cypress", "run"])]);
    }

    #[test]
    fn wdio_runs_its_config_with_one_spec_flag_per_file() {
        let w = runner(Flavor::Wdio, "e2e", all_peers(&[Flavor::Wdio]));
        assert_eq!(argv(&w, &["e2e/test/specs/a(1).ts"], false), vec![v(&["npx", "wdio", "run", "wdio.conf.ts", "--spec", "test/specs/a[(]1[)].ts"])]);
    }

    #[test]
    fn cypress_and_wdio_coverage_is_none_and_bun_deno_track_whole_files() {
        let scratch = tempfile::tempdir().unwrap();
        for f in [Flavor::Cypress, Flavor::Wdio] {
            let j = runner(f, "", all_peers(&[f]));
            assert!(j.coverage("a.test.ts", scratch.path(), scratch.path()).is_none(), "{f:?}");
        }
        for f in [Flavor::Bun, Flavor::Deno, Flavor::Cypress, Flavor::Wdio] {
            let j = runner(f, "", all_peers(&[f]));
            assert!(j.units("a.test.ts", "export const a = 1;\n").is_none(), "{f:?} is tracked per file");
        }
        for f in [Flavor::Mocha, Flavor::NodeTest] {
            let j = runner(f, "", all_peers(&[f]));
            let run = j.coverage("test/a.js", scratch.path(), scratch.path()).expect("recorded through V8");
            let env = &run.steps[0].1;
            assert!(env.iter().any(|(k, _)| k == "NODE_V8_COVERAGE"), "{f:?}");
            assert!(j.units("a.js", "export const a = () => 1;\n").is_some());
        }
    }

    #[test]
    fn mocharc_change_is_full_run() {
        for (f, trig) in [
            (Flavor::Mocha, ".mocharc.yml"),
            (Flavor::Cypress, "cypress.config.ts"),
            (Flavor::Cypress, "cypress/support/e2e.ts"),
            (Flavor::Cypress, "web/cypress/fixtures/user.json"),
            (Flavor::Wdio, "wdio.conf.ts"),
            (Flavor::Bun, "bunfig.toml"),
            (Flavor::Deno, "deno.json"),
            (Flavor::Deno, "deno.lock"),
            (Flavor::Deno, "import_map.json"),
        ] {
            let j = runner(f, "", all_peers(&[f]));
            assert!(j.full_run_triggers().iter().any(|g| trimtest_core::glob::matches(g, trig)), "{f:?} {trig}");
        }
    }

    #[test]
    fn a_test_that_loads_code_by_computed_path_depends_on_every_file() {
        let j = runner(Flavor::Bun, "", all_peers(&[Flavor::Bun]));
        let e = j.extract("a.test.ts", "import { test } from 'bun:test';\nconst m = require(process.env.X);\n");
        assert!(e.is_test && e.imports.contains(&"trimtest:any".to_string()));
        let idx = Index { files: ["a.test.ts", "src/x.ts", "src/y.ts"].iter().map(|s| s.to_string()).collect(), ..Default::default() };
        assert!(j.resolve("a.test.ts", "trimtest:any", &idx).is_empty(), "the shared rule lives in select::scan");
        // every runner flavour carries it, not only the newer ones
        for f in [Flavor::Jest, Flavor::Vitest] {
            let j = runner(f, "", all_peers(&[f]));
            let e = j.extract("a.test.ts", "const m = require('../src/' + n);\n");
            assert!(e.is_test && e.imports.contains(&"trimtest:any".to_string()), "{f:?}");
            assert!(!j.extract("a.test.ts", "const m = require('../src/x');\n").imports.contains(&"trimtest:any".to_string()), "{f:?} literal");
        }
        // literal loads stay precise
        assert!(!j.extract("a.test.ts", "import { test } from 'bun:test';\nimport './src/x';\n").imports.contains(&"trimtest:any".to_string()));
    }

    #[test]
    fn a_test_that_starts_other_processes_depends_on_every_file() {
        // Found by benching nanoid: `bin.test.js` runs `node bin/nanoid.js` through `child_process`, a path the import
        // graph never sees, so a fault in the script selected no test at all.
        for f in [Flavor::NodeTest, Flavor::Mocha, Flavor::Bun, Flavor::Jest, Flavor::Vitest] {
            let j = runner(f, "", all_peers(&[f]));
            let src = "import child from 'node:child_process'\nimport { test } from 'node:test'\ntest('cli', () => child.execSync('node bin/x.js'))\n";
            let e = j.extract("test/bin.test.js", src);
            assert!(e.is_test && e.imports.contains(&"trimtest:any".to_string()), "{f:?}");
            let plain = j.extract("test/a.test.js", "import { test } from 'node:test'\nimport '../x.js'\ntest('a', () => {})\n");
            assert!(!plain.imports.contains(&"trimtest:any".to_string()), "{f:?} plain test stays precise");
        }
    }

    #[test]
    fn jest_test_regex_selects_unit_files() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("jest.config.js"), "module.exports = { testRegex: '\\\\.unit\\\\.js$' };").unwrap();
        let rc = crate::jsconfig::runner_config(d.path(), "", &["jest.config.js".to_string()]);
        let mut j = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        j.test_globs = rc.test_globs;
        assert!(j.extract("src/foo.unit.js", "test('x', () => {});\n").is_test);
        assert!(!j.extract("src/foo.js", "export const x = 1;\n").is_test);
    }

    #[test]
    fn jest_test_regex_is_matched_against_the_absolute_path() {
        // Jest tests `testRegex` against the absolute path, so a leading `/` anchor matches.
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("jest.config.js"), "module.exports = { testRegex: '/tests/.*\\\\.unit\\\\.js$' };").unwrap();
        let rc = crate::jsconfig::runner_config(d.path(), "", &["jest.config.js".to_string()]);
        let mut j = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        j.test_globs = rc.test_globs;
        assert!(j.extract("tests/a.unit.js", "test('x', () => {});\n").is_test);
    }

    #[test]
    fn jest_test_regex_counts_a_file_another_runners_config_owns() {
        // Mocha's config names `tests/**/*.js` (so Mocha owns the file), and Jest's testRegex matches it too:
        // Jest's command must still run it, or a change to it selects no Jest test.
        let peers =
            crate::jsrunners::Peers { flavors: vec![Flavor::Jest, Flavor::Mocha], globs: vec![(Flavor::Mocha, vec!["tests/**/*.js".into()])], wdio_conf: "wdio.conf.ts".into(), ..Default::default() };
        let mut j = runner(Flavor::Jest, "", peers.clone());
        j.test_globs = vec![format!("{RE_PREFIX}/tests/.*\\.unit\\.js$")];
        let src = "test('x', () => {});\n";
        assert_eq!(crate::jsrunners::owner(&j.peers, "", "tests/a.unit.js", src, false, &j.test_globs), Some(Flavor::Mocha));
        assert!(j.extract("tests/a.unit.js", src).is_test, "Jest's testRegex names the file");
    }

    #[test]
    fn test_regex_anchored_to_the_absolute_path_selects_the_file() {
        // Jest matches `testRegex` against the absolute path: `^/.+/checks/` matches `/repo/checks/a.js` only.
        let mut j = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        j.test_globs = vec![format!("{RE_PREFIX}^/.+/checks/.*\\.js$")];
        assert!(j.extract("checks/a.js", "test('x', () => {});\n").is_test);
    }

    /// A `re:` test pattern matches the absolute path, so a moved project must not reuse extractions made where it
    /// was. A project with only plain globs has no such dependence, and its key does not change when it moves.
    #[test]
    fn a_regex_test_pattern_keys_the_absolute_root() {
        let mut j = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        j.test_globs = vec![format!("{RE_PREFIX}^/repo/tests/")];
        let before = j.discovery_key();
        j.abs = PathBuf::from("/elsewhere");
        assert_ne!(before, j.discovery_key(), "a moved project with a regex pattern must rebuild its extractions");
        let mut plain = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        plain.test_globs = vec!["tests/**/*.test.js".to_string()];
        let here = plain.discovery_key();
        plain.abs = PathBuf::from("/elsewhere");
        assert_eq!(here, plain.discovery_key(), "plain globs do not depend on where the project lives");
    }

    #[test]
    fn discovery_key_includes_the_aliases() {
        // `extract` adds `ANY` for an import an unreadable alias may cover, so an alias change must drop cached extractions.
        let mut j = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        let before = j.discovery_key();
        j.aliases = vec![(String::new(), vec![UNREADABLE.to_string()])];
        assert_ne!(before, j.discovery_key());
    }

    #[test]
    fn unreadable_jest_mapper_keys_cover_relative_imports() {
        // A computed `moduleNameMapper` key may map `./stub` to anything, so relative imports are covered too.
        let (_d, aliases) = with_config(&[("jest.config.js", "module.exports = { moduleNameMapper: { [key]: '<rootDir>/src/actual.js' } };")]);
        let mut j = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        j.aliases = aliases;
        assert!(j.extract("a.test.js", "import './stub';\n").imports.contains(&ANY.to_string()));
    }

    #[test]
    fn a_delegated_jest_config_covers_relative_imports() {
        let (_d, aliases) = with_config(&[("jest.config.js", "module.exports = { ...require('./base.js'), testMatch: ['**/*.js'] };")]);
        let mut j = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        j.aliases = aliases;
        assert!(j.extract("a.test.js", "import './stub';\n").imports.contains(&ANY.to_string()));
    }

    #[test]
    fn jest_regex_does_not_drop_a_file_mocha_selects_by_its_default_folder() {
        // `test/a.unit.js` matches Jest's testRegex and sits in Mocha's default folder: both runs must select it.
        let peers = all_peers(&[Flavor::Jest, Flavor::Mocha]);
        let src = "test('x', () => {});\n";
        let mut mocha = runner(Flavor::Mocha, "", peers.clone());
        mocha.test_globs = vec![format!("{RE_PREFIX}\\.unit\\.js$")];
        let mut jest = runner(Flavor::Jest, "", peers);
        jest.test_globs = mocha.test_globs.clone();
        assert!(mocha.extract("test/a.unit.js", src).is_test, "Mocha's default folder names the file");
        assert!(jest.extract("test/a.unit.js", src).is_test, "Jest's testRegex names the file");
    }

    #[test]
    fn vitest_config_with_computed_test_match_runs_the_full_suite() {
        // Same marker as Jest's: the reader could not tell which files the config selects.
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("vitest.config.ts"), "export default { test: { testMatch: pick() } };\n").unwrap();
        let rc = crate::jsconfig::runner_config(d.path(), "", &["vitest.config.ts".to_string()]);
        let mut j = runner(Flavor::Vitest, "", all_peers(&[Flavor::Vitest]));
        j.test_globs = rc.test_globs;
        assert!(j.run_all_reason(3).is_some());
    }

    #[test]
    fn computed_test_regex_runs_the_full_suite() {
        let mut j = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        assert!(j.run_all_reason(3).is_none());
        j.test_globs = vec![crate::jsconfig::UNREADABLE_TESTS.to_string()];
        assert!(j.run_all_reason(3).is_some());
    }

    fn with_config(files: &[(&str, &str)]) -> (tempfile::TempDir, Vec<(String, Vec<String>)>) {
        let d = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(d.path().join(name), text).unwrap();
        }
        let aliases = crate::jsconfig::load_tsconfig(d.path(), "").aliases;
        (d, aliases)
    }

    #[test]
    fn vite_alias_resolves_bare_imports_to_files() {
        let (_d, aliases) = with_config(&[("vite.config.ts", "export default { resolve: { alias: { '@': path.resolve(__dirname, './src') } } };\n")]);
        let mut j = runner(Flavor::Vitest, "", all_peers(&[Flavor::Vitest]));
        j.aliases = aliases;
        let idx = Index { files: ["src/utils.ts", "a.test.ts"].iter().map(|s| s.to_string()).collect(), ..Default::default() };
        assert_eq!(j.resolve("a.test.ts", "@/utils", &idx), v(&["src/utils.ts"]));
    }

    #[test]
    fn jest_module_name_mapper_resolves_bare_imports_to_files() {
        let (_d, aliases) = with_config(&[("jest.config.js", "module.exports = { moduleNameMapper: { '^@/(.*)$': '<rootDir>/src/$1' }, modulePaths: ['<rootDir>/lib'] };\n")]);
        let mut j = runner(Flavor::Jest, "", all_peers(&[Flavor::Jest]));
        j.aliases = aliases;
        let idx = Index { files: ["src/utils.ts", "lib/helper.ts", "a.test.ts"].iter().map(|s| s.to_string()).collect(), ..Default::default() };
        assert_eq!(j.resolve("a.test.ts", "@/utils", &idx), v(&["src/utils.ts"]));
        assert_eq!(j.resolve("a.test.ts", "helper", &idx), v(&["lib/helper.ts"]));
    }

    #[test]
    fn an_alias_map_that_cannot_be_read_depends_on_every_file_for_the_specifiers_it_might_cover() {
        let (_d, aliases) = with_config(&[("vite.config.ts", "import { aliasMap } from './aliases';\nexport default { resolve: { alias: aliasMap } };\n")]);
        let mut j = runner(Flavor::Vitest, "", all_peers(&[Flavor::Vitest]));
        j.aliases = aliases;
        let e = j.extract("a.test.ts", "import { x } from 'lodash';\nimport { y } from './b';\n");
        assert!(e.imports.contains(&"trimtest:any".to_string()));
        let e = j.extract("a.test.ts", "import { y } from './b';\n");
        assert!(!e.imports.contains(&"trimtest:any".to_string()), "a relative import is not covered by a bare-specifier alias");
    }

    #[test]
    fn deno_import_map_entries_resolve_to_files() {
        let mut d = runner(Flavor::Deno, "", all_peers(&[Flavor::Deno]));
        d.exact_imports = vec![("lib".into(), "lib/mod.ts".into())];
        d.aliases = vec![("@/".into(), vec!["src".into()])];
        let idx = Index { files: ["lib/mod.ts", "src/a.ts"].iter().map(|s| s.to_string()).collect(), ..Default::default() };
        assert_eq!(d.resolve("x_test.ts", "lib", &idx), v(&["lib/mod.ts"]));
        assert_eq!(d.resolve("x_test.ts", "@/a.ts", &idx), v(&["src/a.ts"]));
        assert!(d.resolve("x_test.ts", "jsr:@std/assert", &idx).is_empty());
    }

    #[test]
    fn requiring_the_package_root_resolves_to_its_entry_file() {
        // `require('..')` from `test/x.js` names the project directory itself (found by benching jshttp/negotiator:
        // the resolved path is empty, so no edge was made and every source file looked untested).
        let m = runner(Flavor::Mocha, "", all_peers(&[Flavor::Mocha]));
        let idx = Index { files: ["index.js", "lib/a.js", "test/x.js", "package.json"].iter().map(|s| s.to_string()).collect(), ..Default::default() };
        for spec in ["..", "../", "../."] {
            assert_eq!(m.resolve("test/x.js", spec, &idx), v(&["index.js"]), "{spec}");
        }
        assert_eq!(m.resolve("x.js", ".", &idx), v(&["index.js"]));
        // a directory with a package.json and no index file: its `main` is unknown here, so every file below it counts
        let idx = Index { files: ["pkg/package.json", "pkg/main.js", "pkg/lib/z.js", "test/x.js"].iter().map(|s| s.to_string()).collect(), ..Default::default() };
        let got = m.resolve("test/x.js", "../pkg", &idx);
        assert!(got.contains(&"pkg/main.js".to_string()) && got.contains(&"pkg/lib/z.js".to_string()), "{got:?}");
        // an ordinary missing target stays unresolved
        assert!(m.resolve("test/x.js", "./nope", &idx).is_empty());
    }

    #[test]
    fn mocha_setup_files_are_loaded_by_every_test() {
        let mut m = runner(Flavor::Mocha, "", all_peers(&[Flavor::Mocha]));
        m.setup_files = vec!["test/setup.js".into()];
        let e = m.extract("test/a.js", "describe('a', () => {});\n");
        assert!(e.is_test && e.imports.contains(&"setup:test/setup.js".to_string()));
    }

    #[test]
    fn bun_and_deno_measure_through_lcov_and_refuse_filtering_configs() {
        let d = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let bun = runner(Flavor::Bun, "", all_peers(&[Flavor::Bun]));
        let run = bun.coverage("src/a.test.ts", d.path(), scratch.path()).expect("bun is measured");
        let argv = &run.steps[0].0.argv;
        assert_eq!(argv[..2], ["bun", "test"]);
        assert!(argv.contains(&"--coverage".to_string()) && argv.contains(&"--coverage-reporter=lcov".to_string()), "{argv:?}");
        assert!(argv.iter().any(|a| a.starts_with("--coverage-dir=")) && argv.contains(&"./src/a.test.ts".to_string()), "{argv:?}");
        std::fs::write(d.path().join("bunfig.toml"), "[test]\ncoveragePathIgnorePatterns = [\"src/gen\"]\n").unwrap();
        assert!(bun.coverage("src/a.test.ts", d.path(), scratch.path()).is_none(), "an ignore pattern would hide executed files");

        let mut peers = all_peers(&[Flavor::Deno]);
        peers.deno_flags = v(&["--allow-read"]);
        let deno = runner(Flavor::Deno, "", peers);
        let run = deno.coverage("src/a_test.ts", d.path(), scratch.path()).expect("deno is measured");
        assert_eq!(run.steps.len(), 2, "run, then export the profile as lcov");
        assert!(run.steps[0].0.argv.iter().any(|a| a.starts_with("--coverage=")) && run.steps[0].0.argv.contains(&"--allow-read".to_string()));
        assert_eq!(run.steps[1].0.argv[..3], ["deno", "coverage", "--lcov"]);
    }

    #[test]
    fn lcov_measurement_keeps_the_test_file_and_untraceable_files_and_treats_a_missing_report_as_untraceable() {
        let (d, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for (p, c) in [("src/a.ts", "export const f = () => 1;\n"), ("src/k.ts", "export const K = 'v';\n"), ("src/data.json", "{}")] {
            std::fs::create_dir_all(d.path().join(p).parent().unwrap()).unwrap();
            std::fs::write(d.path().join(p), c).unwrap();
        }
        let bun = runner(Flavor::Bun, "", all_peers(&[Flavor::Bun]));
        let run = bun.coverage("src/a.test.ts", d.path(), scratch.path()).unwrap();
        (run.before)();
        assert!((run.parse)().unwrap().unmapped, "no lcov file");
        std::fs::write(scratch.path().join("lcov/lcov.info"), "SF:src/a.ts\nDA:1,3\nend_of_record\n").unwrap();
        let c = (run.parse)().unwrap();
        assert!(!c.unmapped && c.files.contains("src/a.ts") && c.files.contains("src/a.test.ts"), "{:?}", c.files);
        assert!(c.opaque.contains("src/k.ts") && c.opaque.contains("src/data.json") && !c.opaque.contains("src/a.ts"), "{:?}", c.opaque);
    }

    #[test]
    fn bun_and_deno_tests_that_start_programs_are_spotted() {
        let bun = runner(Flavor::Bun, "", all_peers(&[Flavor::Bun]));
        let deno = runner(Flavor::Deno, "", all_peers(&[Flavor::Deno]));
        assert!(bun.spawns_processes("const p = Bun.spawn(['ls']);") && bun.spawns_processes("await Bun.$`ls`;"));
        assert!(deno.spawns_processes("new Deno.Command('ls').outputSync();") && deno.spawns_processes("const w = new Worker(url);"));
        assert!(!deno.spawns_processes("Deno.test('x', () => {});"));
    }

    /// The `file://` URL V8 reports for `rel` under `root`: `/` separators and a `/`-prefixed drive, the
    /// form Node writes even on Windows (`file:///C:/x`), so the report stays valid JSON there.
    fn v8_url(root: &str, rel: &str) -> String {
        let mut root = root.replace('\\', "/");
        if !root.starts_with('/') {
            root.insert(0, '/');
        }
        format!("file://{root}/{rel}")
    }

    /// A Windows root must survive the trip into the JSON report: a raw `\` is an invalid escape, and the
    /// URL has to map back to the repo-relative path.
    #[test]
    fn a_windows_root_makes_a_v8_url_that_parses_and_maps_back() {
        let url = v8_url(r"C:\Users\x", "src/a.js");
        let json = format!(r#"{{"result":[{{"url":"{url}","functions":[]}}]}}"#);
        assert!(serde_json::from_str::<serde_json::Value>(&json).is_ok(), "{json}");
        assert_eq!(crate::cov::locate_in_root("C:/Users/x", "C:/Users/x", &url, true).as_deref(), Some("src/a.js"), "{url}");
    }

    /// Run `coverage()` for `f` over a project holding `files`, with `urls` reported by V8 as the scripts that ran.
    fn v8_recording(f: Flavor, files: &[(&str, &str)], urls: &[&str]) -> Covered {
        let d = tempfile::tempdir().unwrap();
        for (rel, text) in files {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        let scratch = tempfile::tempdir().unwrap();
        let mut j = runner(f, "", all_peers(&[f]));
        j.abs = d.path().to_path_buf();
        let run = j.coverage("test/a.test.js", d.path(), scratch.path()).unwrap();
        (run.before)();
        let root = d.path().display().to_string();
        let scripts: Vec<String> = urls.iter().map(|u| format!("{{\"url\":\"{}\",\"functions\":[{{\"functionName\":\"f\",\"ranges\":[{{\"count\":1}}]}}]}}", v8_url(&root, u))).collect();
        std::fs::write(scratch.path().join("v8/coverage-1.json"), format!("{{\"result\":[{}]}}", scripts.join(","))).unwrap();
        (run.parse)().unwrap()
    }

    #[test]
    fn a_v8_recording_keeps_the_non_script_files_a_test_may_load() {
        // V8 reports scripts only: a JSON or CSS file the test reads or imports leaves no trace, so editing it
        // must still select the test (the opaque files are intersected with the test's static closure).
        let cov = v8_recording(Flavor::Mocha, &[("src/a.js", "exports.f = () => 1;\n"), ("src/data.json", "{}"), ("src/style.css", "a{}")], &["src/a.js"]);
        assert!(cov.opaque.contains("src/data.json") && cov.opaque.contains("src/style.css"), "{:?}", cov.opaque);
        assert!(!cov.opaque.contains("src/a.js"));
    }

    #[test]
    fn a_v8_recording_of_build_output_credits_the_source() {
        let cov = v8_recording(Flavor::Mocha, &[("pkg/dist/index.js", "exports.f = () => 1;\n"), ("pkg/src/index.ts", "export const f = () => 1;\n")], &["pkg/dist/index.js"]);
        assert!(cov.files.contains("pkg/src/index.ts"), "{:?}", cov.files);
    }

    #[test]
    fn typescript_is_opaque_when_the_runner_typechecks() {
        let ts = ("src/types.ts", "export type T = number;\n");
        let jest = v8_recording(Flavor::Jest, &[("package.json", "{\"devDependencies\":{\"ts-jest\":\"1\"}}"), ("src/a.js", "exports.f = () => 1;\n"), ts], &["src/a.js"]);
        assert!(jest.opaque.contains("src/types.ts"), "{:?}", jest.opaque);
        let plain = v8_recording(Flavor::Jest, &[("package.json", "{}"), ("src/a.js", "exports.f = () => 1;\n"), ts], &["src/a.js"]);
        assert!(!plain.opaque.contains("src/types.ts"), "{:?}", plain.opaque);
        // Vitest checks types in a process of its own, ts-jest as it loads each file.
        assert!(jest.checked.is_empty() && plain.checked.is_empty());
        let config = ("vitest.config.ts", "export default { test: { typecheck: { enabled: true } } };\n");
        let vitest = v8_recording(Flavor::Vitest, &[config, ("src/a.ts", "export const f = () => 1;\n"), ("src/data.json", "{}"), ts], &["src/a.ts"]);
        assert!(vitest.checked.contains("src/types.ts") && !vitest.checked.contains("src/data.json"), "{:?}", vitest.checked);
        assert!(vitest.opaque.contains("src/data.json"));
    }

    #[test]
    fn a_type_check_is_apart_only_when_nothing_else_reads_the_types() {
        let apart = |flavor: Flavor, text: &str| {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join("vitest.config.ts"), text).unwrap();
            let mut a = runner(flavor, "", all_peers(&[flavor]));
            a.abs = d.path().to_path_buf();
            a.checks_types_apart(&BTreeMap::new())
        };
        let check = "export default { test: { typecheck: { enabled: true } } };\n";
        assert!(apart(Flavor::Vitest, check));
        assert!(!apart(Flavor::Jest, check));
        assert!(!apart(Flavor::Vitest, "export default { plugins: [vue()], test: { typecheck: { enabled: true } } };\n"));
        assert!(!apart(Flavor::Vitest, "export default { test: {} };\n"), "no check at all");
    }

    /// The functions V8 lists for one load of a module, as (depth, name, called).
    fn load(list: &[(u8, &str, bool)]) -> Vec<(u8, String, bool)> {
        list.iter().map(|(d, n, c)| (*d, n.to_string(), *c)).collect()
    }

    const DEFINITIONS: &str = "export const A = define('A', (x) => {\n  x.a = 1;\n});\nexport const B = define('B', (x) => {\n  x.b = 1;\n});\nfunction help() {}\n";

    fn callbacks_run(flavor: Flavor, rel: &str, src: &str, loads: &[Vec<(u8, String, bool)>]) -> Option<Vec<String>> {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(rel), src).unwrap();
        let mut names = FuncNames { ran: ["help".to_string()].into(), all: ["help".to_string()].into(), outer: loads.to_vec() };
        place_callbacks(flavor, d.path(), rel, &mut names);
        let units: Vec<Unit> = js_units(Lang::from_path(rel).unwrap(), src).unwrap().into_iter().map(crate::util::raw_unit).collect();
        trimtest_core::executed_by_name(&units, &names)
    }

    #[test]
    fn a_callback_that_did_not_run_is_told_from_one_that_did() {
        let v = |x: &[&str]| Some(x.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let all = v(&["n:A>1", "n:B>1", "help"]);
        // Vitest: a wrapper, a getter for each of the two exports, then the module's own functions.
        let vitest = |b: bool, tail: &str| load(&[(1, "", true), (2, "", true), (2, "", true), (2, "", false), (2, "", b), (2, tail, true)]);
        assert_eq!(callbacks_run(Flavor::Vitest, "a.ts", DEFINITIONS, &[vitest(true, "help")]), v(&["n:B>1", "help"]));
        // Loaded twice (two Vitest projects): run in either is run.
        assert_eq!(callbacks_run(Flavor::Vitest, "a.ts", DEFINITIONS, &[vitest(false, "help"), vitest(true, "help")]), v(&["n:B>1", "help"]));
        assert_eq!(callbacks_run(Flavor::Vitest, "a.ts", DEFINITIONS, &[vitest(false, "help")]), v(&["help"]));
        // A made-up name for the first callback, as on zod.
        let mut inferred = vitest(true, "help");
        inferred[3].1 = "__vite_ssr_import_0__.define.check".into();
        assert_eq!(callbacks_run(Flavor::Vitest, "a.ts", DEFINITIONS, &[inferred]), v(&["n:B>1", "help"]));
        // Anything that does not line up: every callback counts as run.
        assert_eq!(callbacks_run(Flavor::Vitest, "a.ts", DEFINITIONS, &[vitest(true, "renamed")]), all);
        assert_eq!(callbacks_run(Flavor::Vitest, "a.ts", DEFINITIONS, &[vitest(true, "help"), vitest(true, "help")[..5].to_vec()]), all);
        assert_eq!(callbacks_run(Flavor::Vitest, "a.ts", &format!("{DEFINITIONS}class C {{}}\n"), &[vitest(true, "help")]), all);
        assert_eq!(callbacks_run(Flavor::Vitest, "a.ts", DEFINITIONS, &[]), all);
        // Jest rewrites the module in its own way.
        assert_eq!(callbacks_run(Flavor::Jest, "a.ts", DEFINITIONS, &[vitest(true, "help")]), all);
        // Node runs plain JavaScript as it is.
        let node = load(&[(1, "", true), (1, "", false), (1, "help", true)]);
        assert_eq!(callbacks_run(Flavor::Mocha, "a.js", DEFINITIONS, std::slice::from_ref(&node)), v(&["n:A>1", "help"]));
        assert_eq!(callbacks_run(Flavor::Mocha, "a.ts", DEFINITIONS, &[node]), all);
    }

    #[test]
    fn types_matter_unless_vitest_only_removes_them() {
        let matter = |flavor: Flavor, files: &[(&str, &str)]| {
            let d = tempfile::tempdir().unwrap();
            for (rel, text) in files {
                std::fs::create_dir_all(d.path().join(rel).parent().unwrap()).unwrap();
                std::fs::write(d.path().join(rel), text).unwrap();
            }
            let mut a = runner(flavor, "", all_peers(&[flavor]));
            a.abs = d.path().to_path_buf();
            a.types_matter(&files.iter().map(|(rel, text)| (rel.to_string(), text.to_string())).collect())
        };
        let config = ("vitest.config.ts", "export default { test: { include: ['a.test.ts'] } };\n");
        assert!(!matter(Flavor::Vitest, &[config]));
        assert!(!matter(Flavor::Vitest, &[config, ("tsconfig.json", "{\"extends\": \"./base.json\"}"), ("base.json", "{}")]));
        assert!(matter(Flavor::Jest, &[]));
        assert!(matter(Flavor::Mocha, &[]));
        for text in ["export default { test: { typecheck: { enabled: true } } }", "export default { plugins: [vue()] }", "import base from './base';\nexport default base"] {
            assert!(matter(Flavor::Vitest, &[("vitest.config.ts", text)]), "{text}");
        }
        // Type metadata is kept for decorated code only.
        let metadata = [("pkg/tsconfig.json", "{\"extends\": \"../base.json\"}"), ("base.json", "{\"compilerOptions\":{\"emitDecoratorMetadata\":true}}")];
        let (decorated, plain) = (("a.ts", "@Injectable()\nexport class A { constructor(b: B) {} }\n"), ("a.ts", "/** @deprecated */\nexport class A {}\n"));
        assert!(matter(Flavor::Vitest, &[config, metadata[0], metadata[1], decorated]));
        assert!(!matter(Flavor::Vitest, &[config, metadata[0], metadata[1], plain]));
        assert!(!matter(Flavor::Vitest, &[config, decorated]));
        assert!(matter(Flavor::Vitest, &[config, ("tsconfig.json", "{\"extends\": \"some-preset\"}"), decorated]));
    }
}
