//! Fuzzes an iOS app in the simulator, with a UI test that taps and types. Experimental: see README.md.
//!
//! The input is the list of steps that the test did, so a failure can be replayed and shortened. The app need not answer
//! the same steps the same way, so not every failure repeats.
use super::app_errors::Seen;
use super::tool::Running;
use super::{Engine, Found, Options, Replayed, Summary};
use crate::config::Config;
use crate::minimize::minimize;
use crate::oracle::{Failure, Kind};
use crate::rng::Rng;
use crate::store::{id_of, Entry, Saved, Store};
use anyhow::{bail, Context, Result};
use regex::Regex;
use runner::{from_lines, to_lines, Action, Plan, Runner, Trace, RUNNER_APP};
use serde::Deserialize;
use simulator::{tool, Installed, Simulator};
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub mod discover;
mod reports;
mod runner;
mod simulator;

/// Sessions in a row that may end without a step before trimfuzz gives up.
const USELESS: u32 = 3;
/// How often a saved failure is tried again before `replay` and `minimize` say that it is gone.
const TRIES: u32 = 3;
/// How long a replay may take, besides its start, for each step. A step takes about three seconds, and took 20 on
/// GitHub's slowest runners.
const STEP: Duration = Duration::from_secs(30);
/// How much of a report is saved. The start says what failed and where.
const KEEP: usize = 4000;
/// How long xcodebuild may take to start the test and the app.
const START: Duration = Duration::from_secs(180);
/// How long macOS may take to write a crash report. It took 34 seconds after most crashes on GitHub's runners, and more
/// than 60 after the first one on a slow day.
const REPORT: Duration = Duration::from_secs(120);
/// What is known about a crash without a report.
const NO_REPORT: &str = "the app ended without a crash report";

/// What Apple allows as a bundle id.
/// <https://developer.apple.com/documentation/bundleresources/information-property-list/cfbundleidentifier>
static BUNDLE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9-]*(\.[A-Za-z0-9-]+)+$").expect("a valid pattern"));

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ios {
    pub name: String,
    /// The app's bundle id.
    pub bundle_id: String,
    /// The `.app` folder, built for the simulator and installed before every run. Without it, the app must be there.
    app: Option<PathBuf>,
    /// The simulator, by its name or id. Without it, the only one that runs.
    simulator: Option<String>,
    /// Steps in one session. Every session starts the app again.
    #[serde(default = "actions")]
    actions: u32,
    /// Install the app anew before every session. Failures repeat more often, but the app forgets a sign-in.
    #[serde(default)]
    fresh: bool,
    /// Elements to leave alone, as regular expressions for their text.
    #[serde(default)]
    avoid: Vec<String>,
    /// Seconds without an answer before the app counts as stuck.
    #[serde(default = "hang")]
    hang: u32,
    /// Found by `prepare`, and used by everything after it.
    #[serde(skip)]
    ready: OnceLock<Ready>,
}

struct Ready {
    simulator: Simulator,
    runner: Runner,
    installed: Installed,
}

impl std::fmt::Debug for Ready {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.simulator.udid)
    }
}

fn actions() -> u32 {
    100
}

fn hang() -> u32 {
    10
}

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from).context("HOME is not set")
}

impl Engine for Ios {
    fn name(&self) -> &str {
        &self.name
    }

    fn check(&self, _config: &Config) -> Result<()> {
        if !BUNDLE_ID.is_match(&self.bundle_id) {
            bail!("`bundle_id` must be a bundle id, such as `com.example.app`");
        }
        // It becomes an argument of simctl.
        if self.simulator.as_ref().is_some_and(|s| s.is_empty() || s.starts_with('-')) {
            bail!("`simulator` is not the name of a simulator");
        }
        if !(1..=10_000).contains(&self.actions) {
            bail!("`actions` must be from 1 to 10000");
        }
        if !(2..=600).contains(&self.hang) {
            bail!("`hang` must be from 2 to 600 seconds");
        }
        if self.fresh && self.app.is_none() {
            bail!("`fresh` needs `app`, to install it again");
        }
        for r in &self.avoid {
            Regex::new(r).with_context(|| format!("`avoid` {r:?}"))?;
        }
        Ok(())
    }

