use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub full_run: FullRun,
    /// glob of changed files -> globs of tests to run (for E2E suites with no import link).
    #[serde(default)]
    pub map: BTreeMap<String, Vec<String>>,
    /// Globs of files that are never tracked.
    #[serde(default)]
    pub ignore: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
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
        Ok(toml::from_str(&std::fs::read_to_string(p)?)?)
    }
}
