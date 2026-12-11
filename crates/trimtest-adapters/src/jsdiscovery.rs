//! Which files Vitest and Playwright treat as tests, read from their configs.
//!
//! Anything that cannot be read without running the config widens the answer (the default naming
//! rule stays in play, or the whole project runs); it never narrows it.
use crate::util::{ext, file_name};
use std::path::Path;
use trimtest_core::adapter::{join, normalize};
use trimtest_graph::{js_config, js_test_includes, Lang, Lit};

const CONFIG_EXTS: &[&str] = &["ts", "js", "mts", "mjs", "cts", "cjs"];

fn read_config(root: &Path, dir: &str, name: &str) -> Lit {
    let text = std::fs::read_to_string(root.join(join(dir, name))).unwrap_or_default();
    Lang::from_path(name).map(|l| js_config(l, &text)).unwrap_or(Lit::Opaque)
}

fn script(rel: &str) -> bool {
    matches!(ext(rel), "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts")
}

/// The default `include` / `testMatch` of both runners: `*.test.*` and `*.spec.*` scripts.
fn default_name(rel: &str) -> bool {
    let n = file_name(rel);
    script(rel) && (n.contains(".test.") || n.contains(".spec."))
}

/// Our glob engine has no extglobs (`?(c|m)`): such a pattern is unreadable rather than silently empty.
fn usable_glob(g: &str) -> bool {
    !["?(", "+(", "@(", "!(", "*("].iter().any(|x| g.contains(x)) && trimtest_core::glob::validate(g).is_ok()
}

/// Vitest's own default `include` uses `?(a|b)` (zero or one of these): spell out each choice, as our glob
/// engine has no extglobs.
fn expand_optional(g: &str) -> Vec<String> {
    let Some((head, rest)) = g.split_once("?(") else { return vec![g.to_string()] };
    let Some((choices, tail)) = rest.split_once(')').filter(|(c, _)| !c.contains('(')) else { return vec![g.to_string()] };
    std::iter::once("").chain(choices.split('|')).flat_map(|c| expand_optional(&format!("{head}{c}{tail}"))).collect()
}

// ---- Vitest ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct VitestProject {
    /// Repo-relative include globs; `None` = Vitest's default naming rule.
    pub include: Option<Vec<String>>,
    pub exclude: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct VitestRules {
    pub projects: Vec<VitestProject>,
    /// The config file that could not be read, if so: any change then runs the whole suite.
    pub unreadable: Option<String>,
}

impl VitestRules {
    pub fn matches(&self, rel: &str) -> bool {
        let hit = |g: &String| trimtest_core::glob::matches(g, rel);
        script(rel)
            && self.projects.iter().any(|p| {
                !p.exclude.iter().any(|g| trimtest_core::glob::matches_segments(g, rel))
                    && match &p.include {
                        Some(inc) => inc.iter().any(hit),
                        None => default_name(rel),
                    }
            })
    }
}

/// The `test` settings of one config object, before inheritance.
#[derive(Default)]
struct TestBlock {
    include: Option<Vec<String>>,
    exclude: Vec<String>,
    /// Directory `include` is relative to.
    base: Option<String>,
    unreadable: bool,
}

fn strings(v: &Lit) -> (Vec<String>, bool) {
    match v {
        Lit::Str(s) => (vec![s.clone()], true),
        Lit::Array(a) => {
            let out: Vec<String> = a.iter().filter_map(|x| if let Lit::Str(s) = x { Some(s.clone()) } else { None }).collect();
            let all = out.len() == a.len();
            (out, all)
        }
        _ => (vec![], false),
    }
}

fn test_block(config: &Lit) -> TestBlock {
    let mut b = TestBlock { unreadable: !matches!(config, Lit::Object(_)) || config.has_spread(), ..Default::default() };
    let Some(test) = config.get("test") else { return b };
    b.unreadable |= !matches!(test, Lit::Object(_)) || test.has_spread();
    b.base = match test.get("dir").or_else(|| test.get("root")).or_else(|| config.get("root")) {
        Some(Lit::Str(s)) => Some(s.clone()),
        Some(_) => {
            b.unreadable = true;
            None
        }
        None => None,
    };
    if let Some(v) = test.get("include") {
        let (globs, all) = strings(v);
        let globs: Vec<String> = globs.iter().flat_map(|g| expand_optional(g)).collect();
        b.unreadable |= !all || !globs.iter().all(|g| usable_glob(g));
        b.include = Some(globs.into_iter().filter(|g| !g.starts_with('!')).collect());
    }
    // An exclude we cannot read only means fewer files are excluded.
    if let Some(v) = test.get("exclude") {
        b.exclude = strings(v).0.iter().flat_map(|g| expand_optional(g)).filter(|g| usable_glob(g)).collect();
    }
    b
}

