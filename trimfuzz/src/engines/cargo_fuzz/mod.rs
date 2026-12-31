//! Runs the cargo-fuzz targets that a project already has. libFuzzer, inside each target, makes the inputs. trimfuzz builds
//! the targets, starts them again after each failure, and saves the failures in the common form.
mod build;
mod discover;
mod process;
mod report;

pub use discover::discover;

use super::{Engine, Found, Options, Replayed, Summary};
use crate::config::{Config, LimitOverrides, Limits};
use crate::files::matching_if_any;
use crate::minimize::minimize;
use crate::oracle::{Failure, Kind};
use crate::store::{hash, id_of, Saved, Store};
use anyhow::{bail, Context, Result};
use process::{Ended, Fuzzer, Why};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Stands for the fuzz target's own name in `seeds` and `dictionary`.
const TARGET: &str = "{target}";
/// How often a hang or memory failure that did not repeat is tried again, when another input shows it.
const TRIES: u32 = 3;

/// A `[[cargo_fuzz]]` table: one fuzz crate, with one or more targets.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    name: String,
    /// The folder of the fuzz crate, relative to the config file.
    #[serde(default = "usual_folder")]
    folder: PathBuf,
    /// The fuzz targets to run. All of the crate when not given.
    targets: Option<Vec<String>>,
    #[serde(default = "usual_toolchain")]
    toolchain: String,
    #[serde(default)]
    sanitizer: Sanitizer,
    /// Cargo features of the fuzz crate.
    #[serde(default)]
    features: Vec<String>,
    /// Example inputs, as globs relative to the config file.
    #[serde(default)]
    seeds: Vec<String>,
    /// A dictionary file in libFuzzer's format.
    dictionary: Option<String>,
    limits: Option<LimitOverrides>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Sanitizer {
    #[default]
    Address,
    None,
}

fn usual_folder() -> PathBuf {
    "fuzz".into()
}

fn usual_toolchain() -> String {
    "nightly".into()
}

/// One fuzz target of a crate. Each is a target of its own for trimfuzz, called `<name of the table>-<fuzz target>`.
#[derive(Debug)]
pub struct FuzzTarget {
    name: String,
    bin: String,
    table: Arc<Table>,
    /// Known once it is built.
    program: OnceLock<PathBuf>,
}

/// The fuzz targets that the tables stand for. Reads each crate's Cargo.toml, and runs nothing.
pub fn expand(tables: Vec<Table>, root: &Path) -> Result<Vec<FuzzTarget>> {
    let mut all = Vec::new();
    let mut names = HashSet::new();
    for table in tables {
        if !names.insert(table.name.to_ascii_lowercase()) {
            bail!("two `cargo_fuzz` tables are called `{}`", table.name);
        }
        let bins = table.bins(root).with_context(|| format!("cargo_fuzz `{}`", table.name))?;
        let table = Arc::new(table);
        all.extend(bins.into_iter().map(|bin| FuzzTarget { name: format!("{}-{bin}", table.name), bin, table: table.clone(), program: OnceLock::new() }));
    }
    Ok(all)
}

impl Table {
    fn bins(&self, root: &Path) -> Result<Vec<String>> {
        let manifest = root.join(&self.folder).join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest).with_context(|| format!("cannot read {}", manifest.display()))?;
        let has = discover::bins(&text.parse().with_context(|| format!("in {}", manifest.display()))?);
        let Some(wanted) = &self.targets else {
            if has.is_empty() {
                bail!("{} has no fuzz target: cargo-fuzz takes them from its `[[bin]]` tables", manifest.display());
            }
            return Ok(has);
        };
        if wanted.is_empty() {
            bail!("`targets` is empty. Leave it out for all targets");
        }
        if let Some(t) = wanted.iter().find(|t| !has.contains(t)) {
            bail!("{} has no fuzz target `{t}`. It has: {}", manifest.display(), has.join(", "));
        }
        Ok(wanted.clone())
    }
}

impl Engine for FuzzTarget {
    fn name(&self) -> &str {
        &self.name
    }

    fn group(&self) -> Option<&str> {
        Some(&self.table.name)
    }

