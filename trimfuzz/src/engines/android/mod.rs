//! Fuzzes an Android app with `monkey`, the random tapper that is part of Android. Experimental: see README.md.
//!
//! The input is not text but a [`Round`]: a seed and a number of events. monkey makes the same events from the same seed,
//! but the app and the device need not answer them the same way, so not every failure repeats.
use super::app_errors::Seen;
use super::{Engine, Found, Options, Replayed, Summary};
use crate::config::{Config, Network};
use crate::rng::Rng;
use crate::store::{hash, id_of, Entry, Saved, Store};
use anyhow::{bail, Context, Result};
use device::{Device, Fence};
use monkey::{Report, Round};
use regex::Regex;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant};

mod adb;
mod device;
pub mod discover;
mod logs;
mod monkey;

/// Rounds in a row that may end without reaching the app before trimfuzz gives up.
const USELESS: u32 = 3;
/// How many of the rounds that showed a failure are tried, to find one that repeats.
const TRIES: u32 = 3;
/// How often a saved failure is tried again before `replay` says that it is gone. A round that did repeat may still do so
/// only every second time, because where its taps land depends on how fast the app starts.
const REPLAYS: u32 = 8;
/// How much of a report is saved. The start says what failed and where.
const KEEP: usize = 4000;

/// What Android allows as an application id, which is also safe in a shell.
/// <https://developer.android.com/build/configure-app-module#set-application-id>
static PACKAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]\w*(\.[A-Za-z]\w*)+$").expect("a valid pattern"));

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Android {
    pub name: String,
    /// The app's application id.
    pub package: String,
    /// Installed before every run, relative to the config file. Without it, the app must be on the device.
    apk: Option<PathBuf>,
    /// The device, as `adb devices` names it. Without it, the only emulator there is.
    serial: Option<String>,
    /// A fuzzer taps everything, so a real device needs this.
    #[serde(default)]
    allow_physical: bool,
    /// Events in one round. Every round starts the app again.
    #[serde(default = "events")]
    events: u32,
    /// The pause between two events, which is also what limits their rate.
    #[serde(default = "throttle_ms")]
    throttle_ms: u32,
    /// Clear the app's data before every round. Failures repeat more often, but the app forgets a sign-in.
    #[serde(default)]
    fresh: bool,
    /// Found by `prepare`, and used by everything after it.
    #[serde(skip)]
    device: OnceLock<Device>,
}

fn events() -> u32 {
    300
}

fn throttle_ms() -> u32 {
    100
}

impl Engine for Android {
    fn name(&self) -> &str {
        &self.name
    }

    fn check(&self, _config: &Config) -> Result<()> {
        if !PACKAGE.is_match(&self.package) {
            bail!("`package` must be an application id, such as `com.example.app`");
        }
        // It becomes an argument of adb.
        if self.serial.as_ref().is_some_and(|s| s.is_empty() || s.starts_with('-') || s.contains(char::is_whitespace)) {
            bail!("`serial` is not the name of a device");
        }
        if !(1..=100_000).contains(&self.events) {
            bail!("`events` must be from 1 to 100000");
        }
        if !(10..=10_000).contains(&self.throttle_ms) {
            bail!("`throttle_ms` must be from 10 to 10000");
        }
        Ok(())
    }

    fn prepare(&self, config: &Config) -> Result<()> {
        let device = Device::find(self.serial.as_deref(), self.allow_physical)?;
        if let Some(apk) = &self.apk {
            device.install(&config.root.join(apk))?;
        }
        if !device.has(&self.package)? {
            let hint = if self.apk.is_some() { "`apk` holds another app" } else { "Install it, or set `apk`" };
            bail!("{} is not installed on {}. {hint}", self.package, device.serial);
        }
        let _ = self.device.set(device);
        Ok(())
    }

