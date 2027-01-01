//! `trimtest record`: baseline the tree, optionally measuring what each test executes.

use anyhow::{bail, Context, Result};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use trimtest_core::config::Config;
use trimtest_core::map::RecEntry;
use trimtest_core::select::{full_selection, scan, Tier};
use trimtest_core::select::{function_globs, is_stopped, stop_globs};
use trimtest_core::CoverageRun;
use trimtest_core::{Adapter, Map};

use super::run::{run_selection, FlakyOpts, RunOpts};
use super::shared::{compute, excluded_names, excluded_note, limit, print_selection, run_process, write_std, Outcome};
use crate::{Level, Scope};

/// The flags of `trimtest record`.
pub(crate) struct RecordOpts {
    pub(crate) run_first: bool,
    pub(crate) coverage: bool,
    pub(crate) lenient: bool,
    pub(crate) remeasure: bool,
    pub(crate) update_if_green: bool,
    pub(crate) timeout: Option<u64>,
    pub(crate) jobs: usize,
}

pub(crate) fn record(root: &Path, o: RecordOpts, level: Level) -> Result<()> {
    let RecordOpts { run_first, coverage, lenient, remeasure, update_if_green, timeout, jobs } = o;
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    if adapters.is_empty() {
        bail!("no supported test project found under {}{}", root.display(), excluded_note(&excluded_names(root, &cfg)));
    }
    let old = Map::load(root)?;
    let timeout = limit(timeout.or(cfg.timeout));
    let mut run_first = run_first;
    if update_if_green {
        if old.is_some() {
            // Only the affected tests need to pass for the new baseline to be trustworthy.
            let c = compute(root, None, false, Tier::Auto, &Scope::default())?;
            print_selection(&c.sel, &c.untracked, level);
            let code = run_selection(&RunOpts {
                root,
                adapters: &c.adapters,
                sel: &c.sel,
                dry_run: false,
                base_id: &c.base_id,
                level,
                timeout,
                total: limit(cfg.total_timeout),
                flaky: &FlakyOpts::default(),
                jobs: 1,
                junit: None,
                not_sound: None,
            })?;
            if code != 0 {
                bail!("the affected tests did not all pass (exit {code}); baseline not updated");
            }
        } else {
            run_first = true; // nothing recorded yet: a full green run is the baseline
        }
    }
    let sc = scan(root, &adapters, &cfg, old.as_ref())?;
    // `--coverage` runs every test (under measurement), so a separate full run would be redundant.
    if run_first && !coverage {
        let sel = full_selection(&sc, &adapters, "recording baseline");
        let code = run_selection(&RunOpts {
            root,
            adapters: &adapters,
            sel: &sel,
            dry_run: false,
            base_id: "",
            level,
            timeout,
            total: limit(cfg.total_timeout),
            flaky: &FlakyOpts::default(),
            jobs: 1,
            junit: None,
            not_sound: None,
        })?;
        if code != 0 {
            bail!("tests failed; baseline not recorded");
        }
    }
    // Recordings stay valid while the test file and every file it executed are unchanged (same
    // inputs, same execution), so re-baselining only re-measures what changed.
    // Progress from an interrupted `record --coverage` counts too (same validity rule).
    let progress: Option<Progress> = std::fs::read_to_string(Map::dir(root).join("rec-progress.json")).ok().and_then(|t| serde_json::from_str(&t).ok());
    let mut reused: Recorded = Default::default();
    if !remeasure {
        if let Some(o) = old.as_ref() {
            // Provably renamed or moved files keep their recordings under the new path.
            let moved = trimtest_core::rename::Renames::detect(o, &sc, &adapters).apply(o);
            let o = moved.as_ref().unwrap_or(o);
            merge_recorded(&mut reused, reuse_recordings(&|f, fp| o.has_state(f, Some(fp)), &o.snap, &o.rec, &adapters, &sc, &cfg));
        }
        if let Some(p) = &progress {
            merge_recorded(&mut reused, reuse_recordings(&|f, fp| p.snap.get(f) == Some(fp), &p.snap, &p.rec, &adapters, &sc, &cfg));
        }
    }
    let kept: usize = reused.values().map(|m| m.len()).sum();
    let rec = if coverage {
        // Save every finished measurement as we go: a long run (minutes per suite) that is
        // interrupted or fails resumes instead of starting over. The baseline map itself is only
        // replaced when everything succeeded.
        let mut checkpoint = |r: &Recorded| {
            let p = Progress { snap: sc.snap.clone(), rec: r.clone() };
            if let Ok(json) = serde_json::to_string(&p) {
                let _ = trimtest_core::map::write_atomic(&Map::dir(root).join("rec-progress.json"), json.as_bytes());
            }
        };
        let rec = record_coverage(root, &adapters, &sc, lenient, timeout, jobs, reused, &mut checkpoint);
        // Before the baseline is scanned, and whether or not every measurement worked.
        if let Ok(after) = scan(root, &adapters, &cfg, old.as_ref()) {
            remove_new_profiles(root, &sc.snap, &after.snap);
        }
        rec?
    } else {
        reused
    };
    let _ = std::fs::remove_file(Map::dir(root).join("rec-progress.json"));
    // Running tests can create files (Cargo.lock, caches); baseline the tree as it is now so those
    // do not look like changes on the next `select`.
    let ran = run_first || coverage;
    let before = ran.then(|| sc.to_map(&adapters));
    let sc = if ran { scan(root, &adapters, &cfg, old.as_ref())? } else { sc };
    let mut map = sc.to_map(&adapters);
    if let Some(before) = before {
        keep_rewritten_files(root, &before, &mut map);
    }
    map.rec = rec;
    map.save(root)?;
    let tests: usize = sc.graphs.iter().map(|g| g.values().filter(|e| e.ex.is_test).count()).sum();
    let measured: usize = map.rec.values().map(|m| m.len()).sum();
    println!("recorded baseline: {} files, {} test units across {} project(s); {} measured ({} kept from the previous recording)", map.snap.len(), tests, adapters.len(), measured, kept);
    Ok(())
}

