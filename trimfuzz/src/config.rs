//! `trimfuzz.toml`: the programs that may be fuzzed, and their limits. Nothing runs that is not listed here.
use crate::engines::cargo_fuzz::{self, FuzzTarget};
use crate::engines::sql::Sql;
use crate::engines::api::Api;
use crate::engines::website::Website;
use crate::engines::android::Android;
use crate::engines::Engine;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "trimfuzz.toml";
/// Stands for the input in a command: the path of the input file, or the generated arguments.
pub const PLACEHOLDER: &str = "{input}";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    network: Network,
    #[serde(default)]
    limits: Limits,
    #[serde(default, rename = "target")]
    targets: Vec<Target>,
    #[serde(default)]
    cargo_fuzz: Vec<cargo_fuzz::Table>,
    sql: Vec<Sql>,
    #[serde(default, rename = "api")]
    apis: Vec<Api>,
    #[serde(default, rename = "website")]
    websites: Vec<Website>,
    android: Vec<Android>,
}

/// Whether programs may use the network. This computer itself (loopback) can always be reached.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    #[default]
    None,
    Allow,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// Seconds before a run counts as a hang.
    pub timeout: f64,
    /// Memory of the program and everything it started.
    pub memory_mb: u64,
    /// Most runs per second, over all jobs.
    pub runs_per_second: u32,
    /// Largest input in bytes.
    pub max_input: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { timeout: 10.0, memory_mb: 2048, runs_per_second: 500, max_input: 256 * 1024 }
    }
}

/// How the input reaches the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Input {
    Stdin,
    /// A file in the program's folder, named by `file`.
    File,
    /// Command-line arguments, one for each line of the input.
    Args,
    /// The environment variable named by `variable`.
    Env,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub name: String,
    pub command: Vec<String>,
    pub input: Input,
    /// Where the input file goes, relative to the program's folder.
    pub file: Option<PathBuf>,
    pub variable: Option<String>,
    /// Example inputs, as globs relative to the config file.
    #[serde(default)]
    pub seeds: Vec<String>,
    /// Words that mean something to the program.
    #[serde(default)]
    pub dictionary: Vec<String>,
    /// A folder to copy as the program's folder. Empty when not given.
    pub folder: Option<PathBuf>,
    /// Commands that prepare that copy, run once.
    #[serde(default)]
    pub setup: Vec<Vec<String>>,
    /// Give every run a new copy of the folder. Slower, and needed when one run changes what the next one sees.
    #[serde(default)]
    pub fresh: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Exit codes that are fine. Any other is a failure. Without it, an exit code alone is never a failure.
    pub ok_exit: Option<Vec<i32>>,
    /// Text in the output that means a failure, as regular expressions.
    #[serde(default)]
    pub fail_output: Vec<String>,
    /// Limits that differ from the general ones.
    pub limits: Option<LimitOverrides>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitOverrides {
    timeout: Option<f64>,
    memory_mb: Option<u64>,
    pub runs_per_second: Option<u32>,
    max_input: Option<usize>,
}

