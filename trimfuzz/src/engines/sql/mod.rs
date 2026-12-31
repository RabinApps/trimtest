//! Fuzzes the SQL of an application: its tables, functions, triggers, conditions and access rules.
//!
//! [`postgres`] and [`sqlite`] make a database of our own from the project's migrations. [`catalog`] reads what is in it,
//! [`values`] and [`case`] make rows that it takes, [`access`] tries what must not work, and [`judge`] decides which
//! errors are failures.
// What only Postgres needs. Its part is left out on Windows.
#![cfg_attr(not(unix), allow(dead_code))]
use super::{Engine, Found, Options, Replayed, Summary};
use crate::config::{Config, LimitOverrides, Limits};
use crate::store::{hash, id_of, Saved, Store};
use access::Access;
use anyhow::{bail, Context, Result};
use db::Database;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

mod access;
mod case;
#[cfg(unix)]
mod catalog;
mod db;
mod discover;
mod fuzz;
mod judge;
#[cfg(unix)]
mod postgres;
mod schema;
mod script;
mod split;
mod sqlite;
mod values;
#[cfg(unix)]
mod wire;

pub use discover::discover;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Postgres,
    Sqlite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Platform {
    Supabase,
}

/// A table `[[sql]]` in the config. There is no key for the address of a database, and there must never be one.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sql {
    pub name: String,
    kind: Kind,
    /// The files that make the schema, as globs relative to the config file.
    migrations: Vec<String>,
    /// Files among them that may fail, because this server cannot do what they need.
    #[serde(default)]
    may_fail: Vec<String>,
    /// Files with example rows.
    #[serde(default)]
    seeds: Vec<String>,
    /// Files that run before the migrations, with stand-ins for what the project expects to be there.
    #[serde(default)]
    setup: Vec<String>,
    /// Stand-ins that trimfuzz brings.
    platform: Option<Platform>,
    /// The folder with `initdb` and `postgres`.
    binaries: Option<PathBuf>,
    /// Tables and functions to leave alone.
    #[serde(default)]
    skip: Vec<String>,
    access: Option<Access>,
    limits: Option<LimitOverrides>,
}

/// The project's SQL, read from its files.
struct Project {
    setup: Vec<File>,
    files: Vec<File>,
}

struct File {
    /// Relative to the config file.
    name: String,
    text: String,
    may_fail: bool,
}

impl Engine for Sql {
    fn name(&self) -> &str {
        &self.name
    }

    fn check(&self, config: &Config) -> Result<()> {
        self.limits(config).check()?;
        if self.migrations.is_empty() {
            bail!("`migrations` is empty");
        }
        if self.kind == Kind::Sqlite && (self.access.is_some() || self.platform.is_some() || self.binaries.is_some()) {
            bail!("SQLite has no roles and no server, so `access`, `platform` and `binaries` need `kind = \"postgres\"`");
        }
        self.access().map_or(Ok(()), |a| a.check())
    }

    fn prepare(&self, config: &Config) -> Result<()> {
        self.project(config)?;
        #[cfg(unix)]
        if self.kind == Kind::Postgres {
            postgres::binaries(self, &config.root)?;
        }
        Ok(())
    }

    fn fuzz(&self, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary> {
        fuzz::fuzz(self, config, options, stop)
    }

    fn replay(&self, config: &Config, names: &[String], stop: &AtomicBool) -> Result<Vec<Replayed>> {
        let store = Store::open(config, &self.name)?;
        let names = store.names(names)?;
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let scripts = names.iter().map(|n| Ok((n.clone(), String::from_utf8(store.failing_input(n)?)?))).collect::<Result<Vec<_>>>()?;
        let database = self.open(config, stop)?;
        db::while_stoppable(&*database, stop, || {
            let run = |(name, text): (String, String)| {
                let ended = script::run(&mut *database.copy()?, &text, database.dialect())?;
                Ok(Replayed { name, failure: ended.map(|e| self.describe(&e, text.len(), true)) })
            };
            scripts.into_iter().map(run).collect()
        })
    }

    fn minimize(&self, config: &Config, saved: &Saved, time: Duration, stop: &AtomicBool) -> Result<usize> {
        let store = Store::open(config, &self.name)?;
        let before = String::from_utf8(store.failing_input(&saved.id)?)?;
        let database = self.open(config, stop)?;
        let least = db::while_stoppable(&*database, stop, || script::shrink(&*database, &before, &saved.failure, time))?;
        let least = least.with_context(|| format!("{} does not fail this way any more", saved.id))?;
        store.save(&Saved { size: least.len(), ..saved.clone() }, least.as_bytes())?;
        Ok(least.len())
    }
}

impl Sql {
    fn limits(&self, config: &Config) -> Limits {
        config.limits_with(self.limits.as_ref())
    }

    fn access(&self) -> Option<Access> {
        match self.platform {
            Some(Platform::Supabase) => Some(self.access.clone().unwrap_or_default().supabase()),
            None => self.access.clone(),
        }
    }

