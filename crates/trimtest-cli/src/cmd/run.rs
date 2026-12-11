//! `trimtest run`: select, then run the affected tests with each project's native runner.

use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};
use trimtest_core::adapter::join;
use trimtest_core::config::Config;
use trimtest_core::history::{History, Observed, MAX_ENTRIES};
use trimtest_core::junit::{self, Case, Status, Suite};
use trimtest_core::map::{load_failed, save_failed, Map};
use trimtest_core::result_cache::{unit_key, Results};
use trimtest_core::select::{Scan, Tier};
use trimtest_core::{hash_str, Adapter, Selection};

use super::shared::{compute, exec, limit, nothing_to_run, print_selection, run_shape, write_last, Computed, LastCtx, Log, Outcome, Ran};
use crate::{Level, Scope, TierArg};

/// The flags of `trimtest run`.
pub(crate) struct RunCmdOpts {
    pub(crate) base: Option<String>,
    pub(crate) full: bool,
    pub(crate) dry_run: bool,
    pub(crate) timeout: Option<u64>,
    pub(crate) total_timeout: Option<u64>,
    pub(crate) tier: TierArg,
    pub(crate) scope: Scope,
    pub(crate) retries: Option<u32>,
    pub(crate) jobs: usize,
    pub(crate) junit: Option<PathBuf>,
    /// `--reuse-results`: skip units that already passed under the same inputs (also `[cache] reuse_results`).
    pub(crate) reuse_results: bool,
}

/// Result reuse for one run: the cache, the key of every unit that could be keyed, and the units skipped because
/// they already passed under their key.
struct Reuse {
    store: Results,
    keys: BTreeMap<(String, String), String>,
    /// (adapter, test, commit it passed at)
    skipped: Vec<(String, String, String)>,
}

/// Which units `run` may skip. `None` when reuse does not apply to this run at all: no recording the selection used
/// as its baseline, or a baseline that is not the recorded commit.
fn plan_reuse(root: &Path, adapters: &[Box<dyn Adapter>], sel: &Selection, base_id: &str, scan: &Scan, names: &[String], map: Option<&Map>) -> Option<Reuse> {
    let map = map?;
    if map.commit != base_id || map.ignored_truncated || scan.ignored_truncated {
        return None;
    }
    // Files trimtest does not track could be anything a test runs: any change to them changes every key.
    let ignored = hash_str(&serde_json::to_string(&scan.ignored).ok()?);
    let mut reuse = Reuse { store: Results::load(root), keys: BTreeMap::new(), skipped: Vec::new() };
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        if s.full.is_some() {
            continue;
        }
        let name = a.name();
        let (Some(gi), Some(recs)) = (names.iter().position(|n| *n == name), map.rec.get(&name)) else { continue };
        let Some(graph) = scan.graphs.get(gi) else { continue };
        let cur_tool = a.tool_version(root);
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        let missing = a.unrunnable(&tests);
        for t in &s.selected {
            if missing.contains(&t.test) {
                continue;
            }
            let Some(rec) = recs.get(&t.test) else { continue };
            let commands: Vec<String> = a.run_commands(std::slice::from_ref(&t.test), false).iter().map(|c| format!("{} | {}", c.cwd, c.argv.join(" "))).collect();
            let env = format!("{name}\n{}\n{ignored}", commands.join("\n"));
            let Some(key) = unit_key(&scan.snap, graph, &t.test, rec, &cur_tool, &env) else { continue };
            // A unit that failed last run is always run, whatever the cache says.
            if t.rank != 0 {
                if let Some(p) = reuse.store.get(&key) {
                    reuse.skipped.push((name.clone(), t.test.clone(), p.commit.clone()));
                }
            }
            reuse.keys.insert((name.clone(), t.test.clone()), key);
        }
    }
    Some(reuse)
}

