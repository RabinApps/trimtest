use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};
use std::process::Command as Proc;
use trimtest_core::adapter::join;
use trimtest_core::config::Config;
use trimtest_core::map::{load_failed, load_failed_checked, save_failed};

/// Selected tests per runner invocation; keeps command lines far below OS limits.
const CHUNK: usize = 100;
use trimtest_core::map::RecEntry;
use trimtest_core::select::{full_selection, git_changes, scan, select, Baseline, Tier};
use trimtest_core::{Adapter, Map, Selection};

#[derive(Parser)]
#[command(name = "trimtest", version, about = "Run only the tests a change can reach, across languages.")]
struct Cli {
    /// Repository root (default: current directory).
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    /// Print more: the changed files and per-test timing.
    #[arg(long, global = true)]
    verbose: bool,
    /// Print less: only the summary lines.
    #[arg(long, global = true, conflicts_with = "verbose")]
    quiet: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum TierArg {
    /// Use recorded coverage where a valid recording exists, else the static graph.
    Auto,
    /// Ignore recordings; import graph only.
    Static,
}

impl From<TierArg> for Tier {
    fn from(t: TierArg) -> Tier {
        match t {
            TierArg::Auto => Tier::Auto,
            TierArg::Static => Tier::Static,
        }
    }
}

/// Narrowing and strictness shared by `select` and `run`.
#[derive(clap::Args, Clone, Default)]
struct Scope {
    /// Only these projects (substring of the name shown by `detect`, e.g. `pytest@api`); repeatable.
    #[arg(long = "project", alias = "only")]
    project: Vec<String>,
    /// Run only shard `i` of `n` (e.g. `2/4`): selected tests are split by a stable hash of their path.
    #[arg(long)]
    shard: Option<String>,
    /// Run everything when a changed file is not known to affect any test (also `on_unobserved = "full"`).
    #[arg(long)]
    strict: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    Text,
    Json,
    /// Append `any`, `count` and a `matrix` of {adapter, cwd, command} to `$GITHUB_OUTPUT` (and print the text form).
    Github,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate trimtest.toml and report what would be detected.
    Check,
    /// Create trimtest.toml and ignore .trimtest/.
    Init,
    /// Print the JSON Schema of trimtest.toml (for editors and agents).
    Schema,
    /// List detected test projects and how many tests each tracks.
    Detect,
    /// Record the current tree as the baseline (optionally after a full green run).
    Record {
        /// Run the full test suites first and only record when they pass.
        #[arg(long)]
        run: bool,
        /// Also measure what each test executes (per-test coverage) for precise selection.
        /// Implies running every test unit individually; fails if any test fails.
        #[arg(long)]
        coverage: bool,
        /// With --coverage: keep going when a test unit fails when run alone (order-dependent
        /// tests, for example). Those units are not measured and keep using the static graph.
        #[arg(long)]
        lenient: bool,
        /// Measure every test again instead of keeping recordings that are still valid.
        #[arg(long)]
        remeasure: bool,
        /// Run the affected tests first and re-record only if they all pass.
        #[arg(long, conflicts_with = "run")]
        update_if_green: bool,
        /// Kill a runner command (and everything it started) after this many seconds. A test whose
        /// measurement times out is not recorded and keeps using the static graph. Overrides `timeout`
        /// in trimtest.toml; 0 means no limit.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
    },
    /// Print the tests affected by the current changes.
    Select {
        /// Compare against a git ref instead of the recorded map.
        #[arg(long)]
        base: Option<String>,
        /// Select everything.
        #[arg(long)]
        full: bool,
        #[arg(long)]
        json: bool,
        /// Print only test paths, one per line (for scripting).
        #[arg(long)]
        paths: bool,
        #[arg(long, value_enum, default_value = "auto")]
        tier: TierArg,
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
        /// Exit 1 when any test is selected; else 3 when the selection is uncertain (a selected test cannot
        /// be run, or a changed file is not known to affect any test); else 0. Like `git diff --exit-code`.
        #[arg(long)]
        exit_code: bool,
        #[command(flatten)]
        scope: Scope,
    },
    /// Select, then run the affected tests with each project's native runner.
    Run {
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        full: bool,
        /// Print the commands without running them.
        #[arg(long)]
        dry_run: bool,
        /// Kill a runner command after this many seconds, with everything it started; its tests
        /// count as failed. Overrides `timeout` in trimtest.toml; 0 means no limit.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Stop the whole run after this many seconds: the command in flight is killed, the rest are
        /// not started, and their tests count as failed. Overrides `total_timeout`; 0 means no limit.
        #[arg(long, value_name = "SECONDS")]
        total_timeout: Option<u64>,
        #[arg(long, value_enum, default_value = "auto")]
        tier: TierArg,
        #[command(flatten)]
        scope: Scope,
    },
    /// Say why a test was (or was not) selected in the last run.
    Explain { test: String },
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("trimtest: {e:#}");
        std::process::exit(2);
    }
}