    fn fuzz(&self, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary> {
        Fuzz::new(config, self, stop)?.run(options)
    }

    fn replay(&self, config: &Config, names: &[String], stop: &AtomicBool) -> Result<Vec<Replayed>> {
        let store = Store::open(config, &self.name)?;
        let app = self.on_device(config, stop)?;
        let mut all = Vec::new();
        for name in store.names(names)? {
            let saved = store.failures()?.into_iter().find(|f| f.id == name);
            let input = if saved.is_some() { store.failing_input(&name)? } else { store.kept(&name)? };
            let round = serde_json::from_slice(&input).with_context(|| format!("the input of {name}"))?;
            let mut failure = None;
            for _ in 0..if saved.is_some() { REPLAYS } else { 1 } {
                let result = app.play(&round, None)?;
                if stop.load(Ordering::SeqCst) && result.seen.is_empty() {
                    bail!("stopped");
                }
                result.useful()?;
                // The one that was asked for, or else the first that did happen.
                let same = result.seen.iter().find(|s| saved.as_ref().is_some_and(|f| f.id == id_of(&s.failure)));
                let found = same.or(result.seen.first()).map(|s| self.describe(s, input.len(), result.took, true));
                let done = same.is_some();
                failure = found.or(failure);
                if done {
                    break;
                }
            }
            all.push(Replayed { name, failure });
        }
        Ok(all)
    }
}

impl Android {
    fn on_device<'a>(&'a self, config: &Config, stop: &'a AtomicBool) -> Result<App<'a>> {
        let device = self.device.get().context("the device was not prepared")?;
        let fence = Fence::put_up(device, config.network == Network::None, stop)?;
        Ok(App { target: self, device, fence, stop })
    }

    fn describe(&self, seen: &Seen, size: usize, took: Duration, repeats: bool) -> Saved {
        let id = id_of(&seen.failure);
        Saved {
            replay: format!("trimfuzz replay {} {id}", self.name),
            id,
            target: self.name.clone(),
            failure: seen.failure.clone(),
            repeats,
            size,
            ms: took.as_millis() as u64,
            output: seen.text.chars().take(KEEP).collect(),
        }
    }
}

/// The app on a device that is ready for it.
struct App<'a> {
    target: &'a Android,
    device: &'a Device,
    fence: Fence<'a>,
    stop: &'a AtomicBool,
}

/// What one round gave.
struct Played {
    seen: Vec<Seen>,
    report: Report,
    /// Other programs that failed, which ends a round early.
    others: Vec<String>,
    /// Neither stopped nor out of time.
    complete: bool,
    took: Duration,
    /// The end of what monkey wrote.
    end: String,
}

impl Played {
    /// An error when monkey did not get to the app, so that nothing was tried.
    fn useful(&self) -> Result<()> {
        if self.complete && self.seen.is_empty() && (self.report.events == 0 || !self.report.entered) {
            bail!("monkey did not reach the app: {}", self.report.error.as_deref().unwrap_or(&self.end));
        }
        Ok(())
    }
}

impl App<'_> {
    /// Starts the app, lets monkey loose on it, and reads what broke. `until` ends it before its own limit.
    fn play(&self, round: &Round, until: Option<Instant>) -> Result<Played> {
        let (device, package) = (self.device, &self.target.package);
        let reset = if self.target.fresh { format!("am force-stop {package}; pm clear {package}") } else { format!("am force-stop {package}") };
        device.shell(&reset)?;
        // What the log holds from before this round is not about this round.
        let started = Instant::now();
        let mark = format!("round {}-{}", round.seed, hash(format!("{started:?}").as_bytes()));
        let since = device.shell(&format!("log -t trimfuzz {mark}; date +%s"))?.stdout;
        let since = since.trim().parse::<u64>().with_context(|| format!("{} did not say what time it is, but {since:?}", device.serial))?;

        let limit = started + Duration::from_secs(round.seconds());
        let mut monkey = device.monkey(&round.command(package))?;
        let complete = monkey.wait(until.map_or(limit, |u| u.min(limit)), self.stop)?;
        let out = monkey.end()?;
        let text = format!("{}\n{}", out.stdout, out.stderr);
        let log = device.log(&mark, &format!("{since}.000"))?;
        // It would go on in the background, and could fail outside of any round.
        device.shell(&format!("am force-stop {package}"))?;
        Ok(Played { seen: logs::failures(&text, &log, package), report: Report::read(&text, package), others: logs::others(&text, package), complete, took: started.elapsed(), end: out.end() })
    }
}

struct Fuzz<'a> {
    app: App<'a>,
    store: Store,
    known: HashSet<String>,
    found: BTreeMap<String, Found>,
    stop: &'a AtomicBool,
    rounds: u32,
    /// Rounds in a row that did not reach the app.
    useless: u32,
    events: u64,
    kept_in: u64,
    /// What ended rounds early, other than the app.
    ended_by: BTreeSet<String>,
}