/// Store this run's outcomes: passes are remembered, anything that failed (or could not be confirmed) is forgotten.
fn remember(root: &Path, mut reuse: Reuse, tally: &Tally, commit: &str) {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    for (adapter, test, passed_at) in &reuse.skipped {
        if let Some(key) = reuse.keys.get(&(adapter.clone(), test.clone())).cloned() {
            reuse.store.remember(&key, test, passed_at, now);
        }
    }
    for (adapter, test) in &tally.passed {
        if let Some(key) = reuse.keys.get(&(adapter.clone(), test.clone())).cloned() {
            reuse.store.remember(&key, test, commit, now);
        }
    }
    for (adapter, test) in &tally.failed {
        if let Some(key) = reuse.keys.get(&(adapter.clone(), test.clone())) {
            reuse.store.forget(key);
        }
    }
    if let Err(e) = reuse.store.save(root) {
        eprintln!("trimtest: warning: could not save the result cache ({e:#}); nothing new will be reused");
    }
}

/// What `run_selection_tally` observed: the exit code and, per (adapter, test), whether it was confirmed to pass or
/// may have failed. A unit that ran with a failure, or that ran nothing, is never listed as passed.
pub(crate) struct Tally {
    pub(crate) code: i32,
    pub(crate) passed: Vec<(String, String)>,
    pub(crate) failed: Vec<(String, String)>,
}

/// Flaky-test handling for one run. The default (what `record` uses) retries nothing, quarantines nothing and
/// writes no history, so a caller that must not have a failure masked passes `FlakyOpts::default()`.
#[derive(Default)]
pub(crate) struct FlakyOpts {
    pub(crate) retries: u32,
    pub(crate) quarantine: Vec<String>,
    pub(crate) quarantine_after: Option<u32>,
    /// Record per-test outcomes in `.trimtest/history.json`.
    pub(crate) history: bool,
}

impl FlakyOpts {
    fn quarantined(&self, test: &str) -> bool {
        self.quarantine.iter().any(|g| trimtest_core::glob::matches(g, test))
    }
}

pub(crate) fn run_cmd(root: &Path, o: RunCmdOpts, level: Level) -> Result<()> {
    let RunCmdOpts { base, full, dry_run, timeout, total_timeout, tier, scope, retries, jobs, junit, reuse_results } = o;
    let cfg = Config::load(root)?;
    let timeout = limit(timeout.or(cfg.timeout));
    let total = limit(total_timeout.or(cfg.total_timeout));
    let base_ref = base.clone();
    let tier: Tier = tier.into();
    let Computed { adapters, sel, base_id, scan, names, map } = compute(root, base, full, tier, &scope)?;
    // A dry run or a narrowed run must not rewrite what `explain` and the retry list describe.
    if !dry_run {
        write_last(root, &sel, &LastCtx { base_ref: base_ref.as_deref().filter(|_| !full), base_id: &base_id, tier });
    }
    print_selection(&sel, level);
    // `--full` runs everything by definition, and a static run has no recording to key units by.
    let reuse = if (reuse_results || cfg.cache.reuse_results) && !dry_run && !full && tier == Tier::Auto { plan_reuse(root, &adapters, &sel, &base_id, &scan, &names, map.as_ref()) } else { None };
    // What is run is the selection minus the units already known to pass; the selection printed above is unchanged.
    let mut run_sel = sel.clone();
    if let Some(r) = &reuse {
        if !r.skipped.is_empty() {
            println!("\ntrimtest: {} unit(s) not run: the same inputs passed before (--reuse-results)", r.skipped.len());
            for (_, test, commit) in &r.skipped {
                println!("  {test}  cached (same inputs passed at {})", commit.chars().take(10).collect::<String>());
            }
        }
        for a in run_sel.adapters.iter_mut() {
            let name = a.adapter.clone();
            a.selected.retain(|t| !r.skipped.iter().any(|(an, tn, _)| *an == name && *tn == t.test));
        }
    }
    let partial = scope.shard.is_some() || !scope.project.is_empty();
    let flaky = FlakyOpts { retries: retries.unwrap_or(cfg.flaky.retries), quarantine: cfg.flaky.quarantine.clone(), quarantine_after: cfg.flaky.quarantine_after, history: true };
    let tally = run_selection_tally(&RunOpts { root, adapters: &adapters, sel: &run_sel, dry_run, base_id: &base_id, partial, level, timeout, total, flaky: &flaky, jobs, junit: junit.as_deref() })?;
    if let Some(r) = reuse {
        remember(root, r, &tally, &scan.commit);
    }
    crate::signals::exit(tally.code);
}

