//! Fuzzes a command-line program: pick an input, change it, run it, and keep what is new.
use super::{Engine, Found, Options, Replayed, Summary};
use crate::config::{Config, Target};
use crate::files::matching;
use crate::minimize::minimize;
use crate::mutate::{mutate, Sources};
use crate::oracle::{Failure, Oracle};
use crate::rng::Rng;
use crate::runner::{Outcome, Run, Runner};
use crate::sandbox::{Base, Copy};
use crate::store::{hash, id_of, Entry, Recipe, Saved, Store};
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

/// Enough variety, and little enough to keep in memory.
const MAX_CORPUS: usize = 4000;
const MAX_CORPUS_BYTES: usize = 256 * 1024 * 1024;
/// The part of the time that running the inputs of earlier runs again may take: one in this many.
const EARLIER: u32 = 5;
/// One in this many ordinary inputs is kept, when it is small.
const DRIFT: usize = 20;
const SMALL: usize = 16 * 1024;
/// How often a failure that did not repeat is tried again, when another input shows it.
const TRIES: u32 = 3;

impl Engine for Target {
    fn name(&self) -> &str {
        &self.name
    }

    fn check(&self, config: &Config) -> Result<()> {
        Target::check(self)?;
        config.limits_of(self).check()
    }

    fn fuzz(&self, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary> {
        fuzz(config, self, options, stop)
    }

    fn replay(&self, config: &Config, names: &[String], stop: &AtomicBool) -> Result<Vec<Replayed>> {
        let store = Store::open(config, &self.name)?;
        let max = config.limits_of(self).max_input;
        let again = Again::new(config, self, stop)?;
        let mut all = Vec::new();
        for name in store.names(names)? {
            let input = store.find(self, max, &name)?;
            let run = again.run(&input)?.context("the system cannot pass this input to the program")?;
            let failure = again.oracle.judge(&run).map(|f| describe(self, f, &run, input.len(), true));
            all.push(Replayed { name, failure });
        }
        Ok(all)
    }

    fn minimize(&self, config: &Config, saved: &Saved, time: Duration, stop: &AtomicBool) -> Result<usize> {
        let store = Store::open(config, &self.name)?;
        let again = Again::new(config, self, stop)?;
        let fails = |input: &[u8]| Ok(again.run(input)?.and_then(|r| again.oracle.judge(&r)).as_ref() == Some(&saved.failure));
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

/// Runs single inputs, each in a new folder.
struct Again<'a> {
    runner: Runner<'a>,
    base: Base,
    oracle: Oracle,
}

impl<'a> Again<'a> {
    fn new(config: &Config, target: &'a Target, stop: &'a AtomicBool) -> Result<Again<'a>> {
        Ok(Again { runner: Runner::new(config, target, stop), base: Base::prepare(config, target)?, oracle: Oracle::new(target)? })
    }

    /// `None` when the system cannot pass the input on.
    fn run(&self, input: &[u8]) -> Result<Option<Run>> {
        match self.runner.run(self.base.copy()?.path(), input)? {
            Outcome::Ran(run) => Ok(Some(run)),
            Outcome::Refused(_) => Ok(None),
            Outcome::Stopped => bail!("stopped"),
        }
    }
}

/// One input to change further. Shared, so that a worker can read it without copying it.
struct Parent {
    data: Vec<u8>,
    name: String,
    ms: u64,
}

struct Ran {
    fine: bool,
    /// It looked like no run before it.
    new: bool,
    ms: u64,
}

#[derive(Default)]
struct State {
    parents: Vec<Arc<Parent>>,
    parent_bytes: usize,
    looks: HashSet<u64>,
    found: HashMap<String, Found>,
    tries: HashMap<String, u32>,
    summary: Summary,
    next_slot: Option<Instant>,
}

struct Shared<'a> {
    target: &'a Target,
    config: &'a Config,
    runner: Runner<'a>,
    oracle: Oracle,
    base: Base,
    store: Store,
    log: Mutex<BufWriter<File>>,
    state: Mutex<State>,
    /// Held for reading by ordinary runs, and for writing by one that has to be alone on the computer.
    alone: RwLock<()>,
    known: HashSet<String>,
    stop: &'a AtomicBool,
}