/// Output verbosity chosen on the command line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Quiet,
    Normal,
    Verbose,
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let level = if cli.quiet { Level::Quiet } else if cli.verbose { Level::Verbose } else { Level::Normal };
    let root = match cli.root {
        Some(r) => r,
        None => std::env::current_dir()?,
    };
    let root = dunce::canonicalize(&root).with_context(|| format!("cannot open {}", root.display()))?;
    match cli.cmd {
        Cmd::Init => init(&root),
        Cmd::Schema => {
            println!("{}", serde_json::to_string_pretty(&trimtest_core::config::json_schema())?);
            Ok(())
        }
        Cmd::Check => check(&root),
        Cmd::Detect => detect(&root),
        Cmd::Record { run, coverage, lenient, remeasure, update_if_green, timeout } => record(&root, RecordOpts { run_first: run, coverage, lenient, remeasure, update_if_green, timeout }, level),
        Cmd::Select { base, full, json, paths, tier, format, exit_code, scope } => {
            let Computed { adapters, sel, .. } = compute(&root, base, full, tier.into(), &scope)?;
            write_last(&root, &sel);
            let format = if json { Format::Json } else { format };
            let reasons = uncertainty(&adapters, &sel);
            if format == Format::Json {
                println!("{}", serde_json::to_string_pretty(&selection_json(&sel, &reasons)?)?);
            } else if paths {
                for a in &sel.adapters {
                    for t in &a.selected {
                        println!("{}", t.test);
                    }
                }
            } else {
                print_selection(&sel, level);
            }
            if format == Format::Github {
                github_output(&adapters, &sel)?;
            }
            if format != Format::Json {
                for r in &reasons {
                    eprintln!("trimtest: uncertain: {r}");
                }
            }
            if exit_code {
                let code = select_exit_code(&sel, !reasons.is_empty());
                if code != 0 {
                    std::process::exit(code);
                }
            }
            Ok(())
        }
        Cmd::Run { base, full, dry_run, timeout, total_timeout, tier, scope } => {
            let cfg = Config::load(&root)?;
            let timeout = limit(timeout.or(cfg.timeout));
            let total = limit(total_timeout.or(cfg.total_timeout));
            let Computed { adapters, sel, base_id } = compute(&root, base, full, tier.into(), &scope)?;
            // A dry run or a narrowed run must not rewrite what `explain` and the retry list describe.
            if !dry_run {
                write_last(&root, &sel);
            }
            print_selection(&sel, level);
            let partial = scope.shard.is_some() || !scope.project.is_empty();
            let code = run_selection(&RunOpts { root: &root, adapters: &adapters, sel: &sel, dry_run, base_id: &base_id, partial, level, timeout, total })?;
            std::process::exit(code);
        }
        Cmd::Explain { test } => explain(&root, &test),
    }
}