/// Everything `run_selection` needs.
pub(crate) struct RunOpts<'a> {
    pub(crate) root: &'a Path,
    pub(crate) adapters: &'a [Box<dyn Adapter>],
    pub(crate) sel: &'a Selection,
    pub(crate) dry_run: bool,
    pub(crate) base_id: &'a str,
    /// A narrowed run (--project/--shard) only knows its own part of the failure list.
    pub(crate) partial: bool,
    pub(crate) level: Level,
    /// Per-command limit.
    pub(crate) timeout: Option<std::time::Duration>,
    /// Limit for the whole run.
    pub(crate) total: Option<std::time::Duration>,
    pub(crate) flaky: &'a FlakyOpts,
    /// How many units run at once. 1 is the sequential run; more buffer each unit's output and print it in order.
    pub(crate) jobs: usize,
    /// Write a JUnit XML report of the run here.
    pub(crate) junit: Option<&'a Path>,
}

/// Run one test unit alone; true only when every command passed and the adapter can show the test really ran.
fn passes_alone(o: &RunOpts, a: &dyn Adapter, test: &str, started: Instant, log: &mut Log, capture: bool) -> bool {
    let one = [test.to_string()];
    let clock = SystemTime::now();
    for c in a.run_commands(&one, false) {
        let left = o.total.map(|t| t.saturating_sub(started.elapsed()));
        if left == Some(Duration::ZERO) {
            return false;
        }
        let budget = match (o.timeout, left) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        log.out(&format!("\n$ (cd {}) {}", if c.cwd.is_empty() { "." } else { &c.cwd }, c.argv.join(" ")));
        match exec(&c.argv, &o.root.join(join("", &c.cwd)), budget, capture, log) {
            Ok(Ran { outcome: Outcome::Passed, .. }) => {}
            _ => return false,
        }
    }
    a.verify_ran(&one, clock).is_empty()
}

/// One runner batch of one adapter: the unit of work `run_selection` runs, one at a time or `--jobs` at once.
struct Unit {
    /// Index into the plans.
    plan: usize,
    batch: Vec<String>,
    /// Run the adapter's whole suite (no test names), so every selected test rides on this one command.
    full: bool,
    /// Printed before the adapter's first unit.
    warning: Option<String>,
}

/// One adapter with something to run.
struct Plan<'a> {
    adapter: &'a dyn Adapter,
    name: String,
    tests: Vec<String>,
    /// Selected tests the adapter cannot run at all.
    missing: Vec<String>,
}

/// Why a batch's command failed, for the report.
struct Fail {
    cmd: String,
    code: Option<i32>,
    tail: String,
}

/// What one unit contributes to the run. Built in isolation, then folded into the run in plan order.
#[derive(Default)]
struct UnitOut {
    log: Log,
    /// Makes the run fail (`any_fail`).
    fail: bool,
    /// Makes the run uncertain (exit 3).
    uncertain: bool,
    /// Test names to remember as failed, for the next run to retry first.
    failed: Vec<String>,
    /// Tests this unit confirmed as passed (for the result cache), and tests it may have failed.
    passed: Vec<String>,
    unit_failed: Vec<String>,
    executed: Vec<String>,
    real_failed: Vec<String>,
    flaky_passed: Vec<(String, u32)>,
    quarantined_failed: Vec<String>,
    cases: Vec<Case>,
    elapsed: Duration,
}

