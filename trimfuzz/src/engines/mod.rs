//! The kinds of targets. Each engine lives in a file of its own, and has a table of its own in the config.
use crate::config::Config;
use crate::store::Saved;
use anyhow::{bail, Result};
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub mod cargo_fuzz;
pub mod api;
pub mod android;
pub mod command;
pub mod sql;
pub mod website;

pub struct Options {
    pub time: Duration,
    pub jobs: usize,
    pub seed: u64,
}

/// What one target's run gave.
#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub target: String,
    /// Programs run, requests sent, statements executed or actions taken.
    pub runs: u64,
    /// Inputs that the system could not pass on.
    pub refused: u64,
    pub corpus: usize,
    pub seconds: f64,
    /// Hangs, and runs over the memory limit, that did not repeat when run alone. The computer was busy.
    pub unconfirmed: u64,
    /// What a person should know about the run, for example how much of the target it reached.
    pub notes: Vec<String>,
    pub failures: Vec<Found>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Found {
    #[serde(flatten)]
    pub saved: Saved,
    /// How many runs of this time failed this way.
    pub times: u64,
    /// Not known from an earlier run.
    pub new: bool,
}

/// One saved failure or logged input, run again.
pub struct Replayed {
    pub name: String,
    /// `None` when it no longer fails.
    pub failure: Option<Saved>,
}

/// A target in the config, whatever its kind.
pub trait Engine {
    fn name(&self) -> &str;

    /// A name that stands for this target and others, when one table of the config gives several.
    fn group(&self) -> Option<&str> {
        None
    }

    /// Refuses a target that cannot work. Called when the config is read, so it must not run or start anything.
    fn check(&self, config: &Config) -> Result<()>;

    /// Builds or downloads what the target needs. It runs before the network is blocked, so it must not send any made-up
    /// input. Called before every other method that runs something.
    fn prepare(&self, _config: &Config) -> Result<()> {
        Ok(())
    }

    /// Fuzzes for `options.time`, and saves each new failure in the [`Store`](crate::store::Store).
    fn fuzz(&self, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary>;

    /// Runs saved failures again: the named ones, or all of the target when `names` is empty.
    fn replay(&self, config: &Config, names: &[String], stop: &AtomicBool) -> Result<Vec<Replayed>>;

    /// Makes the saved input of a failure smaller, and gives its new size.
    fn minimize(&self, _config: &Config, _failure: &Saved, _time: Duration, _stop: &AtomicBool) -> Result<usize> {
        bail!("trimfuzz cannot make the inputs of this kind of target smaller")
    }
}

/// Looks through a project for targets of one kind, without running anything. Gives config for them, or nothing.
type Discover = fn(&Path) -> Result<String>;
const DISCOVER: &[Discover] = &[cargo_fuzz::discover];
const DISCOVER: &[Discover] = &[sql::discover];
const DISCOVER: &[Discover] = &[api::discover::discover];
const DISCOVER: &[Discover] = &[website::discover];
const DISCOVER: &[Discover] = &[android::discover::discover];

/// Config for everything that the engines find in a project, to be read and changed by a person before anything runs.
pub fn discover(root: &Path) -> Result<String> {
    let found: Vec<String> = DISCOVER.iter().map(|d| d(root)).collect::<Result<_>>()?;
    Ok(found.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n"))
}
