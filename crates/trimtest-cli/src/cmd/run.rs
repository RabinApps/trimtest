//! `trimtest run`: select, then run the affected tests with each project's native runner.

use anyhow::Result;
use std::path::Path;
use trimtest_core::adapter::join;
use trimtest_core::config::Config;
use trimtest_core::map::{load_failed, save_failed};
use trimtest_core::{Adapter, Selection};

use super::shared::{compute, limit, print_selection, run_command, write_last, Computed, LastCtx, Outcome, CHUNK};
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
}

pub(crate) fn run_cmd(root: &Path, o: RunCmdOpts, level: Level) -> Result<()> {
    let RunCmdOpts { base, full, dry_run, timeout, total_timeout, tier, scope } = o;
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
    let code = run_selection(&RunOpts { root, adapters: &adapters, sel: &sel, dry_run, base_id: &base_id, partial, level, timeout, total })?;
    std::process::exit(code);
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
}

/// Exit codes: 0 all passed, 1 a runner failed, 3 something selected could not be run.
/// (2 is reserved for trimtest's own errors.)
pub(crate) fn run_selection(o: &RunOpts) -> Result<i32> {
    let RunOpts { root, adapters, sel, dry_run, base_id, partial, level, timeout, total } = *o;
    let started = std::time::Instant::now();
    let mut timings: Vec<(String, std::time::Duration)> = Vec::new();
    let mut failed_tests: Vec<String> = Vec::new();
    let mut any_fail = false;
    let mut uncertain = false;
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        let full = s.full.is_some();
        if (!full && tests.is_empty()) || s.total_tests == 0 {
            continue;
        }
        let missing = a.unrunnable(&tests);
        if !missing.is_empty() {
            eprintln!("trimtest: warning: {} selected test(s) cannot be run by {} and were skipped: {}", missing.len(), a.name(), missing.join(", "));
            uncertain = true;
        }
        let adapter_start = std::time::Instant::now();
        let batches: Vec<Vec<String>> = if full { vec![Vec::new()] } else { tests.chunks(CHUNK).map(|c| c.to_vec()).collect() };
        for batch in batches {
            let ran: &[String] = if full { &tests } else { &batch };
            let batch_clock = std::time::SystemTime::now();
            let fails_before = failed_tests.len();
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
                        failed_tests.extend(ran.iter().cloned());
                    }
                    Err(e) => {
                        // Still remember what did not run, so the next run retries it first.
                        eprintln!("trimtest: failed to start `{}` ({e}); is it installed?", c.argv[0]);
                        any_fail = true;
                        failed_tests.extend(ran.iter().cloned());
                    }
                }
            }
            // Every command of the batch exited 0. A runner may do that when its filter matched nothing
            // (Maven reactor builds must allow it), so ask the adapter for proof the tests ran.
            if !dry_run && !full && failed_tests.len() == fails_before {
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