#[derive(Debug)]
pub struct Config {
    /// The folder of the config file. Every path in it is relative to this.
    pub root: PathBuf,
    pub network: Network,
    limits: Limits,
    pub targets: Vec<Target>,
    cargo_fuzz: Vec<FuzzTarget>,
    pub sql: Vec<Sql>,
    pub apis: Vec<Api>,
    pub websites: Vec<Website>,
    pub android: Vec<Android>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        let full = std::path::absolute(path)?;
        let root = full.parent().unwrap_or(Path::new("/")).to_path_buf();
        Config::parse(&text, root).with_context(|| format!("in {}", path.display()))
    }

    pub fn parse(text: &str, root: PathBuf) -> Result<Config> {
        let raw: Raw = toml::from_str(text)?;
        let cargo_fuzz = cargo_fuzz::expand(raw.cargo_fuzz, &root)?;
        let config = Config { root, network: raw.network, limits: raw.limits, targets: raw.targets, cargo_fuzz };
        let config = Config { root, network: raw.network, limits: raw.limits, targets: raw.targets, sql: raw.sql };
        let config = Config { root, network: raw.network, limits: raw.limits, targets: raw.targets, apis: raw.apis };
        let config = Config { root, network: raw.network, limits: raw.limits, targets: raw.targets, websites: raw.websites };
        let config = Config { root, network: raw.network, limits: raw.limits, targets: raw.targets, android: raw.android };
        let engines = config.engines();
        for (i, e) in engines.iter().enumerate() {
            check_name(e.name()).and_then(|()| e.check(&config)).with_context(|| format!("target `{}`", e.name()))?;
            if engines[..i].iter().any(|o| o.name().eq_ignore_ascii_case(e.name())) {
                bail!("two targets are called `{}`", e.name());
            }
            if let Some(o) = engines.iter().find(|o| o.group().is_some_and(|g| g.eq_ignore_ascii_case(e.name()))) {
                bail!("`{}` is the name of a target and also stands for others, such as `{}`", e.name(), o.name());
            }
        }
        Ok(config)
    }

    /// Every target, of every kind.
    pub fn engines(&self) -> Vec<&dyn Engine> {
        let commands = self.targets.iter().map(|t| t as &dyn Engine);
        commands.chain(self.cargo_fuzz.iter().map(|t| t as &dyn Engine)).collect()
        let apis = self.apis.iter().map(|a| a as &dyn Engine);
        self.targets.iter().map(|t| t as &dyn Engine).chain(apis).collect()
        let targets = self.targets.iter().map(|t| t as &dyn Engine);
        targets.chain(self.websites.iter().map(|w| w as &dyn Engine)).collect()
        let mut engines: Vec<&dyn Engine> = self.targets.iter().map(|t| t as &dyn Engine).collect();
        engines.extend(self.android.iter().map(|a| a as &dyn Engine));
        engines
    }

    pub fn limits_of(&self, target: &Target) -> Limits {
        self.limits_with(target.limits.as_ref())
    }

    /// The general limits, with those of one target instead where it names them.
    pub fn limits_with(&self, own: Option<&LimitOverrides>) -> Limits {
        let (l, o) = (&self.limits, own.cloned().unwrap_or_default());
        let targets = self.targets.iter().map(|t| t as &dyn Engine);
        targets.chain(self.sql.iter().map(|s| s as &dyn Engine)).collect()
    }

    pub fn limits_of(&self, target: &Target) -> Limits {
        self.limits_with(&target.limits)
    }

    pub fn limits_with(&self, overrides: &Option<LimitOverrides>) -> Limits {
        let (l, o) = (&self.limits, overrides.clone().unwrap_or_default());
    /// The general limits, with those that a target changes.
    pub fn limits_with(&self, overrides: Option<&LimitOverrides>) -> Limits {
        let (l, o) = (&self.limits, overrides.cloned().unwrap_or_default());
    /// The general limits, with a target's own ones in their place.
    pub fn limits_with(&self, own: Option<&LimitOverrides>) -> Limits {
        let (l, o) = (&self.limits, own.cloned().unwrap_or_default());
        Limits {
            timeout: o.timeout.unwrap_or(l.timeout),
            memory_mb: o.memory_mb.unwrap_or(l.memory_mb),
            runs_per_second: o.runs_per_second.unwrap_or(l.runs_per_second),
            max_input: o.max_input.unwrap_or(l.max_input),
        }
    }

    /// The target with this name, or all those that the name stands for.
    pub fn engines_called(&self, name: &str) -> Result<Vec<&dyn Engine>> {
        let engines = self.engines();
        let called: Vec<&dyn Engine> = engines.iter().filter(|e| e.name() == name || e.group() == Some(name)).copied().collect();
        if called.is_empty() {
            let names: Vec<&str> = engines.iter().map(|e| e.name()).collect();
            bail!("no target is called `{name}`. The config has: {}", if names.is_empty() { "none".into() } else { names.join(", ") });
        }
        Ok(called)
    }
}

/// A target's name becomes a folder.
fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("a name may hold only letters, digits, `-` and `_`");
    }
    Ok(())
}

impl Limits {
    /// There is no "no limit": every run must end, and must not take the computer down with it.
    pub fn check(&self) -> Result<()> {
        if !(self.timeout > 0.0 && self.timeout <= 3600.0) {
            bail!("`timeout` must be more than 0 and at most 3600 seconds");
        }
        if self.memory_mb == 0 || self.runs_per_second == 0 || self.max_input == 0 {
            bail!("`memory_mb`, `runs_per_second` and `max_input` must be more than 0");
        }
        Ok(())
    }
}

