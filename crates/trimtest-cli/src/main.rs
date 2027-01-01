mod cmd;
mod signals;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;
use trimtest_core::select::Tier;

use cmd::record::RecordOpts;
use cmd::run::RunCmdOpts;
use cmd::select::SelectOpts;
use cmd::verify::VerifyOpts;

// The Linux releases are musl builds, and musl's own allocator is slow when several threads allocate, as they do to read files. The
// `override` feature in Cargo.toml gives the C parsers this one too.
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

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
pub(crate) enum TierArg {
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
pub(crate) struct Scope {
    /// Only these projects (substring of the name shown by `detect`, e.g. `pytest@api`); repeatable.
    #[arg(long = "project", alias = "only")]
    pub(crate) project: Vec<String>,
    /// Run only shard `i` of `n` (e.g. `2/4`): tests with a recorded duration (`record --coverage`) are balanced by it, the rest split by a stable hash of their path; every shard job must use the same map.
    #[arg(long)]
    pub(crate) shard: Option<String>,
    /// Run everything when a changed file is not known to affect any test (also `on_unobserved = "full"`).
    #[arg(long)]
    pub(crate) strict: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Format {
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
        /// Still an error when every unit of a runner fails and none is measured.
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
        /// With --coverage: measure up to N test units at once (default 1). For runners whose measurements cannot
        /// disturb each other (Jest, Vitest, Mocha, node:test, pytest, Go, shell tests); the others still go one at a time. Only
        /// use it when the tests themselves can run at the same time: no shared port, database or file.
        #[arg(long, value_name = "N", requires = "coverage", default_value_t = 1, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..))]
        jobs: usize,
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
        /// Also print how much recorded test time the selection skips (needs a recording with durations).
        #[arg(long)]
        estimate: bool,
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
        /// Re-run a failing test unit alone up to this many times; one that then passes is reported as FLAKY and
        /// counts as passed, one that fails every attempt is a real failure. Overrides `[flaky] retries`; 0 = off.
        #[arg(long, value_name = "N")]
        retries: Option<u32>,
        /// Run up to N independent test batches at once (default 1: one at a time, as before). Each batch's output
        /// is held and printed in the usual order, and the selection and exit code do not change. Runners that
        /// share one build directory may still wait for each other.
        #[arg(long, value_name = "N", default_value_t = 1, value_parser = clap::builder::RangedU64ValueParser::<usize>::new().range(1..))]
        jobs: usize,
        /// Write a JUnit XML report of the run to this path: one testsuite per adapter, one testcase per selected
        /// test (a failure carries the exit status and the end of the output), for CI dashboards.
        #[arg(long, value_name = "PATH")]
        junit: Option<std::path::PathBuf>,
        /// Skip a test unit that already passed under the same recorded inputs (its test file, every file it
        /// executed, and its runner command), and was selected only by that recording. A test also picked by a
        /// `[map]` rule, a directory or name rule, or a static edge always runs. Reported as cached. Failures are never skipped. Also set by
        /// `[cache] reuse_results` in trimtest.toml. Has no effect with --full, --dry-run or --tier static.
        #[arg(long)]
        reuse_results: bool,
        /// OPT-IN AND UNSOUND: run the best-ranked selected tests that fit this recorded time (`10m`, `90s`, or a
        /// bare number of seconds) and drop the rest. Dropped tests are not run; the run prints NOT SOUND (and writes
        /// it to the JUnit report) and never exits 0 because of them. Rank 0 and unskippable tests always run.
        /// Needs recorded durations (`record --coverage`).
        #[arg(long, value_name = "DURATION")]
        budget: Option<String>,
        /// Acknowledge an unsound budgeted run under CI (`CI=true`), which `--budget` otherwise refuses.
        #[arg(long, requires = "budget")]
        budget_ack: bool,
        #[arg(long, value_enum, default_value = "auto")]
        tier: TierArg,
        #[command(flatten)]
        scope: Scope,
    },
    /// Mutate the changed code and check that the selected tests catch it (needs a baseline, like `select`).
    Verify {
        /// Compare against a git ref instead of the recorded map.
        #[arg(long)]
        base: Option<String>,
        /// How many mutations to try, picked at random from the changed lines of changed source files.
        #[arg(long, default_value_t = 10, value_name = "N")]
        mutations: usize,
        /// Seed for picking mutations; the same seed on the same change picks the same ones.
        #[arg(long, default_value_t = 0)]
        seed: u64,
        /// Kill a runner command (and everything it started) after this many seconds; that mutation is
        /// reported INCONCLUSIVE. Overrides `timeout` in trimtest.toml; default 600; 0 means no limit.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
        #[arg(long, value_enum, default_value = "auto")]
        tier: TierArg,
        #[command(flatten)]
        scope: Scope,
    },
    /// Share the recorded baseline between machines: save it to, or restore it from, a directory or http(s) URL.
    Cache {
        #[command(subcommand)]
        cmd: cmd::cache::CacheCmd,
    },
    /// Say why a test was (or was not) selected in the last run.
    Explain {
        /// A test file (why it was or was not selected) or a changed source file (which tests it pulled in).
        #[arg(required_unless_present = "hubs", conflicts_with = "hubs")]
        test: Option<String>,
        /// Instead of one test: the changed files that selected the most tests, and the chain that does it.
        #[arg(long, value_name = "N", num_args = 0..=1, default_missing_value = "10")]
        hubs: Option<usize>,
        /// Draw the edges that selected the test (changed files to the test) as a graph: dot, mermaid or html. Capped at 200 nodes.
        #[arg(long, value_name = "FORMAT", value_enum, conflicts_with_all = ["hubs", "json"])]
        graph: Option<cmd::explain_graph::GraphFormat>,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
        /// Recompute against this git ref instead of reading the last `select`/`run`.
        #[arg(long)]
        base: Option<String>,
    },
}

fn main() {
    signals::install();
    let code = match signals::unless_interrupted(real_main(), signals::received()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("trimtest: {e:#}");
            2
        }
    };
    signals::exit(code);
}