/// A block's globs as repo-relative ones, under its `root` / `dir`.
fn anchored(dir: &str, base: Option<&str>, include: Option<Vec<String>>, exclude: Vec<String>) -> VitestProject {
    let at = base.and_then(|b| normalize(&join(dir, b))).unwrap_or_else(|| dir.to_string());
    let anchor = |g: String| join(&at, g.trim_start_matches("./"));
    VitestProject { include: include.map(|i| i.into_iter().map(anchor).collect()), exclude: exclude.into_iter().map(anchor).collect() }
}

/// Rules from `vitest.workspace.*`, `vitest.config.*` or else `vite.config.*`; `None` without such a file.
pub fn vitest_rules(root: &Path, dir: &str, names: &[String]) -> Option<VitestRules> {
    let find = |stem: &str| CONFIG_EXTS.iter().map(|e| format!("{stem}.{e}")).find(|n| names.contains(n));
    let workspace = find("vitest.workspace");
    let name = workspace.clone().or_else(|| find("vitest.config")).or_else(|| find("vite.config"))?;
    let value = read_config(root, dir, &name);
    Some(match read_projects(dir, &value, workspace.is_some()) {
        Some(projects) => VitestRules { projects, unreadable: None },
        None => {
            let config = join(dir, &name);
            eprintln!("trimtest: warning: cannot read which tests `{config}` includes; any change here runs the whole suite");
            VitestRules { projects: vec![VitestProject::default(), VitestProject { include: Some(literal_includes(root, dir, &name)), exclude: vec![] }], unreadable: Some(config) }
        }
    })
}

/// The projects of a config, or `None` when any part that decides discovery needs evaluation.
fn read_projects(dir: &str, value: &Lit, workspace: bool) -> Option<Vec<VitestProject>> {
    let root = test_block(value);
    let nested = value.get("test").and_then(|t| t.get("projects").or_else(|| t.get("workspace")));
    let entries = match (value, nested) {
        (Lit::Array(a), _) if workspace => a,
        (_, Some(Lit::Array(a))) if !workspace => a,
        (_, None) if !workspace => return (!root.unreadable).then(|| vec![anchored(dir, root.base.as_deref(), root.include, root.exclude)]),
        _ => return None,
    };
    entries
        .iter()
        .map(|e| {
            // A string entry names other config files.
            if !matches!(e, Lit::Object(_)) {
                return None;
            }
            let b = test_block(e);
            let extends = match e.get("extends") {
                None => false,
                Some(Lit::Bool(x)) => *x,
                Some(_) => return None,
            };
            if b.unreadable || (extends && root.unreadable) {
                return None;
            }
            let (mut include, mut exclude) = (b.include, b.exclude);
            if extends {
                // Vite merges arrays: an inherited include adds to the project's own.
                if let Some(inherited) = &root.include {
                    include.get_or_insert_with(Vec::new).extend(inherited.iter().cloned());
                }
                exclude.extend(root.exclude.iter().cloned());
            }
            let base = b.base.or_else(|| if extends { root.base.clone() } else { None });
            Some(anchored(dir, base.as_deref(), include, exclude))
        })
        .collect()
}

/// Every `test.include` literal still visible in an unreadable config, so that those tests are at least listed.
fn literal_includes(root: &Path, dir: &str, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(root.join(join(dir, name))).unwrap_or_default();
    Lang::from_path(name).map(|l| js_test_includes(l, &text)).unwrap_or_default().iter().map(|g| join(dir, g.trim_start_matches("./"))).collect()
}

// ---- Playwright -----------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum Pattern {
    Glob(String),
    Regex(regex::Regex),
}