    fn prepare(&self, config: &Config) -> Result<()> {
        let simulator = Simulator::find(self.simulator.as_deref())?;
        if let Some(app) = &self.app {
            simulator.install(&config.root.join(app))?;
        }
        let Some(installed) = simulator.installed(&self.bundle_id)? else {
            let hint = if self.app.is_some() { "`app` holds another app" } else { "Install it, or set `app`" };
            bail!("{} is not installed on {}. {hint}", self.bundle_id, simulator.name);
        };
        let runner = Runner::build(&simulator)?;
        let _ = self.ready.set(Ready { simulator, runner, installed });
        Ok(())
    }

    fn fuzz(&self, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary> {
        let store = Store::open(config, &self.name)?;
        let known = store.failures()?.into_iter().map(|f| f.id).collect();
        let app = self.on_simulator(config, stop)?;
        Fuzz { app, store, known, found: BTreeMap::new(), sessions: 0, useless: 0, steps: 0, left: 0, unread: 0 }.run(options)
    }

    fn replay(&self, config: &Config, names: &[String], stop: &AtomicBool) -> Result<Vec<Replayed>> {
        let store = Store::open(config, &self.name)?;
        let app = self.on_simulator(config, stop)?;
        let (mut all, mut unclear) = (Vec::new(), Vec::new());
        for name in store.names(names)? {
            let saved = store.failures()?.into_iter().find(|f| f.id == name);
            let input = if saved.is_some() { store.failing_input(&name)? } else { store.kept(&name)? };
            let steps = from_lines(&input)?;
            let tries = if saved.is_some() { TRIES } else { 1 };
            let (mut failure, mut why) = (None, None);
            for _ in 0..tries {
                let played = match app.replay(&steps) {
                    Ok(played) => played,
                    Err(e) => {
                        why = Some(format!("{e:#}"));
                        break;
                    }
                };
                if stop.load(Ordering::SeqCst) && played.seen.is_empty() {
                    bail!("stopped");
                }
                if played.cut_short() {
                    why = Some(format!("the time was up after {} of {} steps. This Mac may be too busy", played.trace.actions.len(), steps.len()));
                }
                if played.seen.is_empty() && !played.trace.missed.is_empty() {
                    let at = played.trace.missed[0];
                    eprintln!("{name}: {} of {} steps found nothing to act on, the first being: {}", played.trace.missed.len(), steps.len(), steps.get(at).map_or("?".into(), Action::describe));
                }
                // The one that was asked for, or else the first that did happen.
                let same = saved.as_ref().and_then(|f| played.failure(&f.id));
                let done = same.is_some();
                failure = same.or(played.seen.first()).map(|s| self.describe(s, input.len(), played.took, true)).or(failure);
                if done {
                    break;
                }
            }
            match (failure, why) {
                (None, Some(why)) => unclear.push(format!("{name}: {why}")),
                (failure, _) => all.push(Replayed { name, failure }),
            }
        }
        if !unclear.is_empty() {
            // What was clear would be lost in an error, so it goes with it.
            let clear = all.iter().map(|r| format!("\n{}: {}", r.name, r.failure.as_ref().map_or("no failure", |f| &f.failure.signature)));
            bail!("cannot say whether this still fails:\n{}{}", unclear.join("\n"), clear.collect::<String>());
        }
        Ok(all)
    }

    fn minimize(&self, config: &Config, saved: &Saved, time: Duration, stop: &AtomicBool) -> Result<usize> {
        let store = Store::open(config, &self.name)?;
        let app = self.on_simulator(config, stop)?;
        let before = from_lines(&store.failing_input(&saved.id)?)?;
        let deadline = Instant::now() + time;
        let fails = |steps: &[Action]| -> Result<bool> {
            let played = app.replay(steps)?;
            if stop.load(Ordering::SeqCst) {
                bail!("stopped");
            }
            Ok(played.failure(&saved.id).is_some())
        };
        // As often as `replay` does, so that the two agree.
        let mut tries = 1;
        while !fails(&before)? {
            if tries == TRIES {
                bail!("{} did not fail this way again in {TRIES} tries", saved.id);
            }
            tries += 1;
        }
        let input = to_lines(&minimize(before, deadline, fails)?);
        store.save(&Saved { size: input.len(), ..saved.clone() }, &input)?;
        Ok(input.len())
    }
}

impl Ios {
    fn on_simulator<'a>(&'a self, config: &Config, stop: &'a AtomicBool) -> Result<App<'a>> {
        let ready = self.ready.get().context("the simulator was not prepared")?;
        Ok(App { target: self, ready, package: self.app.as_ref().map(|a| config.root.join(a)), stop })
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

/// What one start of the app is for.
enum Session<'a> {
    /// New steps from this seed, until this moment.
    New(u64, Instant),
    Replay(&'a [Action]),
}

/// What one session gave.
struct Played {
    seen: Vec<Seen>,
    trace: Trace,
    took: Duration,
    /// Neither stopped nor out of time.
    complete: bool,
    /// The log, or what the app printed, could not be read, so an error in Dart or in a web view would not be seen.
    unread: bool,
    /// The end of what xcodebuild wrote.
    end: String,
}

impl Played {
    fn failure(&self, id: &str) -> Option<&Seen> {
        self.seen.iter().find(|s| id_of(&s.failure) == id)
    }

    /// Whether the time was up before the last step. The test looks at it only between two steps, so when one of them
    /// takes too long, we end it. A session that someone stopped is cut short too.
    fn cut_short(&self) -> bool {
        !self.complete || self.trace.end.as_deref() == Some("time")
    }

    /// An error when the test did not get to the app, so that nothing was tried.
    fn useful(&self) -> Result<()> {
        if self.complete && self.seen.is_empty() && (!self.trace.started || self.trace.end.is_none()) {
            bail!("the test did not {}: {}\n{}", if self.trace.started { "end" } else { "start" }, self.trace.end.as_deref().unwrap_or("it says nothing"), self.end);
        }
        Ok(())
    }
}

/// The app in a simulator that is ready for it.
struct App<'a> {
    target: &'a Ios,
    ready: &'a Ready,
    /// What to install before each session, when it is to be fresh.
    package: Option<PathBuf>,
    stop: &'a AtomicBool,
}

impl App<'_> {
    /// Does these steps again. Now and then a session breaks off by itself, which says nothing about the app, so then
    /// there is another one.
    fn replay(&self, steps: &[Action]) -> Result<Played> {
        let mut useless = 0;
        loop {
            let played = self.play(&Session::Replay(steps))?;
            let Err(e) = played.useful() else { return Ok(played) };
            useless += 1;
            if useless >= USELESS {
                return Err(e);
            }
        }
    }