/// Run one batch: its commands, then a re-run of each failing test alone (retries, flaky vs real), then the proof
/// that its tests ran. Its output and results are returned, not printed or folded in, so units may run in parallel.
fn run_unit(o: &RunOpts, plan: &Plan, u: &Unit, started: Instant, live: bool, capture: bool) -> UnitOut {
    let unit_start = Instant::now();
    let a = plan.adapter;
    let flaky = o.flaky;
    let mut out = UnitOut { log: Log::new(live), ..UnitOut::default() };
    if let Some(w) = &u.warning {
        out.log.err(w);
    }
    let ran: &[String] = if u.full { &plan.tests } else { &u.batch };
    let batch_clock = SystemTime::now();
    // A command that did not simply exit non-zero (timed out, could not start, out of time) is never
    // retried or quarantined: it says nothing about individual tests.
    let mut hard: Option<String> = None;
    let mut cmd_fail = false;
    let mut last_fail: Option<Fail> = None;
    let mut failed: Vec<String> = Vec::new();
    for c in a.run_commands(&u.batch, u.full) {
        let dir = o.root.join(join("", &c.cwd));
        out.log.out(&format!("\n$ (cd {}) {}", if c.cwd.is_empty() { "." } else { &c.cwd }, c.argv.join(" ")));
        if o.dry_run {
            continue;
        }
        // The whole-run budget left; the command gets the smaller of it and the per-command limit.
        let left = o.total.map(|t| t.saturating_sub(started.elapsed()));
        if left == Some(Duration::ZERO) {
            out.log.err(&format!("trimtest: the whole-run limit of {}s is used up; `{}` was not started and its tests count as failed", o.total.map(|t| t.as_secs()).unwrap_or(0), c.argv.join(" ")));
            cmd_fail = true;
            hard.get_or_insert_with(|| "the whole-run limit was used up before it started".to_string());
            failed.extend(ran.iter().cloned());
            continue;
        }
        let budget = match (o.timeout, left) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match exec(&c.argv, &dir, budget, capture, &mut out.log) {
            Ok(Ran { outcome: Outcome::Passed, .. }) => {}
            Ok(r @ Ran { outcome: Outcome::Failed, .. }) => {
                cmd_fail = true;
                failed.extend(ran.iter().cloned());
                last_fail = Some(Fail { cmd: c.argv.join(" "), code: r.code, tail: r.tail });
            }
            Ok(Ran { outcome: Outcome::TimedOut, .. }) => {
                let secs = budget.map(|t| t.as_secs()).unwrap_or(0);
                out.log.err(&format!("trimtest: `{}` ran longer than {}s and was killed (with everything it started); its tests count as failed", c.argv.join(" "), secs));
                cmd_fail = true;
                hard.get_or_insert_with(|| format!("timed out after {secs}s and was killed"));
                failed.extend(ran.iter().cloned());
            }
            Err(e) => {
                // Still remember what did not run, so the next run retries it first.
                out.log.err(&format!("trimtest: failed to start `{}` ({e}); is it installed?", c.argv[0]));
                cmd_fail = true;
                hard.get_or_insert_with(|| format!("failed to start: {e}"));
                failed.extend(ran.iter().cloned());
            }
        }
    }
    let had_fail = !failed.is_empty();
    if !o.dry_run {
        out.executed.extend(ran.iter().filter(|t| !plan.missing.contains(t)).cloned());
    }
    // Each test that the batch's failing command may have covered: which ones failed is unknown (a runner command
    // has one exit status), so each is re-run alone: up to `retries` times, to tell a flaky pass from a real failure.
    let mut flaky_of: Vec<(String, u32)> = Vec::new();
    let mut quarantined_now: Vec<String> = Vec::new();
    let mut real: Vec<String> = Vec::new();
    if had_fail {
        let mut tried = failed;
        tried.sort();
        tried.dedup();
        for t in tried {
            let k = if flaky.retries > 0 && hard.is_none() && !plan.missing.contains(&t) { (1..=flaky.retries).find(|_| passes_alone(o, a, &t, started, &mut out.log, capture)) } else { None };
            match k {
                Some(k) => {
                    out.log.out(&format!("trimtest: FLAKY: {t} failed, then passed on retry {k} of {}", flaky.retries));
                    out.flaky_passed.push((t.clone(), k));
                    flaky_of.push((t, k));
                }
                None => real.push(t),
            }
        }
        // Only a plain non-zero exit can be quarantined, and only for a test the user named.
        let blocking = real.iter().any(|t| hard.is_some() || !flaky.quarantined(t));
        for t in real.iter().filter(|t| hard.is_none() && flaky.quarantined(t)) {
            out.log.out(&format!("trimtest: QUARANTINED FAILURE: {t} failed (it matches [flaky] quarantine, so it does not fail the run)"));
            out.quarantined_failed.push(t.clone());
            quarantined_now.push(t.clone());
        }
        // Still remembered as failed, so the next run retries it first.
        out.failed.extend(real.iter().cloned());
        out.real_failed.extend(real.iter().cloned());
        out.fail = if ran.is_empty() { cmd_fail } else { blocking || hard.is_some() };
    } else {
        out.fail = cmd_fail;
    }
    // Every command of the batch exited 0. A runner may do that when its filter matched nothing
    // (Maven reactor builds must allow it), so ask the adapter for proof the tests ran.
    let mut no_ran: Vec<String> = Vec::new();
    if !o.dry_run && !u.full && !had_fail {
        no_ran = a.verify_ran(&u.batch, batch_clock);
        if !no_ran.is_empty() {
            out.log.err(&format!("trimtest: uncertain: {} selected test(s) ran no tests: {}", no_ran.len(), no_ran.join(", ")));
            out.uncertain = true;
            // Not a pass: retry these first next time.
            out.failed.extend(no_ran.iter().cloned());
        }
    }
    // The report's view of each test of this unit.
    let tail = last_fail.as_ref().map(|f| f.tail.clone()).unwrap_or_default();
    let failed_status = || match (&hard, &last_fail) {
        (Some(h), _) => Status::Error { message: h.clone(), text: tail.clone() },
        (None, Some(f)) => Status::Failure { message: exit_message(f), text: tail.clone() },
        (None, None) => Status::Failure { message: "failed".into(), text: tail.clone() },
    };
    if ran.is_empty() {
        // A full run of an adapter with no named tests: one case stands for the whole run.
        let status = if cmd_fail { failed_status() } else { Status::Passed };
        out.cases.push(case(plan, &format!("{} (full run)", plan.name), status, String::new()));
    }
    for t in ran {
        let flaky_note = flaky_of.iter().find(|(f, _)| f == t).map(|(_, k)| format!("FLAKY: passed on retry {k} of {}", flaky.retries));
        let status = if plan.missing.contains(t) {
            Status::Skipped(format!("cannot be run by {}", plan.name))
        } else if o.dry_run {
            Status::Skipped("dry run".into())
        } else if flaky_note.is_some() {
            Status::Passed
        } else if quarantined_now.contains(t) {
            Status::Failure { message: "quarantined: failed, but does not fail the run".into(), text: tail.clone() }
        } else if real.contains(t) {
            failed_status()
        } else if no_ran.contains(t) {
            Status::Skipped("ran no tests (uncertain)".into())
        } else {
            Status::Passed
        };
        out.cases.push(case(plan, t, status, flaky_note.unwrap_or_default()));
    }
    // Only a batch of its own commands, all exiting 0, that really ran the test, shows a pass. A full run is one
    // command for the whole adapter, so it remembers nothing as passed.
    let batch_passed = !had_fail && hard.is_none() && !u.full;
    for t in ran.iter() {
        if batch_passed && !plan.missing.contains(t) && !no_ran.contains(t) {
            out.passed.push(t.clone());
        } else {
            out.unit_failed.push(t.clone());
        }
    }
    out.elapsed = unit_start.elapsed();
    out
}