    fn check(&self, config: &Config) -> Result<()> {
        let toolchain = &self.table.toolchain;
        if toolchain.is_empty() || toolchain.starts_with(['+', '-']) {
            bail!("`toolchain` must be a name such as `nightly` or `nightly-2026-06-01`");
        }
        if self.table.limits.as_ref().is_some_and(|l| l.runs_per_second.is_some()) {
            bail!("`runs_per_second` does not work here: libFuzzer runs the inputs inside one process, and cannot be slowed down");
        }
        self.limits(config).check()
    }

    fn prepare(&self, config: &Config) -> Result<()> {
        // Makes the `.gitignore` that also covers the build.
        Store::open(config, &self.name)?;
        let program = build::build(config, &self.table, &self.bin)?;
        // It can be set already only to the same path.
        let _ = self.program.set(program);
        Ok(())
    }

    fn fuzz(&self, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary> {
        let started = Instant::now();
        let store = Store::open(config, &self.name)?;
        let mut state = State::default();
        self.first_inputs(config, &store, &mut state.summary.notes)?;
        let session = Session {
            root: &config.root,
            target: self,
            fuzzer: self.fuzzer(config, stop)?,
            dictionary: self.dictionary(config)?,
            known: store.failures()?.into_iter().map(|f| f.id).collect(),
            store,
            deadline: started + options.time,
            stop,
            state: Mutex::new(state),
        };
        std::thread::scope(|s| -> Result<()> {
            let session = &session;
            let workers: Vec<_> = (0..options.jobs.max(1)).map(|n| s.spawn(move || session.work(options.seed.wrapping_add(n as u64 * 1_000_003)))).collect();
            workers.into_iter().try_for_each(|w| w.join().expect("a worker does not panic"))
        })?;
        session.summary(started.elapsed())
    }

    fn replay(&self, config: &Config, names: &[String], stop: &AtomicBool) -> Result<Vec<Replayed>> {
        let store = Store::open(config, &self.name)?;
        let fuzzer = self.fuzzer(config, stop)?;
        let known = store.names(&[])?;
        let mut all = Vec::new();
        for name in store.names(names)? {
            if !known.contains(&name) {
                bail!("no failure is called `{name}`. libFuzzer does not log its inputs, so only a saved failure can be run again");
            }
            let input = store.failing_input(&name)?;
            let ended = fuzzer.run_one(&input)?;
            let failure = self.judge(&config.root, &ended)?.map(|f| self.describe(f, &ended, input.len(), true));
            all.push(Replayed { name, failure });
        }
        Ok(all)
    }

    fn minimize(&self, config: &Config, saved: &Saved, time: Duration, stop: &AtomicBool) -> Result<usize> {
        let store = Store::open(config, &self.name)?;
        let fuzzer = self.fuzzer(config, stop)?;
        // Not libFuzzer's own `-minimize_crash`, which is content with any other failure.
        let fails = |input: &[u8]| Ok(self.judge(&config.root, &fuzzer.run_one(input)?)?.as_ref() == Some(&saved.failure));
        let before = store.failing_input(&saved.id)?;
        let deadline = Instant::now() + time;
        if !fails(&before)? {
            bail!("{} does not fail this way any more", saved.id);
        }
        let least = minimize(before, deadline, fails)?;
        store.save(&Saved { size: least.len(), ..saved.clone() }, &least)?;
        Ok(least.len())
    }
}

impl FuzzTarget {
    fn limits(&self, config: &Config) -> Limits {
        config.limits_with(self.table.limits.as_ref())
    }

    fn fuzzer<'a>(&'a self, config: &Config, stop: &'a AtomicBool) -> Result<Fuzzer<'a>> {
        let program = self.program.get().context("the fuzz target is not built")?;
        Ok(Fuzzer { program, limits: self.limits(config), stop })
    }

    /// The failure of a run of one input. `None` when it was fine, and an error when the target did not even start.
    fn judge(&self, root: &Path, ended: &Ended) -> Result<Option<Failure>> {
        if ended.why == Why::Stopped {
            bail!("stopped");
        }
        let failure = report::judge(ended, root);
        if failure.is_none() && !ended.status.success() {
            bail!("the fuzz target ended without saying why ({}):\n{}{}", ended.status, ended.heard.last, build::hint(&ended.status, self.table.sanitizer));
        }
        Ok(failure)
    }