    /// Starts the app, lets the test do its steps, and reads what broke.
    fn play(&self, session: &Session) -> Result<Played> {
        let (simulator, id) = (&self.ready.simulator, &self.target.bundle_id);
        if let (true, Some(package)) = (self.target.fresh, &self.package) {
            simulator.uninstall(id)?;
            simulator.install(package)?;
        }
        let folder = tempfile::tempdir()?;
        let trace = folder.path().join("trace.jsonl");
        std::fs::write(&trace, "")?;
        let (seed, seconds, actions) = match session {
            Session::New(seed, until) => (*seed, until.saturating_duration_since(Instant::now()).as_secs_f64(), None),
            Session::Replay(steps) => (0, 60.0 + (STEP * steps.len() as u32).as_secs_f64(), Some(*steps)),
        };
        let running = self.ready.installed.capacitor;
        let plan = Plan { app: id, running, trace: trace.clone(), seed, count: self.target.actions, seconds, avoid: &self.target.avoid, actions };
        let plan_file = folder.path().join("plan.json");
        std::fs::write(&plan_file, serde_json::to_vec(&plan)?)?;

        let reports = home()?.join("Library/Logs/DiagnosticReports");
        let before = reports::list(&reports);
        let since = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let started = Instant::now();
        let mut console = if running { Some(simulator.launch(id)?) } else { None };
        let test = self.ready.runner.start(simulator, &plan_file, &folder.path().join("xcodebuild"));
        if test.is_err() && running {
            simulator.terminate(id)?;
        }
        let mut test = test?;
        let watched = self.watch(&mut test, &mut console, &trace, Duration::from_secs_f64(seconds));
        // Before anything can fail: neither may go on without us.
        test.kill_if_running()?;
        simulator.terminate(RUNNER_APP)?;
        let trace = Trace::read(&std::fs::read_to_string(&trace)?);
        let Watched { hung, complete, restarted } = watched?;

        let gone = trace.end.as_deref() == Some("gone");
        let deaf = ended(&mut console)?;
        // Ending a stuck app can leave a report too, which would be about us.
        let report = if hung.is_none() { self.report(&reports, &before, since, gone || restarted) } else { None };
        let mut unread = false;
        let mut said = String::new();
        // The log is slow to read, and says something only then. It is read last, because it can be late as well.
        if report.is_some() || self.ready.installed.flutter {
            let log = simulator.log(&self.ready.installed.program, since);
            unread = !log.as_ref().is_ok_and(|l| l.ok);
            said = log.map(|l| reports::messages(&l.stdout)).unwrap_or_default();
        }
        let mut seen: Vec<Seen> = hung.into_iter().collect();
        if let Some(report) = &report {
            seen.extend(reports::crash(report, &self.about(since), &said));
        } else if gone && seen.is_empty() && !self.stop.load(Ordering::SeqCst) {
            let text = "The app ended, and macOS wrote no crash report. It may have ended itself.";
            seen.push(Seen { failure: Failure { kind: Kind::Crash, signature: NO_REPORT.into() }, text: text.into() });
        }
        seen.extend(reports::dart_errors(&said));
        if let Some(console) = &mut console {
            // When the app goes on without it, nobody reads what the app prints.
            unread |= deaf && !gone && report.is_none();
            seen.extend(reports::page_errors(&console.output(true)?.stdout));
        }
        simulator.terminate(id)?;
        Ok(Played { seen, trace, took: started.elapsed(), complete, unread, end: test.output(false)?.end() })
    }

