//! Pieces shared by the subcommands: computing a selection, printing it, running a runner command.

use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command as Proc;
use trimtest_core::config::Config;
use trimtest_core::history::{order_selected, History};
use trimtest_core::map::load_failed_checked;
use trimtest_core::select::AdapterSelection;
use trimtest_core::select::{full_selection, git_changes, scan, select, Baseline, Scan, Tier};
use trimtest_core::{Adapter, Map, Selection};

use crate::{Level, Scope};

/// Selected tests per runner invocation; keeps command lines far below OS limits.
pub(crate) const CHUNK: usize = 100;

/// Keep only adapters matching `--project`, then split the selected tests into `--shard i/n`.
/// A test's shard is a function of the map, its name and `n` only (see `trimtest_core::shard`): tests with a
/// recorded duration take their slot in a fixed longest-first packing of all timed tests, any other test
/// a stable hash of its path. Durations come from the map whatever commit it describes: they only
/// balance load, never decide what runs.
pub(crate) fn narrow(adapters: Vec<Box<dyn Adapter>>, mut sel: Selection, scope: &Scope, map: Option<&Map>) -> Result<(Vec<Box<dyn Adapter>>, Selection)> {
    let mut adapters = adapters;
    if !scope.project.is_empty() {
        let keep: Vec<bool> = adapters.iter().map(|a| scope.project.iter().any(|p| a.name().contains(p.as_str()))).collect();
        if !keep.iter().any(|k| *k) {
            bail!("--project {:?} matches none of: {}", scope.project, adapters.iter().map(|a| a.name()).collect::<Vec<_>>().join(", "));
        }
        // A narrowed run covers only its selected projects. An untraced change a selected project runs in full is
        // covered by that run, and one a project it did not select owns is outside its scope: neither is reported as
        // unobserved. A file no project owns (a shared data file) still is, and keeps the run from passing silently.
        // A project that is not selected also covers a file its own tests reach (a `[map]` rule, a file a test names)
        // even when it does not own it: that file is no concern of this run either.
        // So does one that this file makes run in full (a lockfile, which nothing owns).
        // A full run of a selected project also covers a file its tests read without owning it (`include_str!`).
        let runs_for = |a: &dyn Adapter, s: &AdapterSelection, c: &str| s.full.is_some() && trimtest_core::select::full_run_covers(a, c);
        let outside = |c: &str| adapters.iter().zip(&keep).zip(&sel.adapters).any(|((a, k), s)| !*k && (a.owns(c) || s.reached.iter().any(|r| r == c) || runs_for(a.as_ref(), s, c)));
        let covered =
            |c: &str| adapters.iter().zip(&keep).zip(&sel.adapters).any(|((a, k), s)| *k && s.full.is_some() && (a.owns(c) || s.reached.iter().any(|r| r == c) || runs_for(a.as_ref(), s, c)));
        sel.unobserved.retain(|c| !(outside(c) || covered(c)));
        sel.partly_reached.retain(|c| sel.unobserved.contains(c));
        let mut it = keep.iter();
        adapters.retain(|_| *it.next().unwrap());
        let mut it = keep.iter();
        sel.adapters.retain(|_| *it.next().unwrap());
    }
    if let Some(spec) = &scope.shard {
        let (i, n) = spec
            .split_once('/')
            .and_then(|(i, n)| Some((i.trim().parse::<usize>().ok()?, n.trim().parse::<usize>().ok()?)))
            .filter(|(i, n)| *n >= 1 && *i >= 1 && i <= n)
            .with_context(|| format!("--shard expects `i/n` with 1 <= i <= n, got `{spec}`"))?;
        for (adapter, a) in adapters.iter().zip(&mut sel.adapters) {
            // A shard lists its tests explicitly; a full run becomes the explicit list of every test.
            // A runner whose tests cannot all be seen has no such list: shard 1 runs it whole, the others not at all.
            if a.full.is_some() && adapter.run_all_reason(a.total_tests).is_some() {
                if i != 1 {
                    a.full = None;
                    a.selected.clear();
                }
                continue;
            }
            a.full = None;
            // The table covers every timed test of the adapter in the map, not just the selected ones, so a
            // test's shard never depends on what else was selected (a leftover failure, another --base).
            let timed: Vec<(&str, u64)> = map.and_then(|m| m.rec.get(&a.adapter)).map(|r| r.iter().filter_map(|(t, e)| e.dur.map(|d| (t.as_str(), d))).collect()).unwrap_or_default();
            let table = trimtest_core::shard::table(&timed, n);
            if !table.is_empty() && !a.selected.is_empty() {
                // Every shard job must read the same map; a different one splits the tests differently, so a test
                // could run on two shards or on none. Comparing these lines across jobs is the check.
                eprintln!("trimtest: shard {i}/{n} {}: duration table {} ({} tests); every shard job must print the same digest", a.adapter, trimtest_core::shard::digest(&table), table.len());
            }
            a.selected.retain(|t| trimtest_core::shard::shard_of(&t.test, &table, n) == i - 1);
        }
    }
    Ok((adapters, sel))
}