    fn path_of(&self, config: &Config, pattern: &str) -> PathBuf {
        config.root.join(pattern.replace(TARGET, &self.bin))
    }

    fn dictionary(&self, config: &Config) -> Result<Option<PathBuf>> {
        let Some(pattern) = &self.table.dictionary else { return Ok(None) };
        let path = self.path_of(config, pattern);
        if path.is_file() {
            return Ok(Some(path));
        }
        // One pattern stands for the dictionaries of several targets, and not each has one.
        if pattern.contains(TARGET) {
            return Ok(None);
        }
        bail!("there is no dictionary {}", path.display())
    }

    /// Copies the examples, and what the project's own fuzzing has kept, to our corpus. The project's folders are only read.
    fn first_inputs(&self, config: &Config, store: &Store, notes: &mut Vec<String>) -> Result<()> {
        let mut paths = Vec::new();
        for pattern in &self.table.seeds {
            let found = matching_if_any(&config.root, &pattern.replace(TARGET, &self.bin))?;
            if found.is_empty() && !pattern.contains(TARGET) {
                bail!("no file matches seeds {pattern:?}");
            }
            paths.extend(found);
        }
        for kept in ["corpus", "artifacts"] {
            let folder = config.root.join(&self.table.folder).join(kept).join(&self.bin);
            if folder.is_dir() {
                paths.extend(files(&folder)?);
            }
        }
        if paths.is_empty() {
            notes.push("it has no example inputs. A few in `seeds` help more than a longer run".into());
        }
        let max = self.limits(config).max_input;
        let mut cut = 0;
        for path in &paths {
            let mut input = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
            if input.len() > max {
                // As libFuzzer itself does.
                input.truncate(max);
                cut += 1;
            }
            store.keep(&input)?;
        }
        if cut > 0 {
            notes.push(format!("{cut} example inputs were cut to `max_input`, {max} bytes"));
        }
        Ok(())
    }

    fn describe(&self, failure: Failure, ended: &Ended, size: usize, repeats: bool) -> Saved {
        const KEEP: usize = 4000;
        let id = id_of(&failure);
        Saved {
            replay: format!("trimfuzz replay {} {id}", self.name),
            id,
            target: self.name.clone(),
            failure,
            repeats,
            size,
            ms: ended.took.as_millis() as u64,
            // Its start, which says what happened. After it comes a long stack and a picture of the memory.
            output: ended.heard.report.chars().take(KEEP).collect(),
        }
    }
}

fn files(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(folder).with_context(|| format!("cannot read {}", folder.display()))? {
        let path = entry?.path();
        if path.is_file() {
            paths.push(path);
        }
    }
    Ok(paths)
}

#[derive(Default)]
struct State {
    summary: Summary,
    found: HashMap<String, Found>,
    tries: HashMap<String, u32>,
    restarts: u32,
    /// Code edges in the program, those that the first inputs reached, and all that were reached.
    edges: u64,
    edges_at_first: Option<u64>,
    edges_reached: u64,
    /// Over a limit, but the input was lost.
    lost: u32,
}

struct Session<'a> {
    root: &'a Path,
    target: &'a FuzzTarget,
    fuzzer: Fuzzer<'a>,
    dictionary: Option<PathBuf>,
    store: Store,
    known: HashSet<String>,
    deadline: Instant,
    stop: &'a AtomicBool,
    state: Mutex<State>,
}