fn fuzz(config: &Config, target: &Target, options: &Options, stop: &AtomicBool) -> Result<Summary> {
    let store = Store::open(config, &target.name)?;
    let known = store.failures()?.into_iter().map(|f| f.id).collect();
    let shared = Shared {
        target,
        config,
        runner: Runner::new(config, target, stop),
        oracle: Oracle::new(target)?,
        base: Base::prepare(config, target)?,
        log: Mutex::new(store.log()?),
        store,
        state: Mutex::default(),
        alone: RwLock::new(()),
        known,
        stop,
    };
    let started = Instant::now();
    let deadline = started + options.time;
    shared.first_inputs(seeds(config, target)?, started + options.time / EARLIER, &mut Rng::new(options.seed))?;
    std::thread::scope(|s| -> Result<()> {
        let workers: Vec<_> = (0..options.jobs.max(1)).map(|n| (n, &shared)).map(|(n, shared)| s.spawn(move || shared.work(Rng::new(options.seed.wrapping_add(n as u64)), deadline))).collect();
        workers.into_iter().try_for_each(|w| w.join().expect("a worker does not panic"))
    })?;
    lock(&shared.log).flush()?;
    let state = shared.state.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut failures: Vec<Found> = state.found.into_values().collect();
    failures.sort_by(|a, b| a.saved.id.cmp(&b.saved.id));
    Ok(Summary { target: target.name.clone(), corpus: state.parents.len(), seconds: started.elapsed().as_secs_f64(), failures, ..state.summary })
}

