use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// `trimtest.toml`: every key is optional. Top-level keys must come before the first `[table]`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "trimtest.toml")]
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
    /// Kill a runner command that takes longer than this many seconds (and everything it started);
    /// the tests it was running count as failed. `--timeout` overrides it. Unset or 0 = no limit.
    #[serde(default)]
    pub timeout: Option<u64>,
    /// Seconds for the whole `trimtest run`; past it the running command is killed and the rest are not
    /// started, so their tests count as failed. `--total-timeout` overrides it. Unset or 0 = no limit.
    #[serde(default)]
    pub total_timeout: Option<u64>,
    /// How many directory levels deep project markers are searched for (default 6).
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// Explicit projects, for layouts marker detection cannot see.
    #[serde(default)]
    pub project: Vec<Project>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum OnUnobserved {
    #[default]
    Warn,
    Full,
}

/// `[[project]]`: force an adapter of `kind` at `dir`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct Project {
    /// `python`, `js`, `rust`, `go`, `dart`, `jvm`, `swift` or `zig`.
    pub kind: String,
    pub dir: String,
}

fn yes() -> bool {
    true
}

/// The JSON Schema of `trimtest.toml`, generated from [`Config`] so it cannot drift from the parser.
pub fn json_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Config)).expect("a schema is JSON")
}

impl Default for Config {
    fn default() -> Config {
        Config { timeout: None, total_timeout: None, on_unobserved: OnUnobserved::Warn, max_depth: None, project: Vec::new(), full_run: FullRun::default(), map: BTreeMap::new(), ignore: Vec::new(), respect_gitignore: true, tests: Vec::new(), runner: BTreeMap::new(), import_roots: Vec::new() }
    }
}

/// `[full_run]`: files that force a full run.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FullRun {
    /// Extra globs that force a full run of the project when they change.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> anyhow::Result<Config> {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("trimtest.toml"), text).unwrap();
        Config::load(d.path())
    }

    #[test]
    fn missing_file_means_defaults() {
        let d = tempfile::tempdir().unwrap();
        let c = Config::load(d.path()).unwrap();
        assert!(c.respect_gitignore && c.ignore.is_empty() && c.on_unobserved == OnUnobserved::Warn);
    }

    #[test]
    fn unknown_keys_and_bad_globs_name_the_file() {
        let e = load("bogus = 1\n").unwrap_err().to_string();
        assert!(e.contains("trimtest.toml") && e.contains("bogus"), "{e}");
        let e = load("ignore = [\"a[\"]\n").unwrap_err().to_string();
        assert!(e.contains("trimtest.toml"), "{e}");
        assert!(load("[full_run]\nextras = []\n").is_err());
    }

    #[test]
    fn full_config_parses() {
        let c = load("ignore = [\"vendor/**\"]\non_unobserved = \"full\"\nmax_depth = 9\n[runner]\npython = \"uv run\"\n[[project]]\nkind = \"go\"\ndir = \"svc\"\n[map]\n\"api/**\" = [\"e2e/**\"]\n").unwrap();
        assert_eq!((c.max_depth, c.on_unobserved, c.project.len()), (Some(9), OnUnobserved::Full, 1));
        assert_eq!(c.runner["python"], "uv run");
        assert_eq!(c.map["api/**"], vec!["e2e/**".to_string()]);
    }
}
