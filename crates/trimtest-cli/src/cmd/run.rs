//! `trimtest run`: select, then run the affected tests with each project's native runner.

use anyhow::Result;
use std::collections::BTreeSet;
use std::path::Path;
use trimtest_core::adapter::join;
use trimtest_core::config::Config;
use trimtest_core::history::{History, Observed, MAX_ENTRIES};
use trimtest_core::map::{load_failed, save_failed};
use trimtest_core::{Adapter, Selection};

use super::shared::{compute, limit, nothing_to_run, print_selection, run_command, run_shape, write_last, Computed, LastCtx, Outcome};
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
    let RunCmdOpts { base, full, dry_run, timeout, total_timeout, tier, scope, retries } = o;
    let cfg = Config::load(root)?;
    let timeout = limit(timeout.or(cfg.timeout));
    let total = limit(total_timeout.or(cfg.total_timeout));
    let base_ref = base.clone();
    let Computed { adapters, sel, base_id } = compute(root, base, full, tier.into(), &scope)?;
    // A dry run or a narrowed run must not rewrite what `explain` and the retry list describe.
    if !dry_run {
        write_last(root, &sel, &LastCtx { base_ref: base_ref.as_deref().filter(|_| !full), base_id: &base_id, tier: tier.into() });
    }
    print_selection(&sel, level);
    let partial = scope.shard.is_some() || !scope.project.is_empty();
    let flaky = FlakyOpts { retries: retries.unwrap_or(cfg.flaky.retries), quarantine: cfg.flaky.quarantine.clone(), quarantine_after: cfg.flaky.quarantine_after, history: true };
    let code = run_selection(&RunOpts { root, adapters: &adapters, sel: &sel, dry_run, base_id: &base_id, partial, level, timeout, total, flaky: &flaky })?;
    crate::signals::exit(code);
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
}

/// Run one test unit alone; true only when every command passed and the adapter can show the test really ran.
fn passes_alone(o: &RunOpts, a: &dyn Adapter, test: &str, started: std::time::Instant) -> bool {
    let one = [test.to_string()];
    let clock = std::time::SystemTime::now();
    for c in a.run_commands(&one, false) {
        let left = o.total.map(|t| t.saturating_sub(started.elapsed()));
        if left == Some(std::time::Duration::ZERO) {
            return false;
        }
        let budget = match (o.timeout, left) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        println!("\n$ (cd {}) {}", if c.cwd.is_empty() { "." } else { &c.cwd }, c.argv.join(" "));
        if !matches!(run_command(&c.argv, &o.root.join(join("", &c.cwd)), budget), Ok(Outcome::Passed)) {
            return false;
        }
    }
    a.verify_ran(&one, clock).is_empty()
}