/// `trimtest check`: load and validate the config, then show what detection finds.
fn check(root: &Path) -> Result<()> {
    let p = root.join("trimtest.toml");
    let cfg = Config::load(root)?;
    if p.exists() {
        println!("{}: ok", p.display());
    } else {
        println!("no trimtest.toml (defaults apply)");
    }
    let adapters = trimtest_adapters::detect(root, &cfg);
    if adapters.is_empty() {
        bail!("no supported test project found under {}", root.display());
    }
    for a in &adapters {
        println!("  {}", a.name());
    }
    for (k, v) in &cfg.runner {
        if !["python", "js", "jest", "vitest", "playwright", "mocha", "node-test", "bun", "deno", "cypress", "wdio", "ruby", "rspec", "minitest", "php", "phpunit", "pest", "sql", "pg_prove", "psql", "xcode", "xcodebuild"].contains(&k.as_str()) {
            eprintln!("trimtest: warning: [runner] key `{k}` is not used (python, js, jest, vitest, playwright, mocha, node-test, bun, deno, cypress, wdio, ruby, rspec, minitest, php, phpunit, pest, sql, pg_prove, psql, xcode, xcodebuild); value `{v}` ignored");
        }
    }
    Ok(())
}

/// Write `any`, `count` and `matrix` for GitHub Actions (`needs.x.outputs.matrix` with `fromJSON`).
fn github_output(adapters: &[Box<dyn Adapter>], sel: &Selection) -> Result<()> {
    let mut matrix = Vec::new();
    let mut count = 0;
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        let full = s.full.is_some();
        // Nothing to run: a project with no tests (a nested example package) would make runners like
        // pytest exit with "no tests ran", which is not a failure of the code under test.
        if (!full && tests.is_empty()) || s.total_tests == 0 {
            continue;
        }
        count += if full { s.total_tests } else { tests.len() };
        for batch in if full { vec![Vec::new()] } else { tests.chunks(CHUNK).map(|c| c.to_vec()).collect() } {
            for c in a.run_commands(&batch, full) {
                matrix.push(serde_json::json!({ "adapter": a.name(), "cwd": if c.cwd.is_empty() { ".".to_string() } else { c.cwd.clone() }, "command": c.argv.join(" ") }));
            }
        }
    }
    let body = format!("any={}\ncount={}\nmatrix={}\n", count > 0, count, serde_json::to_string(&serde_json::json!({ "include": matrix }))?);
    match std::env::var("GITHUB_OUTPUT") {
        Ok(path) if !path.is_empty() => {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).create(true).open(&path).with_context(|| format!("cannot write {path}"))?;
            f.write_all(body.as_bytes())?;
        }
        _ => print!("{body}"),
    }
    Ok(())
}

/// Keep only adapters matching `--project`, then split the selected tests into `--shard i/n`.
fn narrow(adapters: Vec<Box<dyn Adapter>>, mut sel: Selection, scope: &Scope) -> Result<(Vec<Box<dyn Adapter>>, Selection)> {
    let mut adapters = adapters;
    if !scope.project.is_empty() {
        let keep: Vec<bool> = adapters.iter().map(|a| scope.project.iter().any(|p| a.name().contains(p.as_str()))).collect();
        if !keep.iter().any(|k| *k) {
            bail!("--project {:?} matches none of: {}", scope.project, adapters.iter().map(|a| a.name()).collect::<Vec<_>>().join(", "));
        }
        let mut it = keep.iter();
        adapters.retain(|_| *it.next().unwrap());
        let mut it = keep.iter();
        sel.adapters.retain(|_| *it.next().unwrap());
    }
    if let Some(spec) = &scope.shard {
        let (i, n) = spec.split_once('/').and_then(|(i, n)| Some((i.trim().parse::<usize>().ok()?, n.trim().parse::<usize>().ok()?))).filter(|(i, n)| *n >= 1 && *i >= 1 && i <= n).with_context(|| format!("--shard expects `i/n` with 1 <= i <= n, got `{spec}`"))?;
        for a in &mut sel.adapters {
            // A shard lists its tests explicitly; a full run becomes the explicit list of every test.
            a.full = None;
            a.selected.retain(|t| (trimtest_core::hash_str(&t.test).bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize))) % n == i - 1);
        }
    }
    Ok((adapters, sel))
}

/// Selection plus the baseline id failures are scoped to.
struct Computed {
    adapters: Vec<Box<dyn Adapter>>,
    sel: Selection,
    base_id: String,
}