    fn project(&self, config: &Config) -> Result<Project> {
        let allowed: Vec<PathBuf> = files(&config.root, &self.may_fail).context("`may_fail`")?;
        let read = |patterns: &[String]| -> Result<Vec<File>> {
            let read = |path: PathBuf| {
                let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
                let name = path.strip_prefix(&config.root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                Ok(File { name, text: split::forward(&text), may_fail: allowed.contains(&path) })
            };
            files(&config.root, patterns)?.into_iter().map(read).collect()
        };
        let mut setup = Vec::new();
        if self.platform == Some(Platform::Supabase) {
            setup.push(File { name: "trimfuzz's stand-ins for Supabase".into(), text: include_str!("supabase.sql").into(), may_fail: false });
        }
        setup.extend(read(&self.setup).context("`setup`")?);
        let mut files = read(&self.migrations).context("`migrations`")?;
        files.extend(read(&self.seeds).context("`seeds`")?);
        Ok(Project { setup, files })
    }

    /// Makes the database.
    fn open(&self, config: &Config, stop: &AtomicBool) -> Result<Box<dyn Database>> {
        let (project, limits) = (self.project(config)?, self.limits(config));
        match self.kind {
            Kind::Sqlite => Ok(Box::new(sqlite::Template::make(&project, &limits, stop)?)),
            #[cfg(unix)]
            Kind::Postgres => Ok(Box::new(postgres::Server::start(self, &project, &config.root, &limits, stop)?)),
            #[cfg(not(unix))]
            Kind::Postgres => bail!("trimfuzz can test Postgres on Linux and macOS, and not on Windows yet. Run it in WSL"),
        }
    }

    fn describe(&self, ended: &script::Ending, size: usize, repeats: bool) -> Saved {
        let id = id_of(&ended.failure);
        Saved {
            replay: format!("trimfuzz replay {} {id}", self.name),
            id,
            target: self.name.clone(),
            failure: ended.failure.clone(),
            repeats,
            size,
            ms: ended.took.as_millis() as u64,
            output: ended.problem.describe().chars().take(2000).collect(),
        }
    }
}

/// The first error of a file. Those after it usually follow from it.
fn first_of(errors: Vec<String>) -> Option<String> {
    let more = errors.len().saturating_sub(1);
    errors.into_iter().next().map(|e| if more == 0 { e } else { format!("{e}\nand {more} more after it") })
}

/// The files of some globs, in the order in which migrations run: `2_b.sql` comes before `10_a.sql`.
fn files(root: &Path, patterns: &[String]) -> Result<Vec<PathBuf>> {
    let mut all: Vec<PathBuf> = Vec::new();
    for pattern in patterns {
        let mut found = crate::files::matching(root, pattern)?;
        found.sort_by_cached_key(|p| natural(&p.to_string_lossy()));
        all.extend(found.into_iter().filter(|p| !all.contains(p)).collect::<Vec<_>>());
    }
    Ok(all)
}

/// A key that sorts the numbers in a text by their value.
fn natural(text: &str) -> Vec<(u128, String)> {
    let mut parts = vec![(0, String::new())];
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let words = rest[digits..].find(|c: char| c.is_ascii_digit()).map_or(rest.len(), |n| digits + n);
        parts.push((rest[..digits].parse().unwrap_or(0), rest[digits..words].to_string()));
        rest = &rest[words..];
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(text: &str) -> String {
        format!("{:#}", Config::parse(&format!("[[sql]]\nname = 'a'\n{text}"), "/r".into()).unwrap_err())
    }

    #[test]
    fn no_key_takes_the_address_of_a_database() {
        for key in ["url", "database_url", "host", "port", "socket", "connection", "database"] {
            assert!(error(&format!("kind = 'postgres'\nmigrations = ['a.sql']\n{key} = 'x'")).contains("unknown field"), "{key}");
        }
    }

    #[test]
    fn a_target_that_cannot_work_is_refused() {
        assert!(error("kind = 'mysql'\nmigrations = ['a.sql']").contains("mysql"));
        assert!(error("kind = 'sqlite'\nmigrations = []").contains("empty"));
        assert!(error("kind = 'sqlite'\nmigrations = ['a']\nplatform = 'supabase'").contains("postgres"));
        assert!(error("kind = 'postgres'\nmigrations = ['a']\naccess = { users = 'public.users.id' }").contains("role"));
        assert!(error("kind = 'postgres'\nmigrations = ['a']\naccess = { users = 'public.users.id', role = 'r', sign_in = 'select 1' }").contains("{user}"));
        assert!(error("kind = 'postgres'\nmigrations = ['a']\nplatform = 'supabase'\naccess = { public = ['x'] }").contains("owners"));
    }

    #[test]
    fn migrations_are_sorted_by_number() {
        let mut names = ["m/10_a.sql", "m/2_b.sql", "m/2_a.sql", "m/0001_z.sql", "m/20260101000000_x.sql"];
        names.sort_by_cached_key(|n| natural(n));
        assert_eq!(names, ["m/0001_z.sql", "m/2_a.sql", "m/2_b.sql", "m/10_a.sql", "m/20260101000000_x.sql"]);
    }
}