/// Tests can rewrite files git tracks (screenshots, golden files). The tree the author had is the baseline for those,
/// and what was measured: with only the rewritten content in it, putting the files back would look like a change (#133).
/// A run that rewrites them every time must not look like one either, so the state after it counts as well.
fn keep_rewritten_files(root: &Path, before: &Map, map: &mut Map) {
    // Rewritten in comments or layout only: neither text is the one to compare with.
    map.text.retain(|f, h| before.text.get(f).is_none_or(|b| b == h));
    let differs: Vec<&String> = before.snap.iter().filter(|(f, fp)| map.snap.get(*f) != Some(*fp)).map(|(f, _)| f).collect();
    if differs.is_empty() {
        return;
    }
    let tracked = git_tracked(root);
    let rewritten: Vec<&String> = differs.into_iter().filter(|f| tracked.contains(f.as_str())).collect();
    for f in &rewritten {
        let after = map.snap.insert((*f).clone(), before.snap[*f].clone());
        map.rewritten.insert((*f).clone(), after);
        for (adapter, files) in &before.cache {
            if let (Some(e), Some(now)) = (files.get(*f), map.cache.get_mut(adapter)) {
                now.insert((*f).clone(), e.clone());
            }
        }
    }
    if !rewritten.is_empty() {
        let shown: Vec<&str> = rewritten.iter().take(5).map(|f| f.as_str()).collect();
        let more = if rewritten.len() > shown.len() { format!(" and {} more", rewritten.len() - shown.len()) } else { String::new() };
        eprintln!(
            "trimtest: warning: {} file(s) that git tracks changed while the tests ran: {}{more}. They count as unchanged as they are now and as they were before",
            rewritten.len(),
            shown.join(", ")
        );
    }
}

/// The files git tracks under `root`, relative to it; empty without git.
fn git_tracked(root: &Path) -> std::collections::BTreeSet<String> {
    let out = std::process::Command::new("git").args(["ls-files", "-z"]).current_dir(root).output();
    let out = out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    out.split('\0').filter(|f| !f.is_empty()).map(String::from).collect()
}

/// A program that a test starts without `LLVM_PROFILE_FILE` (a cleared environment) writes `default.profraw` into its
/// working directory, which the next selection would see as a change no test reaches (#139). Remove the profiles that
/// appeared while recording: those in the tree now that were not in it before and that git does not track.
fn remove_new_profiles(root: &Path, before: &std::collections::BTreeMap<String, String>, after: &std::collections::BTreeMap<String, String>) {
    let new: Vec<&String> = after.keys().filter(|f| f.ends_with(".profraw") && !before.contains_key(*f)).collect();
    if new.is_empty() {
        return;
    }
    // A tracked profile can be absent beforehand (deleted in the working tree) and is still the user's.
    let tracked = git_tracked(root);
    for f in new.into_iter().filter(|f| !tracked.contains(f.as_str())) {
        if let Err(e) = std::fs::remove_file(root.join(f)) {
            eprintln!("trimtest: warning: could not remove the coverage profile {f}: {e}");
        }
    }
}