/// Names of the detected projects that `exclude_projects` leaves out.
pub(crate) fn excluded_names(root: &Path, cfg: &Config) -> Vec<String> {
    if cfg.exclude_projects.is_empty() {
        return Vec::new();
    }
    trimtest_adapters::detect_all(root, cfg).iter().map(|a| a.name()).filter(|n| cfg.excludes_project(n)).collect()
}

/// The end of a "no project found" message when `exclude_projects` is the reason. Empty when it is not.
pub(crate) fn excluded_note(excluded: &[String]) -> String {
    if excluded.is_empty() {
        return String::new();
    }
    format!("; exclude_projects in trimtest.toml leaves out {}", excluded.join(", "))
}

/// Selection plus the baseline id failures are scoped to.
pub(crate) struct Computed {
    pub(crate) adapters: Vec<Box<dyn Adapter>>,
    pub(crate) sel: Selection,
    pub(crate) base_id: String,
    /// The scan the selection was made from (snapshot and graphs, aligned with `names`).
    pub(crate) scan: Scan,
    /// Adapter names in the order of `scan.graphs` (before `--project` narrowing).
    pub(crate) names: Vec<String>,
    /// The recorded map the selection was made against, if any.
    pub(crate) map: Option<Map>,
    /// Untracked files git counts as changed under `--base` (empty without it). Only for reporting.
    pub(crate) untracked: BTreeSet<String>,
}

