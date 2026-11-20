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
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Config {
        Config { full_run: FullRun::default(), map: BTreeMap::new(), ignore: Vec::new(), respect_gitignore: true }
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
        let globs = self.full_run.extra.iter().chain(self.ignore.iter()).chain(self.map.keys()).chain(self.map.values().flatten());
        for g in globs {
            crate::glob::validate(g)?;
        }
        Ok(())
    }
}