pub(crate) type Recorded = std::collections::BTreeMap<String, std::collections::BTreeMap<String, RecEntry>>;

/// Run each test unit alone under its ecosystem's coverage tooling and keep the executed files.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Progress {
    pub(crate) snap: std::collections::BTreeMap<String, String>,
    pub(crate) rec: Recorded,
}

pub(crate) fn merge_recorded(into: &mut Recorded, from: Recorded) {
    for (adapter, tests) in from {
        into.entry(adapter).or_default().extend(tests);
    }
}

/// Recordings from an earlier snapshot (`rec`; `measured_with` knows its
/// files) that are still valid for the current tree:
/// the test file and every file it executed are unchanged. `snap` lists the files there were then.
pub(crate) fn reuse_recordings(
    measured_with: &dyn Fn(&str, &String) -> bool,
    snap: &std::collections::BTreeMap<String, String>,
    rec: &Recorded,
    adapters: &[Box<dyn Adapter>],
    sc: &trimtest_core::select::Scan,
    cfg: &Config,
) -> Recorded {
    let mut out: Recorded = Default::default();
    let differ = |a: &std::collections::BTreeMap<String, String>, b: &std::collections::BTreeMap<String, String>| a.keys().filter(|f| !b.contains_key(*f)).cloned().collect::<Vec<_>>();
    let (new, gone) = (differ(&sc.snap, snap), differ(snap, &sc.snap));
    let same = new.is_empty() && gone.is_empty() && sc.snap.iter().all(|(f, fp)| measured_with(f, fp));
    // What a test that lists folders, or looks for files, would see now.
    let sees_same = |t: &trimtest_core::map::Traced| {
        (t.every.is_none() || same) && t.turned_link(&sc.root).is_none() && !new.iter().any(|f| t.notices(f, true, snap).is_some()) && !gone.iter().any(|f| t.notices(f, false, &sc.snap).is_some())
    };
    for (a, graph) in adapters.iter().zip(&sc.graphs) {
        let Some(recs) = rec.get(&a.name()) else { continue };
        let tool = a.tool_version(&sc.root);
        for (test, e) in recs {
            let unchanged_test = graph.get(test).map(|g| g.ex.is_test && g.fp == e.fp).unwrap_or(false) && e.made_with(a.as_ref(), &tool);
            let unchanged_deps = e.files.iter().all(|f| sc.snap.get(f).is_some_and(|fp| measured_with(f, fp)));
            // A narrow recording made before this check cannot be trusted for a test that reaches spawning code.
            let finds_now = graph.get(test).is_some_and(|g| g.edges.iter().any(|d| d == trimtest_core::adapter::ANY_SPEC));
            let checked = e.checked_for(a.as_ref()) || !graph.get(test).is_some_and(|g| g.edges.iter().any(|d| d == trimtest_core::adapter::ANY_SPEC || d == trimtest_core::adapter::ANY_UNBUILT_SPEC));
            let same_stop = e.stop_at == stop_globs(cfg, &a.name()) && e.by_function == function_globs(cfg, &a.name());
            if unchanged_test && unchanged_deps && e.traced.as_ref().is_none_or(sees_same) && checked && same_stop && !(e.unbuilt && finds_now) {
                out.entry(a.name()).or_default().insert(test.clone(), e.clone());
            }
        }
    }
    out
}

/// What came of measuring one test unit.
enum Measured {
    Recorded(Box<RecEntry>),
    /// The unit failed when run alone.
    Failed,
    /// It ran, but there is no measurement to trust.
    Nothing,
    /// Nothing here can be measured.
    Unsupported,
}

/// What tells that a file elsewhere was installed from one here.
#[derive(Default)]
struct Copied {
    by_size: std::collections::HashMap<u64, Vec<String>>,
    /// Names under which a file here may be installed as a program: `tool` for `tool.sh` and `tool.in`, too.
    scripts: std::collections::HashMap<String, String>,
}