pub(crate) fn compute(root: &Path, base: Option<String>, full: bool, tier: Tier, scope: &Scope) -> Result<Computed> {
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    if adapters.is_empty() {
        bail!("no supported test project found under {} (looked for pytest, jest, vitest, playwright, mocha, node:test, bun, deno, cypress, webdriverio, cargo, go, flutter/dart, gradle/maven, swiftpm, Xcode projects, zig, CMake/CTest, Meson, pgTAP/psql scripts, shell tests){}", root.display(), excluded_note(&excluded_names(root, &cfg)));
    }
    let mut map = Map::load(root)?;
    warn_if_stale(root, map.as_ref());
    let mut sc = scan(root, &adapters, &cfg, map.as_ref())?;
    let names: Vec<String> = adapters.iter().map(|a| a.name()).collect();
    // `select --json > report.json` inside the checkout: the report being written is not part of the change.
    let report = stdout_report(root);
    if let Some(r) = &report {
        sc.snap.remove(r);
        // Recorded as an ordinary file earlier, it must not now read as deleted.
        if let Some(m) = &mut map {
            m.snap.remove(r);
            m.cache.values_mut().for_each(|c| {
                c.remove(r);
            });
        }
    }
    let mut untracked = BTreeSet::new();
    let (sel, base_id) = if full {
        (full_selection(&sc, &adapters, "--full requested"), "full".to_string())
    } else if let Some(b) = base {
        let mut baseline = git_changes(root, &b)?;
        untracked = untracked_files(root);
        if let (Baseline::Git { changed, .. }, Some(r)) = (&mut baseline, &report) {
            changed.retain(|c| c != r);
        }
        let (merge_base, recorded) = match (&baseline, map.as_ref()) {
            // A recording describes execution at the commit it was made; against another base it can
            // miss dependencies added since. Use it only when the base is exactly that commit.
            (Baseline::Git { merge_base, .. }, Some(m)) if m.commit == *merge_base => (merge_base.clone(), Some(m)),
            (Baseline::Git { merge_base, .. }, Some(m)) => {
                if !m.rec.is_empty() {
                    eprintln!(
                        "trimtest: warning: recordings were made at {} but the base is {}; using the static graph",
                        m.commit.chars().take(10).collect::<String>(),
                        merge_base.chars().take(10).collect::<String>()
                    );
                }
                (merge_base.clone(), None)
            }
            (Baseline::Git { merge_base, .. }, None) => (merge_base.clone(), None),
            _ => (String::new(), None),
        };
        match load_failed_checked(root, &merge_base) {
            Some(failed) => (select(&sc, &adapters, &cfg, &baseline, &failed, recorded, tier)?, merge_base),
            // The record of last run's failures is unreadable: a failing test could be skipped, so run everything.
            None => (full_selection(&sc, &adapters, "the failed-test record is unreadable"), merge_base),
        }
    } else if let Some(m) = &map {
        match load_failed_checked(root, &m.commit) {
            Some(failed) => (select(&sc, &adapters, &cfg, &Baseline::Map(m), &failed, map.as_ref(), tier)?, m.commit.clone()),
            None => (full_selection(&sc, &adapters, "the failed-test record is unreadable"), m.commit.clone()),
        }
    } else {
        (full_selection(&sc, &adapters, "no baseline: run `trimtest record` (or pass --base <ref>)"), String::new())
    };
    // Strict mode: a changed file nobody is known to reach is uncertainty, so run everything.
    let (mut sel, mut base_id) = (sel, base_id);
    if (scope.strict || cfg.on_unobserved == trimtest_core::config::OnUnobserved::Full) && !sel.unobserved.is_empty() && sel.adapters.iter().any(|a| a.full.is_none()) {
        // Say that no test is known to be affected only when that holds for every file.
        let cause = if sel.partly_reached.is_empty() { "not known to affect any test" } else { "not known to affect only the selected tests" };
        eprintln!("trimtest: strict: {} changed file(s) are {cause} (e.g. {}); running everything", sel.unobserved.len(), sel.unobserved[0]);
        let named = sel.unobserved.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        let more = sel.unobserved.len().saturating_sub(3);
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        let mut all = full_selection(&sc, &adapters, &format!("strict: {cause}: {named}{more}"));
        all.changed = sel.changed.clone();
        all.unobserved = sel.unobserved.clone();
        all.partly_reached = sel.partly_reached.clone();
        // An adapter already running in full keeps its own reason.
        for (new, old) in all.adapters.iter_mut().zip(sel.adapters) {
            if old.full.is_some() {
                *new = old;
            }
        }
        sel = all;
        if base_id.is_empty() {
            base_id = "full".to_string();
        }
    }
    // Fail fast: recent and frequent failures from `.trimtest/history.json` run first. Only the order changes;
    // a missing or corrupt history leaves it as it is.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    order_selected(&mut sel, &History::load(root), now);
    let (adapters, sel) = narrow(adapters, sel, scope, map.as_ref())?;
    Ok(Computed { adapters, sel, base_id, scan: sc, names, map, untracked })
}

/// Untracked, not gitignored files under `root`, as root-relative paths. Empty when git cannot say.
fn untracked_files(root: &Path) -> BTreeSet<String> {
    let out = Proc::new("git").args(["ls-files", "-z", "--others", "--exclude-standard"]).current_dir(root).output();
    let Some(out) = out.ok().filter(|o| o.status.success()) else { return BTreeSet::new() };
    String::from_utf8_lossy(&out.stdout).split('\0').filter(|p| !p.is_empty()).map(String::from).collect()
}

/// The untracked file under `root` that our standard output is redirected into, if any.
fn stdout_report(root: &Path) -> Option<String> {
    let stdout = same_file::Handle::stdout().ok()?;
    if !stdout.as_file().metadata().ok()?.is_file() {
        return None;
    }
    let list = Proc::new("git").args(["ls-files", "-z", "--others", "--exclude-standard"]).current_dir(root).output().ok().filter(|o| o.status.success())?;
    String::from_utf8_lossy(&list.stdout).split('\0').filter(|p| !p.is_empty()).find(|p| same_file::Handle::from_path(root.join(p)).map(|h| h == stdout).unwrap_or(false)).map(String::from)
}

