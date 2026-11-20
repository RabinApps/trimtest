use crate::util::*;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use std::path::Path;
use trimtest_core::{hash_str, Adapter, Command, Covered, CoverageRun, Extracted, FuncNames, Index, Unit, UnitKind};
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
}

/// Does this test source use Vitest (imports it, or uses the `vi` global)?
fn uses_vitest(src: &str) -> bool {
    src.contains("from 'vitest'") || src.contains("from \"vitest\"") || src.contains("require('vitest')") || src.contains("require(\"vitest\")") || src.contains("vi.fn(") || src.contains("vi.mock(") || src.contains("vi.spyOn(")
}

const EXTS: &[&str] = &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"];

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
    fn in_e2e(&self, rel: &str) -> bool {
        self.e2e_dirs.iter().any(|d| under_root(d, rel))
    }

    fn try_path(p: &str, idx: &Index, out: &mut Vec<String>) {
        let Some(p) = normalize(p) else { return };
        if idx.has(&p) && EXTS.contains(&ext(&p)) {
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
        EXTS.contains(&ext(rel)) && under_root(&self.root, rel)
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        match Lang::from_path(rel).and_then(|l| token_stream(l, src)) {
            Some(t) => hash_str(&t),
            None => hash_str(src),
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let imports = Lang::from_path(rel).map(|l| js_imports(l, src)).unwrap_or_default();
        let candidate = is_test_candidate(rel, self.flavor);
        let is_test = match self.flavor {
            Flavor::Playwright => candidate && self.in_e2e(rel),
            Flavor::Vitest if self.peer_unit_runner => candidate && !self.in_e2e(rel) && uses_vitest(src),
            Flavor::Jest if self.peer_unit_runner => candidate && !self.in_e2e(rel) && !uses_vitest(src),
            _ => candidate && !self.in_e2e(rel),
        };
        Extracted { imports, provides: vec![], is_test }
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
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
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
        }
        out.sort();
        out.dedup();
        out
    }
    fn full_run_triggers(&self) -> Vec<String> {
        [
            "package.json", "package-lock.json", "yarn.lock", "pnpm-lock.yaml", "bun.lockb", "bun.lock", "tsconfig*.json",
            "jest.config.*", "vitest.config.*", "vitest.workspace.*", "vite.config.*", "playwright.config.*", "babel.config.*",
            ".babelrc", "*.setup.*", "setupTests.*", "setup-tests.*", "global-setup.*", "global-teardown.*",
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
        // Playwright drives a browser; node-side coverage would only restate the static graph.
        if self.flavor == Flavor::Playwright {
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

/// Parse `compilerOptions.paths` / `baseUrl` from tsconfig.json (comments tolerated).
pub fn tsconfig_aliases(root_rel: &str, text: &str) -> Vec<(String, Vec<String>)> {
    let cleaned: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let cleaned = strip_trailing_commas(&cleaned);
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&cleaned) else { return vec![] };
    let opts = &v["compilerOptions"];
    let base = opts["baseUrl"].as_str().unwrap_or(".");
    let base_dir = normalize(&join(root_rel, base)).unwrap_or_default();
    let mut out = Vec::new();
    if let Some(paths) = opts["paths"].as_object() {
        for (k, targets) in paths {
            let prefix = k.trim_end_matches('*').to_string();
            let dirs: Vec<String> = targets
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str())
                .filter_map(|t| normalize(&join(&base_dir, t.trim_end_matches('*'))))
                .collect();
            out.push((prefix, dirs));
        }
    }
    let _ = strip_root;
    out
}

fn strip_trailing_commas(s: &str) -> String {
    let re = regex::Regex::new(r",(\s*[}\]])").unwrap();
    re.replace_all(s, "$1").to_string()
}