fn compute(root: &Path, base: Option<String>, full: bool, tier: Tier, scope: &Scope) -> Result<Computed> {
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    if adapters.is_empty() {
        bail!("no supported test project found under {} (looked for pytest, jest, vitest, playwright, mocha, node:test, bun, deno, cypress, webdriverio, cargo, go, flutter/dart, gradle/maven, swiftpm, Xcode projects, zig, pgTAP/psql scripts)", root.display());
    }
    let map = Map::load(root)?;
    warn_if_stale(root, map.as_ref());
    let sc = scan(root, &adapters, &cfg, map.as_ref())?;
    let (sel, base_id) = if full {
        (full_selection(&sc, &adapters, "--full requested"), "full".to_string())
    } else if let Some(b) = base {
        let baseline = git_changes(root, &b)?;
        let (merge_base, recorded) = match (&baseline, map.as_ref()) {
            // A recording describes execution at the commit it was made; against another base it can
            // miss dependencies added since. Use it only when the base is exactly that commit.
            (Baseline::Git { merge_base, .. }, Some(m)) if m.commit == *merge_base => (merge_base.clone(), Some(m)),
            (Baseline::Git { merge_base, .. }, Some(m)) => {
                if !m.rec.is_empty() {
                    eprintln!("trimtest: warning: recordings were made at {} but the base is {}; using the static graph", m.commit.chars().take(10).collect::<String>(), merge_base.chars().take(10).collect::<String>());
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
    if (scope.strict || cfg.on_unobserved == trimtest_core::config::OnUnobserved::Full) && !sel.unobserved.is_empty() && sel.adapters.iter().all(|a| a.full.is_none()) {
        eprintln!("trimtest: strict: {} changed file(s) are not known to affect any test (e.g. {}); running everything", sel.unobserved.len(), sel.unobserved[0]);
        let mut all = full_selection(&sc, &adapters, "strict: a change is not known to affect any test");
        all.changed = sel.changed.clone();
        all.unobserved = sel.unobserved.clone();
        sel = all;
        if base_id.is_empty() {
            base_id = "full".to_string();
        }
    }
    let (adapters, sel) = narrow(adapters, sel, scope)?;
    Ok(Computed { adapters, sel, base_id })
}

/// A map recorded long before HEAD describes a very different tree; say so once.
fn warn_if_stale(root: &Path, map: Option<&Map>) {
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

/// Remember the selection for `explain`. Best effort: a read-only checkout must not break `select`.
fn write_last(root: &Path, sel: &Selection) {
    if let Ok(json) = serde_json::to_string_pretty(sel) {
        let _ = trimtest_core::map::write_atomic(&Map::dir(root).join("last-selection.json"), json.as_bytes());
    }
}

fn print_selection(sel: &Selection, level: Level) {
    println!("trimtest: baseline {} · {} changed file(s)", sel.baseline, sel.changed.len());
    if level == Level::Verbose {
        for c in &sel.changed {
            println!("  changed: {c}");
        }
    }
    for a in &sel.adapters {
        match &a.full {
            Some(r) => println!("\n{}: FULL RUN, {} tests ({r})", a.adapter, a.total_tests),
            None => {
                println!("\n{}: {} of {} tests selected", a.adapter, a.selected.len(), a.total_tests);
                if level != Level::Quiet {
                    for t in &a.selected {
                        println!("  {}  [{}]", t.test, t.reason);
                    }
                }
            }
        }
    }
    if !sel.unobserved.is_empty() && level != Level::Quiet {
        println!("\nchanged files no test is known to reach:");
        for u in &sel.unobserved {
            println!("  {u}");
        }
    }
}

/// `0` and unset both mean "no limit".
fn limit(secs: Option<u64>) -> Option<std::time::Duration> {
    secs.filter(|s| *s > 0).map(std::time::Duration::from_secs)
}

enum Outcome {
    Passed,
    Failed,
    TimedOut,
}

/// Run one runner command, killing it and everything it started once `timeout` passes. The child stays
/// in our process group (Unix) or console (Windows) so Ctrl-C still reaches it.
fn run_command(argv: &[String], dir: &Path, timeout: Option<std::time::Duration>) -> std::io::Result<Outcome> {
    run_process(&mut trimtest_core::proc::command(argv, dir), timeout)
}

fn run_process(cmd: &mut Proc, timeout: Option<std::time::Duration>) -> std::io::Result<Outcome> {
    let mut child = trimtest_core::proc::Group::spawn(cmd)?;
    let Some(limit) = timeout else {
        return Ok(if child.wait()?.success() { Outcome::Passed } else { Outcome::Failed });
    };
    let deadline = std::time::Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(if status.success() { Outcome::Passed } else { Outcome::Failed });
        }
        if std::time::Instant::now() >= deadline {
            child.kill_tree();
            return Ok(Outcome::TimedOut);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Why a selection may be missing tests (empty = nothing is in doubt): selected tests no runner can run
/// here, and changed files no test is known to reach (unless everything is selected anyway).
fn uncertainty(adapters: &[Box<dyn Adapter>], sel: &Selection) -> Vec<String> {
    let mut out = Vec::new();
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        if (s.full.is_none() && tests.is_empty()) || s.total_tests == 0 {
            continue;
        }
        let missing = a.unrunnable(&tests);
        if !missing.is_empty() {
            out.push(format!("{} selected test(s) cannot be run by {}: {}", missing.len(), a.name(), missing.join(", ")));
        }
    }
    if !sel.unobserved.is_empty() && sel.adapters.iter().all(|a| a.full.is_none()) {
        out.push(format!("{} changed file(s) are not known to affect any test: {}", sel.unobserved.len(), sel.unobserved.join(", ")));
    }
    out
}

/// The selection as JSON, plus `uncertain` and `uncertain_reasons` (see [`uncertainty`]).
fn selection_json(sel: &Selection, reasons: &[String]) -> Result<serde_json::Value> {
    let mut v = serde_json::to_value(sel)?;
    if let Some(o) = v.as_object_mut() {
        o.insert("uncertain".into(), serde_json::json!(!reasons.is_empty()));
        o.insert("uncertain_reasons".into(), serde_json::json!(reasons));
    }
    Ok(v)
}

/// `select --exit-code`: 1 when anything is selected (this outranks uncertainty, as `run`'s 1 outranks 3),
/// else 3 when the selection is uncertain, else 0.
fn select_exit_code(sel: &Selection, uncertain: bool) -> i32 {
    if sel.adapters.iter().any(|a| !a.selected.is_empty() || a.full.is_some()) {
        1
    } else if uncertain {
        3
    } else {
        0
    }
}

/// Everything `run_selection` needs.
struct RunOpts<'a> {
    root: &'a Path,
    adapters: &'a [Box<dyn Adapter>],
    sel: &'a Selection,
    dry_run: bool,
    base_id: &'a str,
    /// A narrowed run (--project/--shard) only knows its own part of the failure list.
    partial: bool,
    level: Level,
    /// Per-command limit.
    timeout: Option<std::time::Duration>,
    /// Limit for the whole run.
    total: Option<std::time::Duration>,
}

/// Exit codes: 0 all passed, 1 a runner failed, 3 something selected could not be run.
/// (2 is reserved for trimtest's own errors.)
fn run_selection(o: &RunOpts) -> Result<i32> {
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
                        eprintln!("trimtest: `{}` ran longer than {}s and was killed (with everything it started); its tests count as failed", c.argv.join(" "), budget.map(|t| t.as_secs()).unwrap_or(0));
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
            eprintln!("trimtest: warning: could not save the failed-test list ({e:#}); the next run will not retry these first: {}", if all.is_empty() { "(none failed)".to_string() } else { all.join(", ") });
        }
    }
    if !dry_run && level != Level::Quiet {
        println!("\ntrimtest: finished in {:.1}s", started.elapsed().as_secs_f64());
        for (name, d) in &timings {
            println!("  {name}: {:.1}s", d.as_secs_f64());
        }
    }
    Ok(if any_fail { 1 } else if uncertain { 3 } else { 0 })
}

/// The flags of `trimtest record`.
struct RecordOpts {
    run_first: bool,
    coverage: bool,
    lenient: bool,
    remeasure: bool,
    update_if_green: bool,
    timeout: Option<u64>,
}

fn record(root: &Path, o: RecordOpts, level: Level) -> Result<()> {
    let RecordOpts { run_first, coverage, lenient, remeasure, update_if_green, timeout } = o;
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    if adapters.is_empty() {
        bail!("no supported test project found under {}", root.display());
    }
    let old = Map::load(root)?;
    let timeout = limit(timeout.or(cfg.timeout));
    let mut run_first = run_first;
    if update_if_green {
        if old.is_some() {
            // Only the affected tests need to pass for the new baseline to be trustworthy.
            let c = compute(root, None, false, Tier::Auto, &Scope::default())?;
            print_selection(&c.sel, level);
            let code = run_selection(&RunOpts { root, adapters: &c.adapters, sel: &c.sel, dry_run: false, base_id: &c.base_id, partial: false, level, timeout, total: limit(cfg.total_timeout) })?;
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
        let code = run_selection(&RunOpts { root, adapters: &adapters, sel: &sel, dry_run: false, base_id: "", partial: false, level, timeout, total: limit(cfg.total_timeout) })?;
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
            merge_recorded(&mut reused, reuse_recordings(&o.snap, &o.rec, &adapters, &sc));
        }
        if let Some(p) = &progress {
            merge_recorded(&mut reused, reuse_recordings(&p.snap, &p.rec, &adapters, &sc));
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
        record_coverage(root, &adapters, &sc, lenient, timeout, reused, &mut checkpoint)?
    } else {
        reused
    };
    let _ = std::fs::remove_file(Map::dir(root).join("rec-progress.json"));
    // Running tests can create files (Cargo.lock, caches); baseline the tree as it is now so those
    // do not look like changes on the next `select`.
    let sc = if run_first || coverage { scan(root, &adapters, &cfg, old.as_ref())? } else { sc };
    let mut map = sc.to_map(&adapters);
    map.rec = rec;
    map.save(root)?;
    let tests: usize = sc.graphs.iter().map(|g| g.values().filter(|e| e.ex.is_test).count()).sum();
    let measured: usize = map.rec.values().map(|m| m.len()).sum();
    println!("recorded baseline: {} files, {} test units across {} project(s); {} measured ({} kept from the previous recording)", map.snap.len(), tests, adapters.len(), measured, kept);
    Ok(())
}

type Recorded = std::collections::BTreeMap<String, std::collections::BTreeMap<String, RecEntry>>;

/// Run each test unit alone under its ecosystem's coverage tooling and keep the executed files.
#[derive(serde::Serialize, serde::Deserialize)]
struct Progress {
    snap: std::collections::BTreeMap<String, String>,
    rec: Recorded,
}

fn merge_recorded(into: &mut Recorded, from: Recorded) {
    for (adapter, tests) in from {
        into.entry(adapter).or_default().extend(tests);
    }
}

/// Recordings from an earlier snapshot (`snap`, `rec`) that are still valid for the current tree:
/// the test file and every file it executed are unchanged.
fn reuse_recordings(snap: &std::collections::BTreeMap<String, String>, rec: &Recorded, adapters: &[Box<dyn Adapter>], sc: &trimtest_core::select::Scan) -> Recorded {
    let mut out: Recorded = Default::default();
    for (a, graph) in adapters.iter().zip(&sc.graphs) {
        let Some(recs) = rec.get(&a.name()) else { continue };
        let tool = a.tool_version(&sc.root);
        for (test, e) in recs {
            let unchanged_test = graph.get(test).map(|g| g.ex.is_test && g.fp == e.fp).unwrap_or(false) && (e.tool.is_empty() || e.tool == tool);
            let unchanged_deps = e.files.iter().all(|f| snap.contains_key(f) && snap.get(f) == sc.snap.get(f));
            if unchanged_test && unchanged_deps {
                out.entry(a.name()).or_default().insert(test.clone(), e.clone());
            }
        }
    }
    out
}

fn record_coverage(root: &Path, adapters: &[Box<dyn Adapter>], sc: &trimtest_core::select::Scan, lenient: bool, timeout: Option<std::time::Duration>, reused: Recorded, checkpoint: &mut dyn FnMut(&Recorded)) -> Result<Recorded> {
    let scratch_root = Map::dir(root).join("tmp");
    let mut out: Recorded = reused;
    let mut failed: Vec<String> = Vec::new();
    for (a, graph) in adapters.iter().zip(&sc.graphs) {
        let tests: Vec<(&String, &trimtest_core::map::CacheEntry)> = graph.iter().filter(|(_, e)| e.ex.is_test).collect();
        let mut supported = false;
        let tool = a.tool_version(root);
        for (i, (test, entry)) in tests.iter().enumerate() {
            if out.get(&a.name()).map(|m| m.contains_key(*test)).unwrap_or(false) {
                println!("[{}/{}] {} {} (recording still valid)", i + 1, tests.len(), a.name(), test);
                continue;
            }
            let scratch = scratch_root.join(format!("{}-{}", a.name().replace(['/', '\\', '@', ':', '*', '?', '"', '<', '>', '|'], "_"), i));
            let _ = std::fs::remove_dir_all(&scratch);
            std::fs::create_dir_all(&scratch)?;
            // A unit with nothing to measure (doctest-only file, unsupported runner) keeps the static graph;
            // the others of this adapter are still measured.
            let Some(run) = a.coverage(test, root, &scratch) else { continue };
            supported = true;
            println!("[{}/{}] {} {}", i + 1, tests.len(), a.name(), test);
            (run.before)();
            let mut ok = true;
            let mut timed_out = false;
            for (cmd, env) in &run.steps {
                let dir = root.join(&cmd.cwd);
                let outcome = run_process(trimtest_core::proc::command(&cmd.argv, &dir).envs(env.iter().map(|(k, v)| (k, v))), timeout).with_context(|| format!("failed to start `{}` (is it installed?)", cmd.argv[0]))?;
                match outcome {
                    Outcome::Passed => {}
                    Outcome::Failed => {
                        ok = false;
                        break;
                    }
                    Outcome::TimedOut => {
                        timed_out = true;
                        break;
                    }
                }
            }
            if timed_out {
                // Not a success and not a failure of the test: there is no measurement, so the static graph
                // (which selects at least as much) keeps covering it.
                eprintln!("trimtest: measuring {test} ran longer than {}s and was killed (with everything it started); it is not recorded and keeps using the static graph", timeout.map(|t| t.as_secs()).unwrap_or(0));
                continue;
            }
            if !ok {
                failed.push((*test).clone());
                continue;
            }
            let mut covered = (run.parse)().with_context(|| format!("reading coverage for {test}"))?;
            if sc.sources.get(*test).map(|src| a.spawns_processes(src)).unwrap_or(false) {
                // Children are invisible to the measurement: depend on the whole project instead.
                println!("  {test} starts other processes; recording it as depending on every project file");
                covered.files = graph.keys().cloned().collect();
                covered.lines.clear();
                covered.funcs.clear();
            }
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
                while let Some(n) = stack.pop() {
                    if let Some(e) = graph.get(n) {
                        for d in &e.edges {
                            if seen.insert(d.as_str()) {
                                stack.push(d.as_str());
                            }
                        }
                    }
                }
                let keep_all = covered.extends_static;
                files.extend(seen.into_iter().filter(|f| keep_all || covered.opaque.contains(*f)).map(String::from));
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
            if files.is_empty() {
                eprintln!("  warning: no executed files recorded for {test}; it keeps using the static graph");
                continue;
            }
            if a.records_test_file() && !files.contains(test.as_str()) {
                eprintln!("  warning: the measurement of {test} does not include the test file itself (it did not run under coverage); it keeps using the static graph");
                continue;
            }
            out.entry(a.name()).or_default().insert((*test).clone(), RecEntry { fp: entry.fp.clone(), files: files.into_iter().collect(), exec, tool: tool.clone() });
            checkpoint(&out);
        }
        if !supported && !tests.is_empty() {
            println!("{}: no coverage support yet; using the static graph", a.name());
        }
    }
    let _ = std::fs::remove_dir_all(&scratch_root);
    if !failed.is_empty() {
        if lenient {
            eprintln!(
                "warning: {} test unit(s) failed when run alone (order-dependent or broken); they are not measured and use the static graph: {}",
                failed.len(),
                failed.join(", ")
            );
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

fn detect(root: &Path) -> Result<()> {
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    let sc = scan(root, &adapters, &cfg, None)?;
    for (a, g) in adapters.iter().zip(&sc.graphs) {
        let tests = g.values().filter(|e| e.ex.is_test).count();
        let edges: usize = g.values().map(|e| e.edges.len()).sum();
        println!("{:<22} {} files, {} tests, {} edges", a.name(), g.len(), tests, edges);
    }
    if adapters.is_empty() {
        println!("no supported test project found");
    }
    Ok(())
}

fn init(root: &Path) -> Result<()> {
    let cfg = root.join("trimtest.toml");
    if !cfg.exists() {
        std::fs::write(
            &cfg,
            "#:schema https://trimtest.rabinapps.com/schema/trimtest.schema.json\n# trimtest configuration (all sections optional)\n# Top-level keys must come before any [table] below.\n\n# Globs of files that are never tracked\n# ignore = [\"vendor/**\"]\n\n# What to do with a changed file no test is known to reach. The default, \"warn\", lists those files and\n# runs only the selected tests (`select --exit-code` then exits 3 when nothing else is selected).\n# \"full\" runs every test instead (the safe choice; same as --strict).\n# on_unobserved = \"full\"\n\n[full_run]\n# Extra globs that force a full run when changed\nextra = []\n\n# Changed-file glob -> test globs, for suites with no import link to app code (e.g. Playwright)\n# [map]\n# \"api/src/**\" = [\"web/e2e/**\"]\n",
        )?;
        println!("wrote trimtest.toml");
    }
    let gi = root.join(".gitignore");
    let cur = std::fs::read_to_string(&gi).unwrap_or_default();
    if !cur.lines().any(|l| l.trim() == ".trimtest/" || l.trim() == ".trimtest") {
        let sep = if cur.is_empty() || cur.ends_with('\n') { "" } else { "\n" };
        std::fs::write(&gi, format!("{cur}{sep}.trimtest/\n"))?;
        println!("added .trimtest/ to .gitignore");
    }
    println!("next: `trimtest detect`, then `trimtest record --run`");
    Ok(())
}

fn explain(root: &Path, path: &str) -> Result<()> {
    let p = Map::dir(root).join("last-selection.json");
    let text = std::fs::read_to_string(&p).with_context(|| "no previous selection; run `trimtest select` first")?;
    let sel: serde_json::Value = serde_json::from_str(&text)?;
    let path = path.trim_start_matches("./");
    let strs = |v: &serde_json::Value| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect() };
    let mut tracked = false;
    for a in sel["adapters"].as_array().into_iter().flatten() {
        for t in a["selected"].as_array().into_iter().flatten() {
            if t["test"].as_str() == Some(path) {
                let mut reasons = strs(&t["reasons"]);
                if reasons.is_empty() {
                    reasons.push(t["reason"].as_str().unwrap_or("?").to_string());
                }
                println!("{path} was SELECTED by {} ({} evidence):", a["adapter"].as_str().unwrap_or("?"), t["tier"].as_str().filter(|x| !x.is_empty()).unwrap_or("static"));
                for r in reasons {
                    println!("  - {r}");
                }
                return Ok(());
            }
        }
        tracked |= a["total_tests"].as_u64().unwrap_or(0) > 0;
    }
    // Not a selected test: maybe a changed source file. Show which tests it pulled in.
    if strs(&sel["changed"]).iter().any(|c| c == path) {
        let mut hits = Vec::new();
        for a in sel["adapters"].as_array().into_iter().flatten() {
            for t in a["selected"].as_array().into_iter().flatten() {
                let all = strs(&t["reasons"]);
                if all.iter().chain(std::iter::once(&t["reason"].as_str().unwrap_or("").to_string())).any(|r| r.contains(path)) {
                    hits.push(format!("  {}  [{}]", t["test"].as_str().unwrap_or("?"), t["reason"].as_str().unwrap_or("?")));
                }
            }
        }
        if strs(&sel["unobserved"]).iter().any(|c| c == path) {
            println!("{path} changed, but no test is known to reach it.");
        } else if hits.is_empty() {
            println!("{path} changed; it selected no test directly (see `trimtest select` for the full list).");
        } else {
            println!("{path} changed and pulled in:");
            for h in hits {
                println!("{h}");
            }
        }
        return Ok(());
    }
    if tracked {
        println!("{path} was NOT selected: nothing it depends on changed (or it is not a recognised test file; see `trimtest detect`).");
    } else {
        println!("{path}: no tests are tracked");
    }
    Ok(())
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