impl Pattern {
    /// `segments`: read a glob the runner's way, for patterns that leave files out.
    fn matches(&self, abs: &str, rel: &str, segments: bool) -> bool {
        // Playwright matches against the absolute path.
        match self {
            Pattern::Glob(g) if segments => trimtest_core::glob::matches_segments(g, rel),
            Pattern::Glob(g) => trimtest_core::glob::matches(g, rel),
            Pattern::Regex(r) => r.is_match(&format!("{abs}/{rel}")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct PwProject {
    /// Repo-relative test directory.
    pub dir: String,
    /// `None` = the default naming rule.
    pub test_match: Option<Vec<Pattern>>,
    pub ignore: Vec<Pattern>,
}

/// One Playwright config file.
#[derive(Clone)]
pub struct PwRules {
    /// File name inside the project directory.
    pub config: String,
    /// Is this the config `playwright test` picks up without `-c`?
    pub default: bool,
    pub projects: Vec<PwProject>,
    /// False when `testDir` / `testMatch` / `projects` needs evaluation.
    pub readable: bool,
    /// The repo root as the runner sees it, for regexes.
    pub abs: String,
    /// What tells this config apart from the directory's others.
    pub label: String,
}

// `abs` is left out: this is part of the discovery key, which must not depend on where the checkout lives.
impl std::fmt::Debug for PwRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PwRules").field("config", &self.config).field("default", &self.default).field("projects", &self.projects).field("readable", &self.readable).field("label", &self.label).finish()
    }
}

impl PwRules {
    /// Is `rel` a spec of this config? Read generously: a match means "run it".
    pub fn matches(&self, rel: &str) -> bool {
        self.claims(rel, false)
    }

    /// The runner's own reading of `testMatch`, for taking a file away from the unit runners.
    pub fn matches_exactly(&self, rel: &str) -> bool {
        self.claims(rel, true)
    }

    fn claims(&self, rel: &str, segments: bool) -> bool {
        script(rel)
            && self.projects.iter().any(|p| {
                trimtest_core::adapter::under_root(&p.dir, rel)
                    && !p.ignore.iter().any(|g| g.matches(&self.abs, rel, true))
                    && match &p.test_match {
                        Some(m) => m.iter().any(|g| g.matches(&self.abs, rel, segments)),
                        None => default_name(rel),
                    }
            })
    }
}

/// `local` for `playwright.local.config.ts`.
fn short_label(config: &str) -> String {
    let n = config.strip_prefix("playwright.").unwrap_or(config);
    n.split(".config.").next().filter(|l| *l != n && !l.is_empty()).map(String::from).unwrap_or_else(|| config.to_string())
}

pub fn is_pw_config(name: &str) -> bool {
    name.strip_prefix("playwright.").and_then(|r| r.rsplit_once('.')).map(|(stem, e)| CONFIG_EXTS.contains(&e) && (stem == "config" || stem.ends_with(".config"))).unwrap_or(false)
}

fn patterns(v: &Lit) -> Option<Vec<Pattern>> {
    let items: Vec<&Lit> = match v {
        Lit::Array(a) => a.iter().collect(),
        one => vec![one],
    };
    items
        .into_iter()
        .map(|i| match i {
            Lit::Str(g) if usable_glob(g) => Some(Pattern::Glob(if g.starts_with("**/") { g.clone() } else { format!("**/{g}") })),
            Lit::Regex(p, flags) => regex::RegexBuilder::new(&p.replace("\\/", "/")).case_insensitive(flags.contains('i')).build().ok().map(Pattern::Regex),
            _ => None,
        })
        .collect()
}

/// Every Playwright config of a directory, the default one first.
pub fn playwright_configs(root: &Path, dir: &str, names: &[String], declared: &trimtest_core::config::Playwright) -> Vec<PwRules> {
    let default = CONFIG_EXTS.iter().map(|e| format!("playwright.config.{e}")).find(|n| names.contains(n));
    let mut files: Vec<&String> = names.iter().filter(|n| is_pw_config(n)).collect();
    files.sort_by_key(|n| (Some(*n) != default.as_ref(), (*n).clone()));
    let mut rules: Vec<PwRules> = files.into_iter().map(|n| playwright_rules(root, dir, n, Some(n) == default.as_ref(), declared)).collect();
    // `playwright.local.config.ts` beside `.js`: both would be `#local`, and one would overwrite the other.
    let labels: Vec<String> = rules.iter().map(|r| r.label.clone()).collect();
    for r in rules.iter_mut().filter(|r| !r.default) {
        if labels.iter().filter(|l| **l == r.label).count() > 1 {
            r.label = r.config.clone();
        }
    }
    rules
}

fn playwright_rules(root: &Path, dir: &str, name: &str, default: bool, declared: &trimtest_core::config::Playwright) -> PwRules {
    let value = read_config(root, dir, name);
    let mut readable = matches!(value, Lit::Object(_)) && !value.has_spread();
    let test_dir = |v: &Lit, fallback: &str, readable: &mut bool| match v.get("testDir") {
        None => fallback.to_string(),
        Some(Lit::Str(s)) => normalize(&join(dir, s)).unwrap_or_else(|| {
            *readable = false;
            fallback.to_string()
        }),
        Some(_) => {
            *readable = false;
            fallback.to_string()
        }
    };
    let list = |v: &Lit, key: &str, readable: &mut bool| {
        v.get(key).and_then(|x| {
            let p = patterns(x);
            *readable &= p.is_some();
            p
        })
    };
    let top = PwProject { dir: test_dir(&value, dir, &mut readable), test_match: list(&value, "testMatch", &mut readable), ignore: list(&value, "testIgnore", &mut readable).unwrap_or_default() };
    let projects = match value.get("projects") {
        None => vec![top],
        Some(Lit::Array(a)) if !a.is_empty() => a
            .iter()
            .map(|p| {
                readable &= matches!(p, Lit::Object(_));
                // A spread in a project (`...devices[..]` belongs under `use`) could hide its testDir.
                readable &= !p.has_spread();
                PwProject {
                    dir: test_dir(p, &top.dir, &mut readable),
                    test_match: list(p, "testMatch", &mut readable).or_else(|| top.test_match.clone()),
                    ignore: list(p, "testIgnore", &mut readable).unwrap_or_else(|| top.ignore.clone()),
                }
            })
            .collect(),
        Some(Lit::Array(_)) => vec![top],
        Some(_) => {
            readable = false;
            vec![top]
        }
    };
    let abs = root.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_string();
    let mut rules = PwRules { config: name.to_string(), default, projects, readable, abs, label: short_label(name) };
    if !rules.readable && declared.declared() {
        // The owner states what the config resolves to. Globs that cannot be used would narrow wrongly, so
        // they keep the config unreadable instead.
        if let Some(p) = declared_project(dir, declared) {
            rules.projects = vec![p];
            rules.readable = true;
        }
    }
    if !rules.readable {
        eprintln!("trimtest: warning: cannot read which tests `{}` runs (testDir, testMatch or projects needs evaluation); any change here runs everything it configures", join(dir, name));
        // Guess generously so that the tests are at least listed.
        rules.projects = ["e2e", "tests", "playwright"].iter().map(|d| PwProject { dir: join(dir, d), test_match: None, ignore: vec![] }).collect();
    }
    rules
}

/// The `[playwright]` table as one project, or `None` when a glob or the directory is unusable.
fn declared_project(dir: &str, d: &trimtest_core::config::Playwright) -> Option<PwProject> {
    let globs = |gs: &[String]| -> Option<Vec<Pattern>> {
        gs.iter().map(|g| usable_glob(g).then(|| Pattern::Glob(if g.starts_with("**/") { g.clone() } else { format!("**/{g}") }))).collect()
    };
    let test_dir = match &d.test_dir {
        Some(t) => normalize(t.trim_matches('/'))?,
        None => dir.to_string(),
    };
    let test_match = if d.test_match.is_empty() { None } else { Some(globs(&d.test_match)?) };
    Some(PwProject { dir: test_dir, test_match, ignore: globs(&d.test_ignore)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(name: &str, text: &str) -> VitestRules {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(name), text).unwrap();
        vitest_rules(d.path(), "", &[name.to_string()]).unwrap()
    }

    #[test]
    fn only_the_vitest_include_names_test_files() {
        // `optimizeDeps.include` and `coverage.include` are source globs: reading them as test files made
        // every source file a "test" (Justified-Gallery's vite.config.ts, SupDesk's apps/api).
        let r = rules(
            "vite.config.ts",
            "export default defineConfig({\n  optimizeDeps: { include: ['src/**/*'] },\n  test: { include: ['test/unit/**/*.test.ts'] },\n  coverage: { include: ['lib/**'] },\n});\n",
        );
        assert!(r.matches("test/unit/a.test.ts"));
        assert!(!r.matches("src/a.ts") && !r.matches("lib/a.ts") && !r.matches("src/a.test.ts"));
        let r = rules("vitest.config.ts", "export default { test: { coverage: { reporter: ['text'], include: ['src/**'] }, include: ['spec/**/*.ts'] } };");
        assert!(r.matches("spec/a.ts") && !r.matches("src/a.ts"));
    }

    #[test]
    fn projects_inherit_only_when_they_extend() {
        let r = rules("vitest.config.ts", "export default { test: { include: ['a/*.ts'], projects: [{ test: { include: ['b/*.ts'] } }, { extends: true, test: { exclude: ['a/skip.ts'] } }] } };");
        assert!(r.matches("a/x.ts") && r.matches("b/x.ts") && !r.matches("a/skip.ts") && !r.matches("c/x.test.ts"));
    }

    #[test]
    fn configs_that_need_evaluation_keep_the_default_rule() {
        for text in [
            "export default mergeConfig(base, { test: { include: ['spec/**/*.ts'] } });",
            "export default { test: { include: [...x, 'spec/**/*.ts'] } };",
            "export default defineConfig(({ mode }) => { if (mode) return a; return { test: { include: ['spec/**/*.ts'] } }; });",
        ] {
            let r = rules("vitest.config.ts", text);
            assert!(r.matches("src/a.test.ts") && r.matches("spec/a.ts"), "{text}");
        }
    }

    #[test]
    fn playwright_config_names() {
        assert!(is_pw_config("playwright.config.ts") && is_pw_config("playwright.local.config.mjs"));
        assert!(!is_pw_config("playwright.ts") && !is_pw_config("playwright.config.json"));
    }
}