fn case(plan: &Plan, name: &str, status: Status, system_out: String) -> Case {
    Case { classname: plan.name.clone(), name: name.to_string(), status, system_out }
}

fn exit_message(f: &Fail) -> String {
    match f.code {
        Some(c) => format!("exit status {c} from `{}`", f.cmd),
        None => format!("`{}` was terminated by a signal", f.cmd),
    }
}

/// Exit codes: 0 all passed, 1 a runner failed, 3 something selected could not be run.
/// (2 is reserved for trimtest's own errors.)
pub(crate) fn run_selection(o: &RunOpts) -> Result<i32> {
    Ok(run_selection_tally(o)?.code)
}

pub(crate) fn run_selection_tally(o: &RunOpts) -> Result<Tally> {
    let RunOpts { root, adapters, sel, dry_run, base_id, partial, level, flaky, jobs, junit, .. } = *o;
    let started = Instant::now();
    let mut uncertain = false;
    // Plan every unit first, in the order the sequential run always used; `--jobs` only changes how they run.
    let mut plans: Vec<Plan> = Vec::new();
    let mut units: Vec<Unit> = Vec::new();
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        if nothing_to_run(a.as_ref(), s) {
            continue;
        }
        let missing = a.unrunnable(&tests);
        let mut warning = None;
        if !missing.is_empty() {
            warning = Some(format!("trimtest: warning: {} selected test(s) cannot be run by {} and were skipped: {}", missing.len(), a.name(), missing.join(", ")));
            uncertain = true;
        }
        let (mut full, size) = run_shape(a.as_ref(), s);
        // A quarantined test must stay in a batch of its own, which one bare command cannot do.
        if s.full.is_none() && tests.iter().any(|t| flaky.quarantined(t)) {
            full = false;
        }
        // Quarantined tests run in batches of their own, so a failure there cannot be blamed on (or hide) a test
        // that is not quarantined. They are still run.
        let batches: Vec<Vec<String>> = if full {
            vec![Vec::new()]
        } else {
            let (q, rest): (Vec<String>, Vec<String>) = tests.iter().cloned().partition(|t| flaky.quarantined(t));
            rest.chunks(size).chain(q.chunks(size)).map(|c| c.to_vec()).collect()
        };
        let plan = plans.len();
        for (i, batch) in batches.into_iter().enumerate() {
            units.push(Unit { plan, batch, full, warning: if i == 0 { warning.take() } else { None } });
        }
        plans.push(Plan { adapter: a.as_ref(), name: a.name(), tests, missing });
    }
    let live = jobs <= 1;
    let capture = !live || junit.is_some();
    let results: Vec<UnitOut> = if live {
        units.iter().map(|u| run_unit(o, &plans[u.plan], u, started, true, capture)).collect()
    } else {
        let slots: Vec<Mutex<Option<UnitOut>>> = units.iter().map(|_| Mutex::new(None)).collect();
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..jobs.min(units.len()) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(u) = units.get(i) else { break };
                    let r = run_unit(o, &plans[u.plan], u, started, false, capture);
                    *slots[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                });
            }
        });
        slots.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()).expect("every unit ran")).collect()
    };
    let mut any_fail = false;
    let mut failed_tests: Vec<String> = Vec::new();
    let mut executed: BTreeSet<String> = BTreeSet::new();
    let mut real_failed: BTreeSet<String> = BTreeSet::new();
    let mut flaky_passed: Vec<(String, u32)> = Vec::new();
    let mut quarantined_failed: Vec<String> = Vec::new();
    let mut suites: Vec<Suite> = plans.iter().map(|p| Suite { name: p.name.clone(), time_secs: 0.0, cases: Vec::new() }).collect();
    let mut passed_units: Vec<(String, String)> = Vec::new();
    let mut failed_units: Vec<(String, String)> = Vec::new();
    for (u, mut r) in units.iter().zip(results) {
        r.log.flush();
        let name = plans[u.plan].name.clone();
        passed_units.extend(r.passed.drain(..).map(|t| (name.clone(), t)));
        failed_units.extend(r.unit_failed.drain(..).map(|t| (name.clone(), t)));
        any_fail |= r.fail;
        uncertain |= r.uncertain;
        failed_tests.extend(r.failed);
        executed.extend(r.executed);
        real_failed.extend(r.real_failed);
        flaky_passed.extend(r.flaky_passed);
        quarantined_failed.extend(r.quarantined_failed);
        suites[u.plan].time_secs += r.elapsed.as_secs_f64();
        suites[u.plan].cases.extend(r.cases);
    }
    // A narrowed run (--project/--shard) only knows about its own part; keep failures from the rest.
    if !dry_run {
        let mut all = if partial { load_failed(root, base_id) } else { Vec::new() };
        all.retain(|t| !sel.adapters.iter().any(|a| a.selected.iter().any(|s| &s.test == t)) || failed_tests.contains(t));
        all.extend(failed_tests.iter().cloned());
        all.sort();
        all.dedup();
        if let Err(e) = save_failed(root, base_id, &all) {
            eprintln!(
                "trimtest: warning: could not save the failed-test list ({e:#}); the next run will not retry these first: {}",
                if all.is_empty() { "(none failed)".to_string() } else { all.join(", ") }
            );
        }
    }
    if !dry_run && flaky.history {
        record_history(root, flaky, &executed, &real_failed, &flaky_passed);
    }
    // Always shown, even with --quiet: a flaky or quarantined result must not go unnoticed.
    if !flaky_passed.is_empty() || !quarantined_failed.is_empty() {
        println!(
            "\ntrimtest: {} flaky (passed on retry), {} quarantined failure{} (not failing the run)",
            flaky_passed.len(),
            quarantined_failed.len(),
            if quarantined_failed.len() == 1 { "" } else { "s" }
        );
    }
    if !dry_run && level != Level::Quiet {
        println!("\ntrimtest: finished in {:.1}s", started.elapsed().as_secs_f64());
        for s in &suites {
            println!("  {}: {:.1}s", s.name, s.time_secs);
        }
    }
    if let Some(path) = junit {
        let text = junit::render(&suites);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
        }
        std::fs::write(path, text).with_context(|| format!("cannot write the JUnit report to {}", path.display()))?;
    }
    let code = if any_fail {
        1
    } else if uncertain {
        3
    } else {
        0
    };
    Ok(Tally { code, passed: passed_units, failed: failed_units })
}