/// How to run an adapter's selection: `true` for its bare command, and how many tests each filtered command names.
pub(crate) fn run_shape(a: &dyn Adapter, s: &trimtest_core::select::AdapterSelection) -> (bool, usize) {
    let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
    let everything = a.full_selection_is_unfiltered() && s.total_tests > 0 && tests.len() == s.total_tests && a.unrunnable(&tests).is_empty();
    let full = (s.full.is_some() || everything) && !(a.full_run_needs_files() && !tests.is_empty());
    (full, a.batch_size().unwrap_or(CHUNK))
}

/// The commands of one batch in order, each with whether it is a follow-up. Those are worked out when they are reached,
/// after the caller ran the ones before.
pub(crate) fn commands<'a>(a: &'a dyn Adapter, tests: &'a [String], all: bool) -> impl Iterator<Item = (trimtest_core::Command, bool)> + 'a {
    a.run_commands(tests, all).into_iter().map(|c| (c, false)).chain(std::iter::once_with(move || a.follow_up_commands(tests, all)).flatten().map(|c| (c, true)))
}

/// A project with no tests (a nested example package) would make runners like pytest exit with "no tests
/// ran", which is not a failure; one whose tests we merely cannot see still runs.
pub(crate) fn nothing_to_run(a: &dyn Adapter, s: &trimtest_core::select::AdapterSelection) -> bool {
    (s.full.is_none() && s.selected.is_empty()) || (s.total_tests == 0 && a.run_all_reason(0).is_none())
}

/// A map recorded long before HEAD describes a very different tree; say so once.
pub(crate) fn warn_if_stale(root: &Path, map: Option<&Map>) {
    let Some(m) = map else { return };
    if m.commit.is_empty() {
        return;
    }
    let out = Proc::new("git").arg("-C").arg(root).args(["rev-list", "--count", &format!("{}..HEAD", m.commit)]).output();
    if let Ok(o) = out {
        if let Ok(n) = String::from_utf8_lossy(&o.stdout).trim().parse::<usize>() {
            if n >= 100 {
                eprintln!("trimtest: warning: the baseline was recorded {n} commits ago; consider `trimtest record` (a stale baseline selects more, never less)");
            }
        }
    }
}

/// How the last selection was made; `explain` needs it to recompute the same question.
pub(crate) struct LastCtx<'a> {
    /// The `--base` as given (`None` = compared against the recorded map).
    pub(crate) base_ref: Option<&'a str>,
    /// The baseline id failures are scoped to (the map's commit, or the merge-base).
    pub(crate) base_id: &'a str,
    pub(crate) tier: Tier,
}

/// Remember the selection for `explain`. Best effort: a read-only checkout must not break `select`.
/// The selection's own JSON is kept as is; `baseline_id`, `base_ref` and `tier` are added beside it.
pub(crate) fn write_last(root: &Path, sel: &Selection, ctx: &LastCtx) {
    if let Ok(mut v) = serde_json::to_value(sel) {
        v["baseline_id"] = ctx.base_id.into();
        v["base_ref"] = ctx.base_ref.map(serde_json::Value::from).unwrap_or(serde_json::Value::Null);
        v["tier"] = if ctx.tier == Tier::Static { "static" } else { "auto" }.into();
        if let Ok(json) = serde_json::to_string_pretty(&v) {
            let _ = trimtest_core::map::write_atomic(&Map::dir(root).join("last-selection.json"), json.as_bytes());
        }
    }
}

