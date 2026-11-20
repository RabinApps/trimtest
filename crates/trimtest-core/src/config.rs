use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub full_run: FullRun,
    /// glob of changed files -> globs of tests to run (for E2E suites with no import link).
    #[serde(default)]
    pub map: BTreeMap<String, Vec<String>>,
    /// Globs of files that are never tracked.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Honour `.gitignore` when scanning (set to false to track gitignored generated sources).
    #[serde(default = "yes")]
    pub respect_gitignore: bool,
    /// Extra globs of files that are tests (for naming conventions trimtest does not know).
    #[serde(default)]
    pub tests: Vec<String>,
    /// Command prefix per runner kind (`python`, `js`, `jest`, `vitest`, `playwright`), e.g.
    /// `python = "uv run"`, `js = "pnpm exec"`. Overrides what is detected from lockfiles.
    #[serde(default)]
    pub runner: BTreeMap<String, String>,
    /// Extra directories (repo-relative) searched when resolving Python imports.
    #[serde(default)]
    pub import_roots: Vec<String>,
    /// What to do with changed files no test is known to reach: `warn` (default) lists them,
    /// `full` runs everything (same as `--strict`).
    #[serde(default)]
    pub on_unobserved: OnUnobserved,
    /// How many directory levels deep project markers are searched for (default 6).
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// Explicit projects, for layouts marker detection cannot see.
    #[serde(default)]
    pub project: Vec<Project>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnUnobserved {
    #[default]
    Warn,
    Full,
}

/// `[[project]]`: force an adapter of `kind` at `dir`.
#[derive(Debug, Clone, Deserialize)]
pub struct Project {
    /// `python`, `js`, `rust`, `go`, `dart`, `jvm`, `swift` or `zig`.
    pub kind: String,
    pub dir: String,
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Config {
        Config { on_unobserved: OnUnobserved::Warn, max_depth: None, project: Vec::new(), full_run: FullRun::default(), map: BTreeMap::new(), ignore: Vec::new(), respect_gitignore: true, tests: Vec::new(), runner: BTreeMap::new(), import_roots: Vec::new() }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FullRun {
    #[serde(default)]
    pub extra: Vec<String>,
}

impl Config {
    pub fn load(root: &Path) -> anyhow::Result<Config> {
        let p = root.join("trimtest.toml");
        if !p.exists() {
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(&p)?;
        let cfg: Config = toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        cfg.validate().map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        Ok(cfg)
    }

    /// Reject bad globs up front instead of silently matching nothing.
    pub fn validate(&self) -> Result<(), String> {
        let globs = self.full_run.extra.iter().chain(self.ignore.iter()).chain(self.tests.iter()).chain(self.map.keys()).chain(self.map.values().flatten());
        for g in globs {
            crate::glob::validate(g)?;
        }
        Ok(())
    }
}
