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
    /// Command prefix per runner kind (`python`, `unittest`, `nose2`, `behave`, `js`, `jest`, `vitest`, `playwright`, `mocha`, `node-test`, `bun`, `deno`, `cypress`, `wdio`, `patrol`, `ruby`, `rspec`, `minitest`, `php`, `phpunit`, `pest`, `sql`, `pg_prove`, `psql`), e.g.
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
    /// `python`, `js`, `rust`, `go`, `dart`, `jvm`, `swift`, `zig`, `ruby`, `php`, `dotnet`, `elixir` or `sql` (plus `patrol`, `maestro`, `detox`, `android-instrumented`).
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
        Config {
            timeout: None,
            total_timeout: None,
            on_unobserved: OnUnobserved::Warn,
            max_depth: None,
            project: Vec::new(),
            full_run: FullRun::default(),
            map: BTreeMap::new(),
            ignore: Vec::new(),
            respect_gitignore: true,
            tests: Vec::new(),
            runner: BTreeMap::new(),
            import_roots: Vec::new(),
        }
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
        let mut cfg: Config = toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        cfg.normalize_separators(cfg!(windows));
        cfg.validate().map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        Ok(cfg)
    }

    /// Paths and globs in the config use `/` as the separator. On Windows people write `\`, which a glob
    /// would read as an escape, so convert it there. On Unix `\` in a glob is a real escape (`\[`) and is
    /// kept. `[[project]] dir` is a plain directory and is converted everywhere.
    pub fn normalize_separators(&mut self, windows: bool) {
        let fix = |s: &mut String| *s = s.replace('\\', "/");
        for p in &mut self.project {
            fix(&mut p.dir);
        }
        for d in &mut self.import_roots {
            fix(d);
        }
        if windows {
            for g in self.full_run.extra.iter_mut().chain(self.ignore.iter_mut()).chain(self.tests.iter_mut()) {
                fix(g);
            }
            self.map = std::mem::take(&mut self.map)
                .into_iter()
                .map(|(k, mut v)| {
                    v.iter_mut().for_each(fix);
                    (k.replace('\\', "/"), v)
                })
                .collect();
        }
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
    fn windows_style_separators_in_the_config_are_converted_only_where_they_are_not_escapes() {
        let text = "ignore = ['vendor\\**']\nimport_roots = ['src\\lib']\n[map]\n'api\\**' = ['web\\e2e\\**']\n[[project]]\nkind = 'python'\ndir = 'svc\\api'\n";
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("trimtest.toml"), text).unwrap();
        let mut c: Config = toml::from_str(text).unwrap();
        c.normalize_separators(true);
        assert_eq!(c.ignore, ["vendor/**"]);
        assert_eq!(c.map.get("api/**").map(|v| v.as_slice()), Some(&["web/e2e/**".to_string()][..]));
        assert_eq!(c.project[0].dir, "svc/api");
        assert_eq!(c.import_roots, ["src/lib"]);
        // On Unix a backslash in a glob stays an escape, but directories are still normalised.
        let mut u: Config = toml::from_str(text).unwrap();
        u.normalize_separators(false);
        assert_eq!(u.ignore, ["vendor\\**"]);
        assert_eq!(u.project[0].dir, "svc/api");
    }

    #[test]
    fn missing_file_means_defaults() {
        let d = tempfile::tempdir().unwrap();
        let c = Config::load(d.path()).unwrap();
        assert!(c.respect_gitignore && c.ignore.is_empty() && c.on_unobserved == OnUnobserved::Warn);
        assert!(c.timeout.is_none() && c.total_timeout.is_none());
    }

    /// Documents the current default. Changing it to `full` is an owner decision: update the docs
    /// (reference/config, concepts/safety-rules, trust/limits) and the `trimtest init` template with it.
    #[test]
    fn on_unobserved_defaults_to_warn_and_full_is_opt_in() {
        assert_eq!(Config::default().on_unobserved, OnUnobserved::Warn);
        assert_eq!(load("").unwrap().on_unobserved, OnUnobserved::Warn);
        assert_eq!(load("on_unobserved = \"warn\"\n").unwrap().on_unobserved, OnUnobserved::Warn);
        assert_eq!(load("on_unobserved = \"full\"\n").unwrap().on_unobserved, OnUnobserved::Full);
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
        let c = load("ignore = [\"vendor/**\"]\non_unobserved = \"full\"\nmax_depth = 9\n[runner]\npython = \"uv run\"\n[[project]]\nkind = \"go\"\ndir = \"svc\"\n[map]\n\"api/**\" = [\"e2e/**\"]\n")
            .unwrap();
        assert_eq!((c.max_depth, c.on_unobserved, c.project.len()), (Some(9), OnUnobserved::Full, 1));
        assert_eq!(c.runner["python"], "uv run");
        assert_eq!(c.map["api/**"], vec!["e2e/**".to_string()]);
    }
}