pub(crate) fn print_selection(sel: &Selection, untracked: &BTreeSet<String>, level: Level) {
    // Under `--base` an untracked file is a change too; count them apart so the number can be held against `git diff`.
    let n = sel.changed.iter().filter(|c| untracked.contains(*c)).count();
    let note = if n > 0 { format!(", {n} untracked") } else { String::new() };
    println!("trimtest: baseline {} · {} changed file(s){note}", sel.baseline, sel.changed.len());
    if level == Level::Verbose {
        for c in &sel.changed {
            println!("  changed: {c}{}", if untracked.contains(c) { " (untracked)" } else { "" });
        }
    }
    for a in &sel.adapters {
        match &a.full {
            Some(r) => println!("\n{}: FULL RUN, {} tests ({r})", a.adapter, a.total_tests),
            None => {
                println!("\n{}: {} of {} tests selected", a.adapter, a.selected.len(), a.total_tests);
                // Name links reach through shared types and common member names, so a large selection made of nothing
                // else is as wide as a recording can narrow.
                if level != Level::Quiet && a.total_tests >= 20 && a.selected.len() * 5 > a.total_tests * 4 && a.selected.iter().all(|t| t.tier == "static" || t.tier == "rule") {
                    println!("  (selected by name links alone; `trimtest record --coverage` narrows this to what each test executes)");
                }
                if level != Level::Quiet {
                    for t in &a.selected {
                        println!("  {}  [{}]", t.test, t.reason);
                    }
                }
            }
        }
    }
    if !sel.unobserved.is_empty() && level != Level::Quiet {
        let (partly, unreached): (Vec<&String>, Vec<&String>) = sel.unobserved.iter().partition(|u| sel.partly_reached.contains(u));
        if !unreached.is_empty() {
            println!("\nchanged files no test is known to reach:");
            for u in unreached {
                println!("  {u}");
            }
        }
        if !partly.is_empty() {
            println!("\nchanged files that end-to-end tests that were not selected may use:");
            for u in partly {
                println!("  {u}");
            }
            println!("(nothing links those tests to the app they open; say which use it with a [map] rule in trimtest.toml)");
        }
        let stray = sel.unobserved.iter().filter(|u| untracked.contains(*u)).count();
        if stray > 0 {
            println!("({stray} of them are untracked; if they are generated or scratch files, add them to .gitignore and they will not count as changes)");
        }
    }
}

/// `0` and unset both mean "no limit".
pub(crate) fn limit(secs: Option<u64>) -> Option<std::time::Duration> {
    secs.filter(|s| *s > 0).map(std::time::Duration::from_secs)
}

pub(crate) enum Outcome {
    Passed,
    Failed,
    TimedOut,
}

/// Run one runner command, killing it and everything it started once `timeout` passes. The child stays
/// in our process group (Unix) or console (Windows) so Ctrl-C still reaches it.
pub(crate) fn run_command(argv: &[String], dir: &Path, timeout: Option<std::time::Duration>) -> std::io::Result<(Outcome, Option<i32>)> {
    run_status(&mut trimtest_core::proc::command(argv, dir), timeout)
}

/// Output of one unit of work. Run alone it prints as it goes; under `--jobs` it is held until its turn, so the
/// output of a parallel run reads the same as a sequential one.
#[derive(Default)]
pub(crate) struct Log {
    live: bool,
    parts: Vec<(bool, Vec<u8>)>,
}

impl Log {
    pub(crate) fn new(live: bool) -> Log {
        Log { live, parts: Vec::new() }
    }

    pub(crate) fn out(&mut self, line: &str) {
        self.emit(false, format!("{line}\n").as_bytes());
    }

    pub(crate) fn err(&mut self, line: &str) {
        self.emit(true, format!("{line}\n").as_bytes());
    }

    pub(crate) fn emit(&mut self, err: bool, bytes: &[u8]) {
        if self.live {
            write_std(err, bytes);
        } else {
            self.parts.push((err, bytes.to_vec()));
        }
    }

    /// Print what was held, in the order it was produced.
    pub(crate) fn flush(&mut self) {
        for (err, bytes) in std::mem::take(&mut self.parts) {
            write_std(err, &bytes);
        }
    }
}

pub(crate) fn write_std(err: bool, bytes: &[u8]) {
    use std::io::Write;
    if err {
        let _ = std::io::stderr().write_all(bytes);
    } else {
        let _ = std::io::stdout().write_all(bytes);
    }
    let _ = std::io::stdout().flush();
}

/// What one runner command did. `code` is its exit status (`None` if it was killed by a signal);
/// `tail` is the end of its output, when captured.
pub(crate) struct Ran {
    pub(crate) outcome: Outcome,
    pub(crate) code: Option<i32>,
    pub(crate) tail: String,
}