/// The example inputs that the config names.
fn seeds(config: &Config, target: &Target) -> Result<Vec<Vec<u8>>> {
    let mut inputs = Vec::new();
    for pattern in &target.seeds {
        let paths = matching(&config.root, pattern)?;
        if paths.is_empty() {
            bail!("no file matches seeds {pattern:?}");
        }
        for p in paths {
        for p in matching(&config.root, pattern)? {
        for p in matching(&config.root, pattern).context("`seeds`")? {
            inputs.push(std::fs::read(&p).with_context(|| format!("cannot read {}", p.display()))?);
        }
    }
    Ok(inputs)
}

/// The files that a glob names, relative to `root` and sorted.
pub fn matching(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let glob = globset::GlobBuilder::new(pattern).literal_separator(true).build()?.compile_matcher();
    // Only what is below the part without wildcards, so that `seeds/*` does not read the whole repository.
    let fixed: PathBuf = Path::new(pattern).components().take_while(|c| !c.as_os_str().to_string_lossy().contains(['*', '?', '[', '{'])).collect();
    let start = root.join(fixed);
    if !start.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for entry in ignore::WalkBuilder::new(start).standard_filters(false).build() {
        let path = entry.with_context(|| format!("seeds {pattern:?}"))?.into_path();
/// The files that a glob of the config names, sorted. It is an error when there are none.
pub(super) fn matching(root: &Path, pattern: &str) -> Result<Vec<std::path::PathBuf>> {
    let glob = globset::GlobBuilder::new(pattern).literal_separator(true).build()?.compile_matcher();
    let mut paths = Vec::new();
    // Only what is below the part without wildcards, so that `seeds/*` does not read the whole repository.
    let fixed: std::path::PathBuf = Path::new(pattern).components().take_while(|c| !c.as_os_str().to_string_lossy().contains(['*', '?', '[', '{'])).collect();
    for entry in ignore::WalkBuilder::new(root.join(fixed)).standard_filters(false).build() {
        let path = entry.with_context(|| format!("files {pattern:?}"))?.into_path();
        if path.is_file() && path.strip_prefix(root).is_ok_and(|p| glob.is_match(p)) {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        bail!("no file matches {pattern:?}");
    }
    paths.sort();
    Ok(paths)
}

impl Shared<'_> {
    /// Runs the examples as they are, and then what earlier runs kept, until `enough`.
    fn first_inputs(&self, mut examples: Vec<Vec<u8>>, enough: Instant, rng: &mut Rng) -> Result<()> {
        let max = self.config.limits_of(self.target).max_input;
        if let Some(long) = examples.iter().find(|i| i.len() > max) {
            bail!("an example input has {} bytes, and `max_input` is {max}", long.len());
        }
        // Something to change when there are no examples.
        examples.push(Vec::new());
        let mut copy = self.base.copy()?;
        let mut seen = HashSet::new();
        for input in examples {
            if !seen.insert(hash(&input)) || self.stop.load(Ordering::SeqCst) {
                continue;
            }
            self.store.keep(&input)?;
            // One that already fails is not worth changing: most of what comes from it would fail the same way.
            if self.run(&mut copy, &input, None)?.is_some_and(|r| r.fine) {
                self.add_parent(input, 0)?;
            }
        }
        // In random order, so that every one gets its turn over several runs.
        let mut earlier = self.store.corpus()?;
        while !earlier.is_empty() && Instant::now() < enough && !self.stop.load(Ordering::SeqCst) {
            let path = earlier.swap_remove(rng.below(earlier.len()));
            let input = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            if input.len() > max || !seen.insert(hash(&input)) {
                continue;
            }
            if let Some(Ran { fine: true, ms, .. }) = self.run(&mut copy, &input, None)? {
                self.add_parent(input, ms)?;
            }
        }
        if lock(&self.state).parents.is_empty() {
            self.add_parent(Vec::new(), 0)?;
        }
        Ok(())
    }

    fn work(&self, mut rng: Rng, deadline: Instant) -> Result<()> {
        let max_len = self.config.limits_of(self.target).max_input;
        let mut copy = self.base.copy()?;
        while Instant::now() < deadline && !self.stop.load(Ordering::SeqCst) {
            let (parent, other) = self.choose(&mut rng);
            let seed = rng.number();
            let input = mutate(&Sources { parent: &parent.data, other: &other.data, dictionary: &self.target.dictionary, max_len }, seed);
            let recipe = Recipe { parent: parent.name.clone(), other: other.name.clone(), seed };
            // Many programs look the same whatever they are given. Keeping an ordinary input now and then lets the
            // inputs move away from the examples all the same.
            let drift = input.len() <= SMALL && rng.below(DRIFT) == 0;
            if let Some(Ran { fine: true, new, ms }) = self.run(&mut copy, &input, Some(recipe))? {
                if new || drift {
                    self.add_parent(input, ms)?;
                }
            }
        }
        Ok(())
    }

    fn choose(&self, rng: &mut Rng) -> (Arc<Parent>, Arc<Parent>) {
        let state = lock(&self.state);
        let any = |rng: &mut Rng| state.parents[rng.below(state.parents.len())].clone();
        let mut parent = any(rng);
        // Usually the faster of two, which gives more runs in the same time. Now and then the slowest of a few: a slow
        // input can be on its way to a hang.
        let climb = rng.below(8) == 0;
        for _ in 0..if climb { 3 } else { 1 } {
            let rival = any(rng);
            if rival.ms != parent.ms && (rival.ms > parent.ms) == climb {
                parent = rival;
            }
        }
        (parent, any(rng))
    }

    fn add_parent(&self, data: Vec<u8>, ms: u64) -> Result<()> {
        {
            let mut state = lock(&self.state);
            if state.parents.len() >= MAX_CORPUS || state.parent_bytes + data.len() > MAX_CORPUS_BYTES {
                return Ok(());
            }
            state.parent_bytes += data.len();
        }
        let name = self.store.keep(&data)?;
        lock(&self.state).parents.push(Arc::new(Parent { data, name, ms }));
        Ok(())
    }

    /// Runs one input. `None` when it did not run.
    fn run(&self, copy: &mut Copy, input: &[u8], recipe: Option<Recipe>) -> Result<Option<Ran>> {
        self.wait_for_slot();
        if self.target.fresh {
            *copy = self.base.copy()?;
        }
        let outcome = {
            let _with_others = self.alone.read().unwrap_or_else(|e| e.into_inner());
            self.runner.run(copy.path(), input)?
        };
        let mut entry = Entry { input: hash(input), recipe, size: input.len(), result: "refused".into(), ms: 0 };
        let run = match outcome {
            Outcome::Ran(run) => run,
            Outcome::Refused(_) => {
                lock(&self.state).summary.refused += 1;
                self.note(&entry)?;
                return Ok(None);
            }
            Outcome::Stopped => return Ok(None),
        };
        let failure = self.oracle.judge(&run);
        entry.ms = run.took.as_millis() as u64;
        entry.result = failure.as_ref().map_or("ok".into(), id_of);
        self.note(&entry)?;
        let new = {
            let mut state = lock(&self.state);
            state.summary.runs += 1;
            state.looks.insert(Oracle::look(&run))
        };
        let fine = failure.is_none();
        if let Some(failure) = failure {
            self.failed(failure, run, input)?;
            // It may have been stopped half way through changing its folder.
            *copy = self.base.copy()?;
        }
        Ok(Some(Ran { fine, new, ms: entry.ms }))
    }

    fn note(&self, entry: &Entry) -> Result<()> {
        let mut log = lock(&self.log);
        serde_json::to_writer(&mut *log, entry)?;
        log.write_all(b"\n")?;
        Ok(())
    }

    fn failed(&self, failure: Failure, run: Run, input: &[u8]) -> Result<()> {
        let id = id_of(&failure);
        {
            let mut state = lock(&self.state);
            if let Some(found) = state.found.get_mut(&id) {
                found.times += 1;
                return Ok(());
            }
            let tries = state.tries.entry(id.clone()).or_default();
            if *tries >= TRIES {
                return Ok(());
            }
            *tries += 1;
        }
        // Alone, because a busy computer makes a slow run look like a hang.
        let _alone = self.alone.write().unwrap_or_else(|e| e.into_inner());
        if lock(&self.state).found.contains_key(&id) {
            return Ok(());
        }
        let copy = self.base.copy()?;
        let (repeats, run) = match self.runner.run(copy.path(), input)? {
            Outcome::Ran(second) if self.oracle.judge(&second).as_ref() == Some(&failure) => (true, second),
            Outcome::Stopped | Outcome::Ran(_) | Outcome::Refused(_) => (false, run),
        };
        // A crash is a crash, even once.
        let depends_on_load = matches!(failure.kind, crate::oracle::Kind::Hang | crate::oracle::Kind::Memory);
        if !repeats && depends_on_load {
            lock(&self.state).summary.unconfirmed += 1;
            return Ok(());
        }
        let saved = describe(self.target, failure, &run, input.len(), repeats);
        let new = !self.known.contains(&id);
        if new {
            self.store.save(&saved, input)?;
        }
        lock(&self.state).found.insert(id, Found { saved, times: 1, new });
        Ok(())
    }

    fn wait_for_slot(&self) {
        let gap = Duration::from_secs_f64(1.0 / f64::from(self.config.limits_of(self.target).runs_per_second));
        let wait = {
            let mut state = lock(&self.state);
            let now = Instant::now();
            let slot = state.next_slot.map_or(now, |s| s.max(now));
            state.next_slot = Some(slot + gap);
            slot - now
        };
        std::thread::sleep(wait);
    }
}

fn describe(target: &Target, failure: Failure, run: &Run, size: usize, repeats: bool) -> Saved {
    let id = id_of(&failure);
    let output = if run.stderr.iter().all(u8::is_ascii_whitespace) { &run.stdout } else { &run.stderr };
    let output = String::from_utf8_lossy(output);
    let skip = output.chars().count().saturating_sub(2000);
    Saved {
        replay: format!("trimfuzz replay {} {id}", target.name),
        id,
        target: target.name.clone(),
        failure,
        repeats,
        size,
        ms: run.took.as_millis() as u64,
        output: output.chars().skip(skip).collect(),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