impl Session<'_> {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// libFuzzer ends at the first failure, so start it again until the time is up. It goes on from the corpus.
    fn work(&self, mut seed: u64) -> Result<()> {
        loop {
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.stop.load(Ordering::SeqCst) {
                return Ok(());
            }
            let corpus = self.store.folder.join("corpus");
            let ended = self.fuzzer.fuzz(&corpus, self.dictionary.as_deref(), seed, left)?;
            seed = seed.wrapping_add(1);
            self.count(&ended);
            if ended.why == Why::Stopped {
                return Ok(());
            }
            let Some(failure) = self.target.judge(self.root, &ended)? else { return Ok(()) };
            self.state().restarts += 1;
            let Some(input) = &ended.input else {
                if ended.why == Why::Itself {
                    bail!("the fuzz target failed before it was given an input:\n{}", ended.heard.report);
                }
                self.state().lost += 1;
                continue;
            };
            self.failed(failure, &ended, input)?;
            // An example that fails would end every later start.
            self.forget(input)?;
            if input.is_empty() && ended.heard.edges_at_first.is_none() {
                self.state().summary.notes.push("it fails on the empty input, which libFuzzer always tries first, so nothing else could be tried. Fix that first".into());
                return Ok(());
            }
        }
    }

    fn count(&self, ended: &Ended) {
        let (mut state, heard) = (self.state(), &ended.heard);
        state.summary.runs += heard.runs;
        state.edges = heard.edges;
        state.edges_at_first = state.edges_at_first.or(heard.edges_at_first);
        state.edges_reached = state.edges_reached.max(heard.edges_reached);
    }

    fn failed(&self, failure: Failure, ended: &Ended, input: &[u8]) -> Result<()> {
        let id = id_of(&failure);
        // A crash is a crash, even once. These two can come from a busy computer, or from the inputs before this one.
        let must_repeat = matches!(failure.kind, Kind::Hang | Kind::Memory);
        {
            let mut state = self.state();
            if let Some(found) = state.found.get_mut(&id) {
                found.times += 1;
                return Ok(());
            }
            let tries = state.tries.entry(id.clone()).or_default();
            *tries += 1;
            if *tries > TRIES {
                state.summary.unconfirmed += 1;
                return Ok(());
            }
        }
        let again = self.fuzzer.run_one(input)?;
        let repeats = again.why != Why::Stopped && report::judge(&again, self.root).as_ref() == Some(&failure);
        let mut state = self.state();
        if !repeats && must_repeat {
            state.summary.unconfirmed += 1;
            return Ok(());
        }
        // Another worker may have been faster.
        if let Some(found) = state.found.get_mut(&id) {
            found.times += 1;
            return Ok(());
        }
        let saved = self.target.describe(failure, if repeats { &again } else { ended }, input.len(), repeats);
        let new = !self.known.contains(&id);
        if new {
            self.store.save(&saved, input)?;
        }
        state.found.insert(id, Found { saved, times: 1, new });
        Ok(())
    }

    /// Takes an input out of our corpus. libFuzzer names files in its own way, so the content decides.
    fn forget(&self, input: &[u8]) -> Result<()> {
        for path in self.store.corpus()? {
            // Another worker may have taken it out, and libFuzzer replaces an input by a smaller one.
            if std::fs::metadata(&path).is_ok_and(|m| m.len() == input.len() as u64) && std::fs::read(&path).is_ok_and(|c| hash(&c) == hash(input)) {
                let _ = std::fs::remove_file(&path);
            }
        }
        Ok(())
    }

    fn summary(self, took: Duration) -> Result<Summary> {
        let corpus = self.store.corpus()?.len();
        let state = self.state.into_inner().unwrap_or_else(|e| e.into_inner());
        let mut failures: Vec<Found> = state.found.into_values().collect();
        failures.sort_by(|a, b| a.saved.id.cmp(&b.saved.id));
        let mut notes = state.summary.notes;
        match state.edges_at_first {
            Some(first) => notes.push(format!("reached {} of the {} code edges built into it, dependencies included, {first} of them with the first inputs", state.edges_reached, state.edges)),
            None => notes.push("it did not get through the inputs it started with, so it made no new ones".into()),
        }
        if state.restarts > 0 {
            notes.push(format!("started again {} times, because libFuzzer ends at each failure", state.restarts));
        }
        if state.lost > 0 {
            notes.push(format!("{} times it went over a limit and the input could not be saved", state.lost));
        }
        notes.dedup();
        Ok(Summary { target: self.target.name.clone(), corpus, seconds: took.as_secs_f64(), notes, failures, ..state.summary })
    }
}
