use crate::util::*;
use trimtest_core::adapter::{join, normalize, parent, under_root};
use std::path::Path;
use trimtest_core::{hash_str, Adapter, Command, Covered, CoverageRun, Extracted, FuncNames, Index, Unit, UnitKind};
use crate::jsconfig::WsPkg;
use trimtest_graph::{js_imports, js_units, token_stream, Lang, RawKind};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flavor {
    Jest,
    Vitest,
    Playwright,
}

pub struct Js {
    pub root: String,
    pub flavor: Flavor,
    /// Directories (repo-relative) holding Playwright specs. Unit runners skip these.
    pub e2e_dirs: Vec<String>,
    /// tsconfig `paths`: (prefix, replacement dirs) with the trailing `*` removed.
    pub aliases: Vec<(String, Vec<String>)>,
    /// Both Jest and Vitest are configured here: each test file belongs to exactly one of them.
    pub peer_unit_runner: bool,
    /// Launcher prefix (`pnpm exec`, `yarn`, `bunx`); empty = `npx`.
    pub prefix: Vec<String>,
    /// tsconfig `baseUrl` (repo-relative): bare specifiers are also tried against it.
    pub base_url: Option<String>,
    /// Workspace packages (`@org/shared` -> packages/shared).
    pub workspace: Vec<WsPkg>,
    /// Workspace member directories outside this project that it can import from; their sources
    /// are part of the graph (never their tests).
    pub extra_dirs: Vec<String>,
    /// Extra test-file globs from jest/vitest config.
    pub test_globs: Vec<String>,
    /// Setup files every test loads (a change there affects every test).
    pub setup_files: Vec<String>,
}

/// Does this test source use Vitest (imports it, or uses the `vi` global)?
fn uses_vitest(src: &str) -> bool {
    src.contains("from 'vitest'") || src.contains("from \"vitest\"") || src.contains("require('vitest')") || src.contains("require(\"vitest\")") || src.contains("vi.fn(") || src.contains("vi.mock(") || src.contains("vi.spyOn(")
}

const EXTS: &[&str] = &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"];
/// Single-file components and assets that scripts import: tracked so a change reaches importers.
const OTHER_EXTS: &[&str] = &["vue", "svelte", "astro", "json", "css", "scss", "sass", "less", "graphql", "gql"];

fn tracked(rel: &str) -> bool {
    let e = ext(rel);
    (EXTS.contains(&e) || OTHER_EXTS.contains(&e)) && !matches!(file_name(rel), "package-lock.json" | "npm-shrinkwrap.json")
}

/// Imports of a non-script file: `<script>` blocks of components, `@import` in stylesheets.
fn other_imports(rel: &str, src: &str) -> Vec<String> {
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

fn is_test_candidate(rel: &str, flavor: Flavor) -> bool {
    let n = file_name(rel);
    let suffix = n.contains(".test.") || n.contains(".spec.");
    // Jest also runs every file under __tests__; Vitest and Playwright only match by name.
    suffix || (flavor == Flavor::Jest && (rel.contains("/__tests__/") || rel.starts_with("__tests__/")))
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
        })
    }

    fn in_e2e(&self, rel: &str) -> bool {
        self.e2e_dirs.iter().any(|d| under_root(d, rel))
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
            let i = format!("{p}/index.{e}");
            if idx.has(&i) {
                out.push(i);
            }
        }
    }
}

/// The Playwright worker hook (see its header): records the scripts Chromium executes.
const PW_HOOK: &str = include_str!("pw_cov.cjs");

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
        let quoted = hook.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
        let mut node_options = format!("--require \"{quoted}\"");
        if let Ok(existing) = std::env::var("NODE_OPTIONS") {
            node_options = format!("{existing} {node_options}");
        }
        let env = vec![("NODE_OPTIONS".to_string(), node_options), ("TRIMTEST_PW_COV_DIR".to_string(), dir.to_string_lossy().to_string())];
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
                // Not measured (no page, not Chromium, page lost): the spec keeps its static graph.
                if out.pages.is_empty() || out.unsupported || out.incomplete {
                    return Ok(Covered::default());
                }
                let seen = crate::cov::browser_files(&root, &project, &out.pages);
                if seen.unmapped {
                    eprintln!("  {spec}: could not trace {} to a repository file (use a dev server or build with source maps)", seen.untraced.join(", "));
                }
                let mut cov = Covered { extends_static: true, unmapped: seen.unmapped || out.worker, files: seen.files, ..Default::default() };
                cov.files.insert(spec.clone());
                Ok(cov)
            }),
        })
    }
}