/// Exit codes: 0 all passed, 1 a runner failed, 3 something selected could not be run.
/// (2 is reserved for trimtest's own errors.)
pub(crate) fn run_selection(o: &RunOpts) -> Result<i32> {
    let RunOpts { root, adapters, sel, dry_run, base_id, partial, level, timeout, total, flaky } = *o;
    let started = std::time::Instant::now();
    let mut timings: Vec<(String, std::time::Duration)> = Vec::new();
    let mut failed_tests: Vec<String> = Vec::new();
    let mut any_fail = false;
    let mut uncertain = false;
    let mut executed: BTreeSet<String> = BTreeSet::new();
    let mut real_failed: BTreeSet<String> = BTreeSet::new();
    let mut flaky_passed: Vec<(String, u32)> = Vec::new();
    let mut quarantined_failed: Vec<String> = Vec::new();
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        if nothing_to_run(a.as_ref(), s) {
            continue;
        }
        let missing = a.unrunnable(&tests);
        if !missing.is_empty() {
            eprintln!("trimtest: warning: {} selected test(s) cannot be run by {} and were skipped: {}", missing.len(), a.name(), missing.join(", "));
            uncertain = true;
        }
        let adapter_start = std::time::Instant::now();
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
        for batch in batches {
            let ran: &[String] = if full { &tests } else { &batch };
            let batch_clock = std::time::SystemTime::now();
            let fails_before = failed_tests.len();
            let any_fail_before = any_fail;
            // A command that did not simply exit non-zero (timed out, could not start, out of time) is never
            // retried or quarantined: it says nothing about individual tests.
            let mut hard = false;
            for c in a.run_commands(&batch, full) {
                let dir = root.join(join("", &c.cwd));
                println!("\n$ (cd {}) {}", if c.cwd.is_empty() { "." } else { &c.cwd }, c.argv.join(" "));
                if dry_run {
                    continue;
                }
                // The whole-run budget left; the command gets the smaller of it and the per-command limit.
                let left = total.map(|t| t.saturating_sub(started.elapsed()));
                if left == Some(std::time::Duration::ZERO) {
                    eprintln!("trimtest: the whole-run limit of {}s is used up; `{}` was not started and its tests count as failed", total.map(|t| t.as_secs()).unwrap_or(0), c.argv.join(" "));
                    any_fail = true;
                    hard = true;
                    failed_tests.extend(ran.iter().cloned());
                    continue;
                }
                let budget = match (timeout, left) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                match run_command(&c.argv, &dir, budget) {
                    Ok(Outcome::Passed) => {}
                    Ok(Outcome::Failed) => {
                        any_fail = true;
                        failed_tests.extend(ran.iter().cloned());
                    }
                    Ok(Outcome::TimedOut) => {
                        eprintln!(
                            "trimtest: `{}` ran longer than {}s and was killed (with everything it started); its tests count as failed",
                            c.argv.join(" "),
                            budget.map(|t| t.as_secs()).unwrap_or(0)
                        );
                        any_fail = true;
                        hard = true;
                        failed_tests.extend(ran.iter().cloned());
                    }
                    Err(e) => {
                        // Still remember what did not run, so the next run retries it first.
                        eprintln!("trimtest: failed to start `{}` ({e}); is it installed?", c.argv[0]);
                        any_fail = true;
                        hard = true;
                        failed_tests.extend(ran.iter().cloned());
                    }
                }
            }
            let had_fail = failed_tests.len() > fails_before;
            if !dry_run {
                executed.extend(ran.iter().filter(|t| !missing.contains(t)).cloned());
            }
            if had_fail {
                // Which tests of the batch failed is unknown (a runner command has one exit status), so each is
                // re-run alone: up to `retries` times if retrying, to tell a flaky pass from a real failure.
                let mut tried: Vec<String> = failed_tests.split_off(fails_before);
                tried.sort();
                tried.dedup();
                let mut real: Vec<String> = Vec::new();
                for t in tried {
                    let k = if flaky.retries > 0 && !hard && !missing.contains(&t) { (1..=flaky.retries).find(|_| passes_alone(o, a.as_ref(), &t, started)) } else { None };
                    match k {
                        Some(k) => {
                            println!("trimtest: FLAKY: {t} failed, then passed on retry {k} of {}", flaky.retries);
                            flaky_passed.push((t, k));
                        }
                        None => real.push(t),
                    }
                }
                // Only a plain non-zero exit can be quarantined, and only for a test the user named.
                let blocking: Vec<&String> = real.iter().filter(|t| hard || !flaky.quarantined(t)).collect();
                for t in real.iter().filter(|t| !hard && flaky.quarantined(t)) {
                    println!("trimtest: QUARANTINED FAILURE: {t} failed (it matches [flaky] quarantine, so it does not fail the run)");
                    quarantined_failed.push(t.clone());
                }
                // Still remembered as failed, so the next run retries it first.
                failed_tests.extend(real.iter().cloned());
                real_failed.extend(real.iter().cloned());
                if !ran.is_empty() {
                    any_fail = any_fail_before || !blocking.is_empty() || hard;
                }
            }
            // Every command of the batch exited 0. A runner may do that when its filter matched nothing
            // (Maven reactor builds must allow it), so ask the adapter for proof the tests ran.
            if !dry_run && !full && !had_fail {
                let none_ran = a.verify_ran(&batch, batch_clock);
                if !none_ran.is_empty() {
                    eprintln!("trimtest: uncertain: {} selected test(s) ran no tests: {}", none_ran.len(), none_ran.join(", "));
                    uncertain = true;
                    // Not a pass: retry these first next time.
                    failed_tests.extend(none_ran);
                }
            }
        }
        timings.push((a.name(), adapter_start.elapsed()));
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
        for (name, d) in &timings {
            println!("  {name}: {:.1}s", d.as_secs_f64());
        }
    }
    Ok(if any_fail {
        1
    } else if uncertain {
        3
    } else {
        0
    })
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