impl Target {
    pub fn check(&self) -> Result<()> {
        if self.command.is_empty() {
            bail!("`command` is empty");
        }
        let placed = self.command.iter().skip(1).any(|a| a.contains(PLACEHOLDER));
        match self.input {
            Input::File => match &self.file {
                None if !placed => bail!("say where the input goes: put `{PLACEHOLDER}` in `command`, or set `file`"),
                Some(f) if !stays_inside(f) => bail!("`file` must be a path inside the program's folder"),
                _ => {}
            },
            Input::Args if self.command.iter().skip(1).any(|a| a.contains(PLACEHOLDER) && a != PLACEHOLDER) => bail!("`{PLACEHOLDER}` must be an argument of its own"),
            Input::Args => {}
            Input::Stdin | Input::Env if placed => bail!("`{PLACEHOLDER}` in `command` needs `input = \"file\"` or `\"args\"`"),
            Input::Stdin | Input::Env => {}
        }
        if (self.input == Input::Env) != self.variable.is_some() {
            bail!("`variable` goes together with `input = \"env\"`");
        }
        if self.variable.as_deref().is_some_and(|v| v.is_empty() || v.contains(['=', '\0'])) {
            bail!("`variable` is not a valid name");
        }
        if self.input != Input::File && self.file.is_some() {
            bail!("`file` goes together with `input = \"file\"`");
        }
        if self.setup.iter().any(|c| c.is_empty()) {
            bail!("a `setup` command is empty");
        }
        for r in &self.fail_output {
            regex::Regex::new(r).with_context(|| format!("`fail_output` {r:?}"))?;
        }
        Ok(())
    }
}

fn stays_inside(p: &Path) -> bool {
    use std::path::Component;
    p.components().next().is_some() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config> {
        Config::parse(text, PathBuf::from("/r"))
    }

    fn error(text: &str) -> String {
        format!("{:#}", parse(text).unwrap_err())
    }

    #[test]
    fn a_short_config_gets_limits_and_no_network() {
        let c = parse("[[target]]\nname='a'\ncommand=['x']\ninput='stdin'").unwrap();
        assert_eq!(c.network, Network::None);
        assert_eq!(c.limits_of(&c.targets[0]), Limits::default());
    }

    #[test]
    fn a_target_changes_only_the_limits_it_names() {
        let c = parse("[limits]\ntimeout=3\nmemory_mb=9\n[[target]]\nname='a'\ncommand=['x']\ninput='stdin'\nlimits={timeout=1}").unwrap();
        assert_eq!(c.limits_of(&c.targets[0]), Limits { timeout: 1.0, memory_mb: 9, ..Limits::default() });
    }

    #[test]
    fn limits_cannot_be_switched_off() {
        for l in ["timeout=0", "timeout=-1", "timeout=nan", "timeout=inf", "memory_mb=0", "runs_per_second=0", "max_input=0"] {
            assert!(error(&format!("[limits]\n{l}\n[[target]]\nname='a'\ncommand=['x']\ninput='stdin'")).contains("must be more than 0"), "{l}");
        }
    }

    #[test]
    fn a_target_that_cannot_work_is_refused() {
        for (t, why) in [
            ("name='../a'\ncommand=['x']\ninput='stdin'", "only letters"),
            ("name='a'\ncommand=[]\ninput='stdin'", "empty"),
            ("name='a'\ncommand=['x']\ninput='file'", "where the input goes"),
            ("name='a'\ncommand=['x']\ninput='file'\nfile='../b'", "inside"),
            ("name='a'\ncommand=['x']\ninput='file'\nfile='/b'", "inside"),
            ("name='a'\ncommand=['x','{input}']\ninput='stdin'", "needs `input"),
            ("name='a'\ncommand=['x','-a={input}']\ninput='args'", "of its own"),
            ("name='a'\ncommand=['x']\ninput='env'", "`variable`"),
            ("name='a'\ncommand=['x']\ninput='stdin'\nfile='b'", "`file`"),
            ("name='a'\ncommand=['x']\ninput='stdin'\nfail_output=['(']", "fail_output"),
            ("name='a'\ncommand=['x']\ninput='stdin'\nsetup=[[]]", "setup"),
            ("name='a'\ncommand=['x']\ninput='stdin'\ntypo=1", "typo"),
        ] {
            let e = error(&format!("[[target]]\n{t}"));
            assert!(e.contains(why), "{t}: {e}");
        }
    }

    #[test]
    fn names_differ_even_where_the_file_system_ignores_case() {
        let t = |n: &str| format!("[[target]]\nname='{n}'\ncommand=['x']\ninput='stdin'\n");
        assert!(error(&(t("a") + &t("A"))).contains("two targets"));
    }
}