/// Run one runner command. With `capture`, its output goes through `log` and the end of it comes
/// back; without, it inherits our standard streams exactly as `run_command` always has.
pub(crate) fn exec(argv: &[String], dir: &Path, timeout: Option<std::time::Duration>, capture: bool, log: &mut Log) -> std::io::Result<Ran> {
    if !capture {
        let (outcome, code) = run_command(argv, dir, timeout)?;
        return Ok(Ran { outcome, code, tail: String::new() });
    }
    run_captured(argv, dir, timeout, log)
}

/// How much of a failing command's output a report keeps.
const TAIL_BYTES: usize = 16 * 1024;
const TAIL_LINES: usize = 40;

fn run_captured(argv: &[String], dir: &Path, timeout: Option<std::time::Duration>, log: &mut Log) -> std::io::Result<Ran> {
    use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
    use std::time::{Duration, Instant};
    fn pump<R: std::io::Read + Send + 'static>(mut pipe: R, err: bool, tx: Sender<(bool, Vec<u8>)>) {
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 || tx.send((err, buf[..n].to_vec())).is_err() {
                    break;
                }
            }
        });
    }
    let mut cmd = trimtest_core::proc::command(argv, dir);
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = trimtest_core::proc::Group::spawn(&mut cmd)?;
    let (tx, rx) = channel::<(bool, Vec<u8>)>();
    if let Some(p) = child.take_stdout() {
        pump(p, false, tx.clone());
    }
    if let Some(p) = child.take_stderr() {
        pump(p, true, tx.clone());
    }
    drop(tx);
    let started = Instant::now();
    let mut tail: Vec<u8> = Vec::new();
    let mut outcome: Option<Outcome> = None;
    let mut code = None;
    let mut exited: Option<Instant> = None;
    let mut readers_done = false;
    loop {
        if outcome.is_none() {
            if let Some(status) = child.try_wait()? {
                code = status.code();
                outcome = Some(if status.success() { Outcome::Passed } else { Outcome::Failed });
                exited = Some(Instant::now());
            } else if timeout.is_some_and(|t| started.elapsed() >= t) {
                child.kill_tree();
                outcome = Some(Outcome::TimedOut);
                exited = Some(Instant::now());
            }
        }
        // Once the command is gone, keep reading what it wrote, but not for long: a grandchild may hold the pipe.
        if exited.is_some_and(|t| readers_done || t.elapsed() >= Duration::from_secs(2)) {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok((err, bytes)) => {
                log.emit(err, &bytes);
                tail.extend_from_slice(&bytes);
                if tail.len() > 2 * TAIL_BYTES {
                    let cut = tail.len() - TAIL_BYTES;
                    tail.drain(..cut);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                readers_done = true;
                if outcome.is_none() {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
    let outcome = outcome.expect("the loop only ends once the command has finished");
    let text = String::from_utf8_lossy(&tail[tail.len().saturating_sub(TAIL_BYTES)..]).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n");
    Ok(Ran { outcome, code, tail })
}

pub(crate) fn run_process(cmd: &mut Proc, timeout: Option<std::time::Duration>) -> std::io::Result<Outcome> {
    Ok(run_status(cmd, timeout)?.0)
}

/// The outcome and the exit status.
fn run_status(cmd: &mut Proc, timeout: Option<std::time::Duration>) -> std::io::Result<(Outcome, Option<i32>)> {
    let mut child = trimtest_core::proc::Group::spawn(cmd)?;
    let ended = |status: std::process::ExitStatus| (if status.success() { Outcome::Passed } else { Outcome::Failed }, status.code());
    let Some(limit) = timeout else {
        return Ok(ended(child.wait()?));
    };
    let deadline = std::time::Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(ended(status));
        }
        if std::time::Instant::now() >= deadline {
            child.kill_tree();
            return Ok((Outcome::TimedOut, None));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_or_unset_timeout_means_no_limit() {
        assert_eq!(limit(None), None);
        assert_eq!(limit(Some(0)), None);
        assert_eq!(limit(Some(30)), Some(std::time::Duration::from_secs(30)));
    }
}