/// Fold this run's outcomes into `.trimtest/history.json` and suggest quarantining repeat offenders. A history that
/// cannot be saved is a warning, never a failed run.
fn record_history(root: &Path, flaky: &FlakyOpts, executed: &BTreeSet<String>, failed: &BTreeSet<String>, flaky_passed: &[(String, u32)]) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut h = History::load(root);
    for t in executed {
        let o = if failed.contains(t) {
            Observed::Fail
        } else if flaky_passed.iter().any(|(f, _)| f == t) {
            Observed::FlakyPass
        } else {
            Observed::Pass
        };
        h.record(t, o, now);
    }
    // Test ids that are plain paths are dropped once the file is gone; anything else (`pkg::name`) ages out.
    h.prune(MAX_ENTRIES, |t| t.contains([':', '#', ' ']) || root.join(t).exists());
    if let Some(n) = flaky.quarantine_after {
        for (t, k) in h.flaky_at_least(n).into_iter().filter(|(t, _)| !flaky.quarantined(t)) {
            println!("trimtest: consider quarantining {t}: it passed only after a retry {k} time(s) (quarantine_after = {n}); add it to [flaky] quarantine in trimtest.toml");
        }
    }
    if let Err(e) = h.save(root) {
        eprintln!("trimtest: warning: could not save the flaky-test history ({e:#})");
    }
}