impl Adapter for Js {
    fn name(&self) -> String {
        let f = match self.flavor {
            Flavor::Jest => "jest",
            Flavor::Vitest => "vitest",
            Flavor::Playwright => "playwright",
        };
        if self.root.is_empty() { f.into() } else { format!("{f}@{}", self.root) }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        tracked(rel) && (under_root(&self.root, rel) || self.extra_dirs.iter().any(|d| under_root(d, rel)))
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
        // Tests belong to this project only; workspace siblings are sources here.
        let candidate = under_root(&self.root, rel) && (is_test_candidate(rel, self.flavor) || self.test_globs.iter().any(|g| trimtest_core::glob::matches(g, rel)));
        let is_test = match self.flavor {
            Flavor::Playwright => candidate && self.in_e2e(rel),
            Flavor::Vitest if self.peer_unit_runner => candidate && !self.in_e2e(rel) && uses_vitest(src),
            Flavor::Jest if self.peer_unit_runner => candidate && !self.in_e2e(rel) && !uses_vitest(src),
            _ => candidate && !self.in_e2e(rel),
        };
        if is_test {
            imports.extend(self.setup_files.iter().map(|p| format!("setup:{p}")));
        }
        Extracted { imports, provides: vec![], is_test, reads: vec![] }
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        if self.flavor == Flavor::Playwright {
            return None;
        }
        Some(
            js_units(Lang::from_path(rel)?, src)?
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
    fn records_test_file(&self) -> bool {
        true
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        crate::util::tool_output(&["node", "--version"], &abs_root.join(&self.root))
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| {
            regex::Regex::new(r#"child_process|\bexeca\b|\bcross-spawn\b|\bnew\s+Worker\s*\(|worker_threads|\bcluster\.fork\b|\bshelljs\b|\bzx\b"#).unwrap()
        })
        .is_match(src)
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(p) = spec.strip_prefix("setup:") {
            Self::try_path(p, idx, &mut out);
            out.sort();
            out.dedup();
            return out;
        }
        // `?raw`, `?worker`, `?inline` query suffixes are bundler instructions, not part of the path.
        let spec = spec.split('?').next().unwrap_or(spec);
        if spec.starts_with('.') {
            Self::try_path(&join(parent(from), spec), idx, &mut out);
        } else {
            for (prefix, dirs) in &self.aliases {
                if let Some(rest) = spec.strip_prefix(prefix.as_str()) {
                    for d in dirs {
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
    fn full_run_triggers(&self) -> Vec<String> {
        [
            "package.json", "package-lock.json", "yarn.lock", "pnpm-lock.yaml", "bun.lockb", "bun.lock", "tsconfig*.json",
            "jest.config.*", "vitest.config.*", "vitest.workspace.*", "vite.config.*", "playwright.config.*", "babel.config.*",
            ".babelrc", "*.setup.*", "setupTests.*", "setup-tests.*", "global-setup.*", "global-teardown.*", "__mocks__/", "jest.preset.*", "babel.config.*", ".swcrc",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let launcher: Vec<String> = if self.prefix.is_empty() { vec!["npx".to_string()] } else { self.prefix.clone() };
        let tool: &[&str] = match self.flavor {
            Flavor::Jest => &["jest"],
            Flavor::Vitest => &["vitest", "run"],
            Flavor::Playwright => &["playwright", "test"],
        };
        let mut argv: Vec<String> = launcher.into_iter().chain(tool.iter().map(|s| s.to_string())).collect();
        if !all {
            if self.flavor == Flavor::Jest {
                argv.push("--runTestsByPath".into());
            }
            if self.flavor == Flavor::Playwright {
                // Playwright treats arguments as regular expressions: `[id].spec.ts` or `(auth)/x`
                // would otherwise match nothing.
                argv.extend(rel_args(&self.root, tests).iter().map(|t| regex_escape(t)));
            } else {
                argv.extend(rel_args(&self.root, tests));
            }
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        if self.flavor == Flavor::Playwright {
            return self.playwright_coverage(test, abs_root, scratch);
        }
        // `poolMatchGlobs` overrides `--pool` per file, so forked workers could still lose their coverage.
        if self.flavor == Flavor::Vitest && self.config_mentions(abs_root, "poolMatchGlobs") {
            eprintln!("trimtest: warning: {} sets poolMatchGlobs, which overrides the pool trimtest needs for measuring; using the static graph", self.name());
            return None;
        }
        let dir = scratch.join("v8");
        let env = vec![("NODE_V8_COVERAGE".to_string(), dir.to_string_lossy().to_string())];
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
        Some(CoverageRun {
            before: Box::new(move || {
                let _ = std::fs::remove_dir_all(&d1);
                let _ = std::fs::create_dir_all(&d1);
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

    fn playwright(root: &str) -> Js {
        Js {
            root: root.into(),
            flavor: Flavor::Playwright,
            e2e_dirs: vec![if root.is_empty() { "e2e".into() } else { format!("{root}/e2e") }],
            aliases: vec![],
            peer_unit_runner: false,
            prefix: vec![],
            base_url: None,
            workspace: vec![],
            extra_dirs: vec![],
            test_globs: vec![],
            setup_files: vec![],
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
        assert!(get("NODE_OPTIONS").contains(&*hook.to_string_lossy()), "{env:?}");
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
        // A non-Chromium project, a page that was still open at exit.
        for mark in ["unsupported", "incomplete"] {
            let cov = record(&d, scratch.path(), page, &[mark]);
            assert!(cov.files.is_empty(), "{mark}: {:?}", cov.files);
        }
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
}