impl Copied {
    fn new(sc: &trimtest_core::select::Scan, a: &dyn Adapter) -> Copied {
        let mut out = Copied::default();
        // Only these measurements see such files.
        if a.name() != "shell" {
            return out;
        }
        for f in sc.snap.keys() {
            if let Ok(m) = std::fs::metadata(sc.root.join(f)) {
                out.by_size.entry(m.len()).or_default().push(f.clone());
            }
            let name = f.rsplit('/').next().unwrap_or(f);
            out.scripts.entry(name.to_string()).or_insert_with(|| f.clone());
            if let Some((stem, "sh" | "bash" | "zsh" | "ksh" | "in" | "py" | "pl" | "rb" | "js")) = name.rsplit_once('.') {
                out.scripts.entry(stem.to_string()).or_insert_with(|| f.clone());
            }
        }
        out
    }
}

fn is_script(path: &Path) -> bool {
    use std::io::Read;
    let mut start = [0u8; 2];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut start)).is_ok() && &start == b"#!"
}

/// Measures the test units of one adapter.
struct Measurer<'a> {
    root: &'a Path,
    adapter: &'a dyn Adapter,
    graph: &'a std::collections::BTreeMap<String, trimtest_core::map::CacheEntry>,
    sc: &'a trimtest_core::select::Scan,
    timeout: Option<std::time::Duration>,
    scratch_root: &'a Path,
    tool: String,
    stop: &'a [String],
    by_function: &'a [String],
    copied: Copied,
    /// Files that the settings leave out.
    ignore: &'a [String],
    /// How many units the adapter has.
    of: usize,
    /// Hold each unit's output until it is done, because others run at the same time.
    held: bool,
}