    /// Waits for the end of the test.
    fn watch(&self, test: &mut Running, console: &mut Option<Running>, trace: &std::path::Path, time: Duration) -> Result<Watched> {
        let hang = Duration::from_secs(self.target.hang.into());
        // The test looks at the time itself, between two steps.
        let limit = Instant::now() + START + time + hang * 4;
        let (mut size, mut last) = (0, Instant::now());
        let mut restarted = false;
        loop {
            if test.ended()?.is_some() {
                return Ok(Watched { hung: None, complete: true, restarted });
            }
            if self.stop.load(Ordering::SeqCst) || Instant::now() > limit {
                return Ok(Watched { hung: None, complete: false, restarted });
            }
            let text = std::fs::read_to_string(trace)?;
            if text.len() != size {
                // The app that we started has ended before the first step.
                restarted |= size == 0 && ended(console)?;
                (size, last) = (text.len(), Instant::now());
            } else if last.elapsed() > hang {
                let trace = Trace::read(&text);
                if trace.end.is_none() && !trace.actions.is_empty() {
                    if let Some(seen) = self.stuck()? {
                        return Ok(Watched { hung: Some(seen), complete: true, restarted });
                    }
                }
                // The test may be waiting for an animation, or typing a long text.
                last = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Whether the app's main thread does not come back to wait for the next event.
    fn stuck(&self) -> Result<Option<Seen>> {
        let mut found = None;
        for _ in 0..2 {
            let Some(process) = self.ready.simulator.process(&self.target.bundle_id)? else { return Ok(None) };
            // For two seconds.
            let sample = tool("sample", &[&process.to_string(), "2", "-mayDie"])?;
            found = reports::stuck(&sample.stdout, &self.ready.installed.program);
            if found.is_none() {
                return Ok(None);
            }
        }
        Ok(found)
    }

    /// What a crash report must be about.
    fn about(&self, since: u64) -> reports::App<'_> {
        reports::App { bundle_id: &self.target.bundle_id, program: &self.ready.installed.program, udid: &self.ready.simulator.udid, since }
    }

    /// The crash report that is not in `before`, nor about a crash before `since`: the one of an earlier session can be
    /// late. An app that is `gone` must have one, which can take a while.
    fn report(&self, folder: &std::path::Path, before: &HashSet<PathBuf>, since: u64, gone: bool) -> Option<String> {
        // The tests have an app that never gets a report, and cannot wait for it that long.
        let patience = std::env::var("TRIMFUZZ_TEST_REPORT_SECONDS").ok().and_then(|s| s.parse().ok()).map_or(REPORT, Duration::from_secs);
        let deadline = Instant::now() + if gone { patience } else { Duration::ZERO };
        loop {
            let new = reports::list(folder).into_iter().filter(|p| !before.contains(p)).filter_map(|p| std::fs::read(p).ok());
            let found = new.map(|r| String::from_utf8_lossy(&r).into_owned()).find(|r| reports::crash(r, &self.about(since), "").is_some());
            if found.is_some() || Instant::now() >= deadline || self.stop.load(Ordering::SeqCst) {
                return found;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

/// What became of the test of one session.
struct Watched {
    /// The hang that ended it.
    hung: Option<Seen>,
    /// Whether it came to its own end.
    complete: bool,
    /// Whether the test had to start an app again that was running already.
    restarted: bool,
}

/// Whether nobody hears any more what the app prints, if somebody did. The console ends with the app that it started.
fn ended(console: &mut Option<Running>) -> Result<bool> {
    Ok(match console {
        Some(console) => console.ended()?.is_some(),
        None => false,
    })
}

struct Fuzz<'a> {
    app: App<'a>,
    store: Store,
    known: HashSet<String>,
    found: BTreeMap<String, Found>,
    sessions: u32,
    /// Sessions in a row that did not reach the app.
    useless: u32,
    steps: u64,
    left: u64,
    unread: u32,
}

impl Fuzz<'_> {
    fn run(mut self, options: &Options) -> Result<Summary> {
        let mut rng = Rng::new(options.seed);
        let mut log = self.store.log()?;
        let started = Instant::now();
        let deadline = started + options.time;
        while Instant::now() < deadline && !self.app.stop.load(Ordering::SeqCst) {
            let played = self.play(&Session::New(rng.number(), deadline))?;
            let steps = played.trace.done();
            let input = to_lines(&steps);
            let name = self.store.keep(&input)?;
            let result = if played.seen.is_empty() { "ok".into() } else { played.seen.iter().map(|s| id_of(&s.failure)).collect::<Vec<_>>().join(" ") };
            serde_json::to_writer(&mut log, &Entry { input: name, recipe: None, size: input.len(), result, ms: played.took.as_millis() as u64 })?;
            log.write_all(b"\n")?;
            log.flush()?;
            for seen in &played.seen {
                self.failed(&steps, &input, seen, played.took)?;
            }
        }
        self.summary(started)
    }

    /// One session, and what it says about the run as a whole.
    fn play(&mut self, session: &Session) -> Result<Played> {
        let played = self.app.play(session)?;
        self.count(&played);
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

    fn count(&mut self, played: &Played) {
        self.sessions += 1;
        self.steps += played.trace.actions.len() as u64;
        self.left += u64::from(played.trace.left);
        self.unread += u32::from(played.unread);
    }

    fn failed(&mut self, steps: &[Action], input: &[u8], seen: &Seen, took: Duration) -> Result<()> {
        let id = id_of(&seen.failure);
        let signature = &seen.failure.signature;
        if let Some(found) = self.found.get_mut(&id) {
            found.times += 1;
            return Ok(());
        }
        // Only the same failure counts, or one with a report where this one had none: the report can be too late, and
        // then the second one says what the crash was. It is saved in any case: that a crash depends on the moment does
        // not make it one less.
        let mut repeats = false;
        if !self.app.stop.load(Ordering::SeqCst) {
            let again = match self.app.replay(steps) {
                Ok(again) => again,
                // It was found all the same, and must not be lost.
                Err(e) => {
                    eprintln!("{}: {signature}. It could not be tried again: {e:#}", self.app.target.name);
                    return self.save(seen, input, took, false);
                }
            };
            self.count(&again);
            repeats = again.failure(&id).is_some();
            if let (false, NO_REPORT, Some(better)) = (repeats, signature.as_str(), again.seen.iter().find(|s| s.failure.kind != Kind::Hang)) {
                self.save(better, input, again.took, true)?;
                return Ok(());
            }
            if !repeats && !self.app.stop.load(Ordering::SeqCst) {
                let others: Vec<&str> = again.seen.iter().map(|s| s.failure.signature.as_str()).collect();
                let others = if others.is_empty() { "nothing".into() } else { others.join(", ") };
                let others = others + if again.cut_short() { ", but the time was up before the last step" } else { "" };
                eprintln!("{}: {}. Tried again, {} of {} steps found their element, and what failed was: {others}", self.app.target.name, signature, again.trace.done().len(), steps.len());
            }
        }
        self.save(seen, input, took, repeats)
    }

    fn save(&mut self, seen: &Seen, input: &[u8], took: Duration, repeats: bool) -> Result<()> {
        let saved = self.app.target.describe(seen, input.len(), took, repeats);
        let id = saved.id.clone();
        if let Some(found) = self.found.get_mut(&id) {
            found.times += 1;
            return Ok(());
        }
        let new = !self.known.contains(&id);
        if new {
            self.store.save(&saved, input)?;
        }
        self.found.insert(id, Found { saved, times: 1, new });
        Ok(())
    }

    fn summary(self, started: Instant) -> Result<Summary> {
        let stopped = self.app.stop.load(Ordering::SeqCst);
        if self.steps == 0 && self.found.is_empty() && !stopped {
            bail!("the test did nothing in this time. Give it more with --time: a session takes about 20 seconds to start");
        }
        let simulator = &self.app.ready.simulator;
        let mut notes = vec![format!("{} steps in {} sessions on the simulator {}. trimfuzz does not see how much of the app they reached", self.steps, self.sessions, simulator.name)];
        if self.left > 0 {
            notes.push(format!("{} steps led out of the app, and it was brought back", self.left));
        }
        if self.unread > 0 {
            notes.push(format!("the log could not be read after {} sessions, so an error in Dart or in a web view may have gone unseen", self.unread));
        }
        if self.found.values().any(|f| !f.saved.repeats) {
            let again = "the same steps do not always give the same result, so a failure that did not repeat can still be real";
            notes.push(if stopped { "it was stopped, so not every failure was tried a second time" } else { again }.into());
        }
        Ok(Summary {
            target: self.app.target.name.clone(),
            runs: self.steps,
            corpus: self.sessions as usize,
            seconds: started.elapsed().as_secs_f64(),
            notes,
            failures: self.found.into_values().collect(),
            ..Summary::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Played, Trace};
    use crate::config::Config;
    use std::time::Duration;

    #[test]
    fn a_session_that_we_had_to_end_was_cut_short() {
        let cut = |complete, end: Option<&str>| {
            let trace = Trace { end: end.map(String::from), ..Trace::default() };
            Played { seen: Vec::new(), trace, took: Duration::ZERO, complete, unread: false, end: String::new() }.cut_short()
        };
        assert!(cut(false, None) && cut(true, Some("time")));
        assert!(!cut(true, Some("done")) && !cut(true, None));
    }

    #[test]
    fn a_target_that_cannot_work_is_refused() {
        let error = |more: &str| format!("{:#}", Config::parse(&format!("[[ios]]\nname = 'a'\n{more}"), "/r".into()).unwrap_err());
        for (more, why) in [
            ("bundle_id = 'shop'", "must be a bundle id"),
            ("bundle_id = '--x.y'", "must be a bundle id"),
            ("bundle_id = 'a.b'\nsimulator = '-x'", "not the name of a simulator"),
            ("bundle_id = 'a.b'\nactions = 0", "`actions`"),
            ("bundle_id = 'a.b'\nhang = 1", "`hang`"),
            ("bundle_id = 'a.b'\nfresh = true", "`fresh` needs `app`"),
            ("bundle_id = 'a.b'\navoid = ['(']", "`avoid`"),
        ] {
            assert!(error(more).contains(why), "{more}: {}", error(more));
        }
        assert!(Config::parse("[[ios]]\nname = 'a'\nbundle_id = 'com.acme.my-shop'", "/r".into()).is_ok());
    }
}