impl<'a> Fuzz<'a> {
    fn new(config: &Config, target: &'a Android, stop: &'a AtomicBool) -> Result<Fuzz<'a>> {
        let store = Store::open(config, &target.name)?;
        let known = store.failures()?.into_iter().map(|f| f.id).collect();
        let app = target.on_device(config, stop)?;
        Ok(Fuzz { app, store, known, found: BTreeMap::new(), stop, rounds: 0, useless: 0, events: 0, kept_in: 0, ended_by: BTreeSet::new() })
    }

    fn run(mut self, options: &Options) -> Result<Summary> {
        let mut rng = Rng::new(options.seed);
        let mut log = self.store.log()?;
        let started = Instant::now();
        let deadline = started + options.time;
        while Instant::now() < deadline && !self.stop.load(Ordering::SeqCst) {
            let target = self.app.target;
            // monkey takes 0 for "any seed".
            let round = Round { seed: rng.number() as u32 | 1, events: target.events, throttle_ms: target.throttle_ms };
            let input = serde_json::to_vec(&round)?;
            let name = self.store.keep(&input)?;
            let played = self.play(&round, Some(deadline))?;
            let result = if played.seen.is_empty() { "ok".into() } else { played.seen.iter().map(|s| id_of(&s.failure)).collect::<Vec<_>>().join(" ") };
            serde_json::to_writer(&mut log, &Entry { input: name, recipe: None, size: input.len(), result, ms: played.took.as_millis() as u64 })?;
            log.write_all(b"\n")?;
            log.flush()?;
            for seen in &played.seen {
                self.failed(&round, &input, seen, &played)?;
            }
        }
        self.summary(started)
    }

    /// One round, and what it says about the run as a whole.
    fn play(&mut self, round: &Round, until: Option<Instant>) -> Result<Played> {
        let played = self.app.play(round, until)?;
        self.rounds += 1;
        self.events += played.report.events;
        self.kept_in += played.report.kept_in;
        self.ended_by.extend(played.others.iter().map(|p| format!("a crash of {p}")));
        if played.seen.is_empty() {
            self.ended_by.extend(played.report.error.clone());
        }
        match played.useful() {
            Ok(()) => self.useless = 0,
            Err(e) => {
                self.useless += 1;
                if self.useless >= USELESS {
                    return Err(e);
                }
            }
        }
        Ok(played)
    }

    fn failed(&mut self, round: &Round, input: &[u8], seen: &Seen, played: &Played) -> Result<()> {
        let id = id_of(&seen.failure);
        let before = self.found.get_mut(&id).map(|found| {
            found.times += 1;
            (found.saved.repeats, found.times)
        });
        // Whether a round repeats can depend on the moment, such as how fast the app started. So when the saved one did not,
        // a later one may be better to keep.
        if before.is_some_and(|(repeats, times)| repeats || times > u64::from(TRIES)) {
            return Ok(());
        }
        // Only the same failure counts. It is saved in any case: that a crash depends on the moment does not make it one
        // less.
        let repeats = !self.stop.load(Ordering::SeqCst) && self.play(round, None)?.seen.iter().any(|s| s.failure == seen.failure);
        let saved = self.app.target.describe(seen, input.len(), played.took, repeats);
        if before.is_some() && !repeats {
            return Ok(());
        }
        let new = !self.known.contains(&id);
        if new {
            self.store.save(&saved, input)?;
        }
        self.found.insert(id, Found { saved, times: before.map_or(1, |(_, times)| times), new });
        Ok(())
    }

    fn summary(self, started: Instant) -> Result<Summary> {
        let stopped = self.stop.load(Ordering::SeqCst);
        if self.events == 0 && self.found.is_empty() && !stopped {
            let why = self.ended_by.into_iter().collect::<Vec<_>>().join(", ");
            bail!("monkey made no events in this time. {}", if why.is_empty() { "Give it more with --time" } else { &why });
        }
        let device = self.app.device;
        let kind = if device.is_emulator() { "an emulator" } else { "a real device" };
        let mut notes = vec![format!("{} events in {} rounds on {}, {kind}. trimfuzz does not see which screens they reached", self.events, self.rounds, device.serial)];
        if self.kept_in > 0 {
            notes.push(format!("{} attempts to leave the app were blocked", self.kept_in));
        }
        if !self.ended_by.is_empty() {
            notes.push(format!("rounds were cut short by: {}", self.ended_by.into_iter().collect::<Vec<_>>().join(", ")));
        }
        if self.app.fence.open_bars {
            notes.push("this Android cannot lock its status bar, so taps may have reached its quick settings".into());
        }
        if self.found.values().any(|f| !f.saved.repeats) {
            let again = "the same events do not always give the same result, so a failure that did not repeat can still be real";
            notes.push(if stopped { "it was stopped, so not every failure was tried a second time" } else { again }.into());
        }
        Ok(Summary {
            target: self.app.target.name.clone(),
            runs: self.events,
            corpus: self.rounds as usize,
            seconds: started.elapsed().as_secs_f64(),
            notes,
            failures: self.found.into_values().collect(),
            ..Summary::default()
        })
    }
}