impl Measurer<'_> {
    /// Run unit number `i` alone under coverage and work out what it depends on.
    fn measure(&self, i: usize, test: &String, entry: &trimtest_core::map::CacheEntry) -> Result<Measured> {
        let Measurer { root, graph, sc, timeout, scratch_root, stop, by_function, held, .. } = *self;
        let a = self.adapter;
        let stopped = |f: &str| is_stopped(stop, f) && !graph.get(f).is_some_and(|e| e.ex.is_test);
        let scratch = scratch_root.join(format!("{}-{}", a.name().replace(['/', '\\', '@', ':', '*', '?', '"', '<', '>', '|'], "_"), i));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch)?;
        // A unit with nothing to measure (doctest-only file, unsupported runner) keeps the static graph;
        // the others of this adapter are still measured.
        let Some(mut run) = a.coverage(test, root, &scratch) else { return Ok(Measured::Unsupported) };
        let title = format!("[{}/{}] {} {}", i + 1, self.of, a.name(), test);
        if !held {
            println!("{title}");
        }
        // Several at once: each one's output waits in a file until it is done, so that it stays in one piece.
        let output = scratch.with_extension("log");
        let _ = std::fs::remove_file(&output);
        let started = std::time::Instant::now();
        let measure = |run: &CoverageRun| -> Result<(bool, bool)> {
            (run.before)();
            for (cmd, env) in &run.steps {
                let dir = root.join(&cmd.cwd);
                let mut process = trimtest_core::proc::command(&cmd.argv, &dir);
                process.envs(env.iter().map(|(k, v)| (k, v)));
                if held {
                    let log = std::fs::OpenOptions::new().create(true).append(true).open(&output)?;
                    process.stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log);
                }
                let outcome = run_process(&mut process, timeout).with_context(|| format!("failed to start `{}` (is it installed?)", cmd.argv[0]))?;
                match outcome {
                    Outcome::Passed => {}
                    Outcome::Failed => return Ok((false, false)),
                    Outcome::TimedOut => return Ok((true, true)),
                }
            }
            Ok((true, false))
        };
        let (mut ok, mut timed_out) = measure(&run)?;
        if !ok {
            if let Some(other) = a.coverage_fallback(test, root, &scratch) {
                run = other;
                (ok, timed_out) = measure(&run)?;
            }
        }
        let dur_ms = started.elapsed().as_millis() as u64;
        if held {
            let said = std::fs::read(&output).unwrap_or_default();
            write_std(false, &[format!("{title}\n").as_bytes(), &said].concat());
        }
        if timed_out {
            // Not a success and not a failure of the test: there is no measurement, so the static graph
            // (which selects at least as much) keeps covering it.
            eprintln!(
                "trimtest: measuring {test} ran longer than {}s and was killed (with everything it started); it is not recorded and keeps using the static graph",
                timeout.map(|t| t.as_secs()).unwrap_or(0)
            );
            return Ok(Measured::Nothing);
        }
        if !ok {
            return Ok(Measured::Failed);
        }
        let incomplete = |e: &anyhow::Error| e.is::<trimtest_adapters::IncompleteCoverage>();
        let mut parsed = (run.parse)();
        if parsed.as_ref().is_err_and(incomplete) && measure(&run)? == (true, false) {
            parsed = (run.parse)();
        }
        // Still incomplete (or the second run did not pass): a partial report would record too few files.
        if let Some(e) = parsed.as_ref().err().filter(|e| incomplete(e)) {
            eprintln!("trimtest: warning: measuring {test}: {e}; it is not recorded and keeps using the static graph");
            return Ok(Measured::Nothing);
        }
        if let Some(e) = parsed.as_ref().err().filter(|e| e.is::<trimtest_adapters::NotMeasured>()) {
            eprintln!("trimtest: warning: {test} could not be measured: {e}; it is not recorded and keeps using the static graph");
            return Ok(Measured::Nothing);
        }
        let mut covered = parsed.with_context(|| format!("reading coverage for {test}"))?;
        if let Some(seen) = covered.accesses.take() {
            return Ok(self.record_accesses(test, entry, seen, dur_ms));
        }
        let measured = covered.files.clone();
        let mut checked: Vec<String> = Vec::new();
        let mut files = covered.files;
        // Opaque files (constants, inline code, test helpers) can't be proven by coverage, so
        // keep the ones the test statically depends on. A measurement that can only add to the
        // static graph (browser coverage) keeps all of them.
        if covered.unmapped {
            println!("  {test} ran code that coverage cannot trace; recording it as depending on every project file");
            files = graph.keys().cloned().collect();
            covered.lines.clear();
            covered.funcs.clear();
        } else if !covered.opaque.is_empty() || (covered.extends_static && !files.is_empty()) {
            let mut seen: std::collections::BTreeSet<&str> = Default::default();
            let mut stack: Vec<&str> = vec![test.as_str()];
            let mut any_source_done = false;
            while let Some(n) = stack.pop() {
                // As in selection: nothing is followed out of a `stop_at` file, and only a test's own computed
                // import leads into one.
                if let Some(e) = graph.get(n).filter(|_| !stopped(n)) {
                    let computed = n == test.as_str() && e.ex.imports.iter().any(|s| s == trimtest_core::adapter::ANY_SPEC);
                    for d in &e.edges {
                        // The broad marker reaches every file, as the explicit edges to each file used to.
                        let unbuilt = d == trimtest_core::adapter::ANY_UNBUILT_SPEC;
                        if unbuilt || d == trimtest_core::adapter::ANY_SPEC {
                            for f in graph.keys().filter(|f| !unbuilt || !a.runs_only_when_built(f)) {
                                if seen.insert(f.as_str()) {
                                    stack.push(f.as_str());
                                }
                            }
                        } else if d == trimtest_core::adapter::ANY_SOURCE_SPEC {
                            // A computed load: an edge to every non-test file but this one. Past the test itself
                            // the same files every time, so they are listed once.
                            if computed || !std::mem::replace(&mut any_source_done, true) {
                                for (f, _) in graph.iter().filter(|(f, g)| !g.ex.is_test && f.as_str() != n) {
                                    if (computed || !stopped(f)) && seen.insert(f.as_str()) {
                                        stack.push(f.as_str());
                                    }
                                }
                            }
                        } else if (computed || !stopped(d)) && seen.insert(d.as_str()) {
                            stack.push(d.as_str());
                        }
                    }
                }
            }
            let keep_all = covered.extends_static;
            files.extend(seen.into_iter().filter(|f| keep_all || covered.opaque.contains(*f)).map(String::from));
            checked = files.iter().filter(|f| covered.checked.contains(*f) && !measured.contains(*f)).cloned().collect();
        }
        // What the test's own process loaded, file by file. Beyond a `stop_at` file only `by_function` ones count:
        // the owner cut the others off.
        if let Some(loaded) = &covered.loaded {
            files.extend(loaded.iter().filter(|f| graph.contains_key(*f) && (!stopped(f) || is_stopped(by_function, f))).cloned());
        }
        // Function-level: which function bodies ran, using this snapshot's unit line ranges.
        let mut exec: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for (f, lines) in &covered.lines {
            if let Some(units) = graph.get(f).and_then(|g| g.units.as_ref()) {
                exec.insert(f.clone(), trimtest_core::executed_units(units, lines));
            }
        }
        // JS: no line data, but function names tell which units ran.
        for (f, names) in &covered.funcs {
            if let Some(units) = graph.get(f).and_then(|g| g.units.as_ref()) {
                if let Some(keys) = trimtest_core::executed_by_name(units, names) {
                    exec.insert(f.clone(), keys);
                }
            }
        }
        // A measurement that adds to the static graph does not see every process that runs the project's code (a
        // server the test talks to): function by function only where the owner said so. `ran` keeps the rest,
        // because it is complete for the test's own process.
        let mut ran = exec.clone();
        let (mut whole, mut unrun): (Vec<String>, Vec<String>) = Default::default();
        if covered.extends_static && !covered.funcs.is_empty() {
            exec.retain(|f, _| f != test && is_stopped(by_function, f) && !covered.unnamed.contains(f));
            if !exec.is_empty() {
                whole = files.iter().filter(|f| !exec.contains_key(*f)).cloned().collect();
                if let Some(loaded) = &covered.loaded {
                    let ran = |f: &String| loaded.contains(f) || measured.contains(f) || covered.unnamed.contains(f);
                    unrun = whole.iter().filter(|f| *f != test && !ran(f) && a.reads_only_when_run(f)).cloned().collect();
                }
            }
            if covered.loaded.is_none() {
                ran.clear();
            }
        }
        // Beside files known function by function, one that is never measured would look like one where nothing ran.
        if !exec.is_empty() && whole.is_empty() {
            whole = files.iter().filter(|f| covered.unmeasured.contains(*f)).cloned().collect();
        }
        let edge = |spec: &str| graph.get(test).is_some_and(|g| g.edges.iter().any(|d| d == spec));
        let unbuilt = edge(trimtest_core::adapter::ANY_UNBUILT_SPEC) && !edge(trimtest_core::adapter::ANY_SPEC);
        // Children are invisible to the measurement: a test that ran code which starts processes depends on
        // the whole project. Only what ran counts, not everything the test imports.
        let spawns = |f: &str| {
            let Some(src) = sc.sources.get(f) else { return false };
            let mut code = a.runnable_source(src);
            if let Some(units) = graph.get(f).and_then(|g| g.units.as_ref()) {
                if let Some(ran) = ran.get(f) {
                    code = trimtest_core::without_unexecuted(&code, units, ran);
                } else if let Some(idle) = covered.idle.get(f) {
                    let ran: Vec<String> = units.iter().map(|u| u.key.clone()).filter(|k| !idle.contains(k)).collect();
                    code = trimtest_core::without_unexecuted(&code, units, &ran);
                }
            }
            a.spawns_processes(&code)
        };
        let every_file = sc.sources.get(test).is_some_and(|src| a.spawns_processes(&a.runnable_source(src)))
            || files.iter().any(|f| !stopped(f) && covered.loaded.as_ref().is_none_or(|l| l.contains(f)) && spawns(f));
        if every_file {
            println!("  {test} starts other processes or bundles code; recording it as depending on every project file");
            // As in the static tier: what is only run from build output needs a test that looks for it.
            files.extend(graph.keys().filter(|f| !unbuilt || !a.runs_only_when_built(f)).cloned());
            exec.clear();
            whole.clear();
            unrun.clear();
            checked.clear();
        }
        if files.is_empty() {
            eprintln!("  warning: no executed files recorded for {test}; it keeps using the static graph");
            return Ok(Measured::Nothing);
        }
        if a.records_test_file() && !files.contains(test.as_str()) {
            eprintln!("  warning: the measurement of {test} does not include the test file itself (it did not run under coverage); it keeps using the static graph");
            return Ok(Measured::Nothing);
        }
        Ok(Measured::Recorded(Box::new(RecEntry {
            spawn_checked: true,
            bundles_checked: true,
            every_file: Some(every_file),
            unbuilt,
            fp: entry.fp.clone(),
            files: files.into_iter().collect(),
            exec,
            tool: self.tool.clone(),
            stop_at: stop.to_vec(),
            by_function: by_function.to_vec(),
            whole,
            unrun,
            checked,
            partial: covered.partial,
            dur: Some(dur_ms),
            traced: None,
        })))
    }

    /// The recording of a run whose every file access was seen.
    fn record_accesses(&self, test: &str, entry: &trimtest_core::map::CacheEntry, seen: trimtest_core::adapter::Accesses, dur_ms: u64) -> Measured {
        let known = |f: &String| self.sc.snap.contains_key(f);
        if !seen.files.contains(test) {
            eprintln!("  warning: the measurement of {test} does not include the test file itself; it keeps using the static graph");
            return Measured::Nothing;
        }
        let mut files: std::collections::BTreeSet<String> = seen.links.into_iter().filter(known).collect();
        let (mut every, mut absent) = (seen.every, seen.absent);
        // What Python made of a file here. It makes it anew when the file changes.
        let python = |f: &str| {
            let (dir, name) = f.split_once("__pycache__/")?;
            Some(format!("{dir}{}.py", name.strip_suffix(".pyc")?.split('.').next()?)).filter(known)
        };
        for f in seen.files {
            if known(&f) {
                files.insert(f);
            } else if let Some(source) = python(&f) {
                files.insert(source);
            } else if let Some((above, _)) = f.split_once("node_modules/") {
                // Installed packages: the files that decide which ones they are.
                let mut dir = above.trim_end_matches('/');
                loop {
                    // A package that is copied from a folder here changes without these files.
                    let manifest = std::fs::read_to_string(self.root.join(trimtest_core::adapter::join(dir, "package.json"))).unwrap_or_default();
                    if manifest.contains("\"file:") {
                        every.get_or_insert_with(|| format!("uses {f}, which may be a copy of a folder here"));
                    }
                    files.extend(
                        ["package.json", "package-lock.json", "npm-shrinkwrap.json", "yarn.lock", "pnpm-lock.yaml", "bun.lock", "bun.lockb"]
                            .iter()
                            .map(|n| trimtest_core::adapter::join(dir, n))
                            .filter(known),
                    );
                    if dir.is_empty() {
                        break;
                    }
                    dir = trimtest_core::adapter::parent(dir);
                }
            } else {
                if !self.ignore.iter().any(|g| trimtest_core::glob::matches(g, &f)) {
                    // Made before the test, by a build or an earlier run. It is not known from what.
                    every.get_or_insert_with(|| format!("uses {f}, which trimtest does not track"));
                }
                // To trimtest it is not there, until the settings say otherwise.
                absent.insert(f);
            }
        }
        for (path, run) in &seen.outside {
            // An installed copy: a change here reaches the test with the next installation.
            let size = std::fs::metadata(path).map_or(0, |m| m.len());
            let here = self.copied.by_size.get(&size).filter(|_| size > 0);
            let content = here.and_then(|_| std::fs::read(path).ok());
            let same: Vec<String> = here.into_iter().flatten().filter(|f| content.is_some() && std::fs::read(self.root.join(f)).ok() == content).cloned().collect();
            let from = path.file_name().and_then(|n| self.copied.scripts.get(n.to_str()?)).filter(|_| *run && same.is_empty() && is_script(path));
            if let Some(from) = from {
                every.get_or_insert_with(|| format!("runs {}, which may be made from {from}", path.display()));
            }
            files.extend(same);
        }
        // Links that an installation makes are covered by the files that say what to install.
        let in_sight = |l: &str| known(&l.to_string()) || self.sc.snap.range(format!("{l}/")..).next().is_some_and(|(f, _)| trimtest_core::adapter::under_root(l, f));
        let links = seen.targets.into_iter().filter(|(l, _)| !l.split('/').any(|p| p == "node_modules") && (in_sight(l) || !self.root.join(l).exists())).collect();
        if let Some(why) = &every {
            println!("  {test} {why}; it runs for every change");
        }
        let list = |s: std::collections::BTreeSet<String>| s.into_iter().collect::<Vec<_>>();
        Measured::Recorded(Box::new(RecEntry {
            fp: entry.fp.clone(),
            files: list(files),
            exec: Default::default(),
            spawn_checked: true,
            bundles_checked: true,
            unbuilt: false,
            every_file: None,
            tool: self.tool.clone(),
            stop_at: self.stop.to_vec(),
            by_function: self.by_function.to_vec(),
            whole: Vec::new(),
            unrun: Vec::new(),
            checked: Vec::new(),
            partial: false,
            dur: Some(dur_ms),
            traced: Some(trimtest_core::map::Traced { listed: list(seen.listed), folders: list(seen.folders), absent: list(absent), links, every }),
        }))
    }

    /// Measure `units`, `jobs` at a time, and hand each result to `done` as it comes in. The first error stops the rest.
    fn measure_all(&self, units: &[(usize, &String, &trimtest_core::map::CacheEntry)], jobs: usize, done: &mut dyn FnMut(&str, Measured)) -> Result<()> {
        if !self.held {
            for (i, test, entry) in units {
                done(test, self.measure(*i, test, entry)?);
            }
            return Ok(());
        }
        let next = AtomicUsize::new(0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            for _ in 0..jobs.min(units.len()) {
                let (tx, next) = (tx.clone(), &next);
                s.spawn(move || {
                    while let Some((i, test, entry)) = units.get(next.fetch_add(1, Ordering::SeqCst)) {
                        if tx.send((*test, self.measure(*i, test, entry))).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(tx);
            for (test, result) in &rx {
                match result {
                    Ok(m) => done(test, m),
                    Err(e) => {
                        next.store(units.len(), Ordering::SeqCst);
                        return Err(e);
                    }
                }
            }
            Ok(())
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_coverage(
    root: &Path,
    adapters: &[Box<dyn Adapter>],
    sc: &trimtest_core::select::Scan,
    lenient: bool,
    timeout: Option<std::time::Duration>,
    jobs: usize,
    reused: Recorded,
    checkpoint: &mut dyn FnMut(&Recorded),
) -> Result<Recorded> {
    let cfg = Config::load(root)?;
    let scratch_root = Map::dir(root).join("tmp");
    let mut out: Recorded = reused;
    let mut failed: Vec<String> = Vec::new();
    for (a, graph) in adapters.iter().zip(&sc.graphs) {
        let tests: Vec<(&String, &trimtest_core::map::CacheEntry)> = graph.iter().filter(|(_, e)| e.ex.is_test).collect();
        let mut supported = false;
        // Units run here.
        let mut ran_alone = 0usize;
        let mut units = Vec::new();
        for (i, (test, entry)) in tests.iter().enumerate() {
            if out.get(&a.name()).map(|m| m.contains_key(*test)).unwrap_or(false) {
                println!("[{}/{}] {} {} (recording still valid)", i + 1, tests.len(), a.name(), test);
                supported = true;
                continue;
            }
            units.push((i, *test, *entry));
        }
        let copied = Copied::new(sc, a.as_ref());
        let measurer = Measurer {
            root,
            adapter: a.as_ref(),
            graph,
            sc,
            timeout,
            scratch_root: &scratch_root,
            tool: a.tool_version(root),
            stop: stop_globs(&cfg, &a.name()),
            by_function: function_globs(&cfg, &a.name()),
            copied,
            ignore: &cfg.ignore,
            of: tests.len(),
            held: jobs > 1 && units.len() > 1 && a.measures_side_by_side(),
        };
        let mut failed_here: Vec<String> = Vec::new();
        measurer.measure_all(&units, jobs, &mut |test, measured| {
            supported |= !matches!(measured, Measured::Unsupported);
            ran_alone += usize::from(!matches!(measured, Measured::Unsupported));
            match measured {
                Measured::Recorded(entry) => {
                    out.entry(a.name()).or_default().insert(test.to_string(), *entry);
                    checkpoint(&out);
                }
                Measured::Failed => failed_here.push(test.to_string()),
                Measured::Nothing | Measured::Unsupported => {}
            }
        })?;
        failed_here.sort();
        let failed_alone = failed_here.len();
        failed.append(&mut failed_here);
        if !supported && !tests.is_empty() {
            println!("{}: none of these tests can be recorded here; using the static graph", a.name());
        }
        // `--lenient` is for the odd test that fails on its own. When every one does, and no earlier recording
        // of this runner is still valid, the runner itself does not start (a launcher the project refuses, a
        // missing tool): a baseline with nothing measured would look like a recording that does not help.
        let nothing_measured = out.get(&a.name()).is_none_or(|m| m.is_empty());
        if lenient && failed_alone > 0 && failed_alone == ran_alone && nothing_measured {
            let _ = std::fs::remove_dir_all(&scratch_root);
            bail!(
                "{}: all {} test unit(s) failed when run alone, so nothing was measured and the baseline is not recorded.\n\
                 The runner probably cannot start: read its output above, and check the command with `trimtest run --dry-run --full` \
                 (`[runner]` in trimtest.toml sets the launcher). --lenient only skips single tests that fail on their own.",
                a.name(),
                failed_alone
            );
        }
    }
    let _ = std::fs::remove_dir_all(&scratch_root);
    if !failed.is_empty() {
        if lenient {
            eprintln!("warning: {} test unit(s) failed when run alone (order-dependent or broken); they are not measured and use the static graph: {}", failed.len(), failed.join(", "));
        } else {
            bail!(
                "{} test unit(s) failed under measurement, baseline not recorded: {}\n(if they pass in the full suite they probably depend on test order; rerun with --lenient to skip measuring them)",
                failed.len(),
                failed.join(", ")
            );
        }
    }
    Ok(out)
}