/// Output verbosity chosen on the command line.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Quiet,
    Normal,
    Verbose,
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let level = if cli.quiet {
        Level::Quiet
    } else if cli.verbose {
        Level::Verbose
    } else {
        Level::Normal
    };
    let root = match cli.root {
        Some(r) => r,
        None => std::env::current_dir()?,
    };
    let root = dunce::canonicalize(&root).with_context(|| format!("cannot open {}", root.display()))?;
    // These only report, so a reader that stops early (`| head`) may end them. Not `run`, `record` or `verify`:
    // those have runners to stop and files to restore.
    #[cfg(unix)]
    if matches!(cli.cmd, Cmd::Schema | Cmd::Check | Cmd::Detect | Cmd::Select { .. } | Cmd::Explain { .. }) {
        // SAFETY: restores the default action before this command has started any thread.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
    match cli.cmd {
        Cmd::Init => cmd::init::init(&root),
        Cmd::Schema => {
            println!("{}", serde_json::to_string_pretty(&trimtest_core::config::json_schema())?);
            Ok(())
        }
        Cmd::Check => cmd::inspect::check(&root),
        Cmd::Detect => cmd::inspect::detect(&root),
        Cmd::Record { run, coverage, lenient, remeasure, update_if_green, timeout, jobs } => {
            cmd::record::record(&root, RecordOpts { run_first: run, coverage, lenient, remeasure, update_if_green, timeout, jobs }, level)
        }
        Cmd::Select { base, full, json, paths, tier, format, estimate, exit_code, scope } => {
            cmd::select::select_cmd(&root, SelectOpts { base, full, json, paths, tier, format, estimate, exit_code, scope }, level)
        }
        Cmd::Run { base, full, dry_run, timeout, total_timeout, retries, jobs, junit, reuse_results, budget, budget_ack, tier, scope } => {
            cmd::run::run_cmd(&root, RunCmdOpts { base, full, dry_run, timeout, total_timeout, tier, scope, retries, jobs, junit, reuse_results, budget, budget_ack }, level)
        }
        Cmd::Verify { base, mutations, seed, timeout, json, tier, scope } => cmd::verify::verify_cmd(&root, VerifyOpts { base, mutations, seed, timeout, json, tier, scope }, level),
        Cmd::Cache { cmd } => cmd::cache::cache_cmd(&root, cmd),
        Cmd::Explain { test, hubs, graph, json, base } => match (graph, hubs) {
            (Some(format), _) => cmd::explain_graph::graph(&root, test.as_deref().unwrap_or_default(), format, base),
            (None, Some(n)) => cmd::explain::hubs(&root, n, json, base),
            (None, None) => cmd::explain::explain(&root, test.as_deref().unwrap_or_default(), json, base),
        },
    }
}
