use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use trimfuzz::config::{Config, Network, Target, FILE_NAME};
use trimfuzz::engine::{describe, fuzz, Options, Summary};
use trimfuzz::minimize::minimize;
use trimfuzz::oracle::{Failure, Oracle};
use trimfuzz::runner::{Outcome, Run, Runner};
use trimfuzz::sandbox::Base;
use trimfuzz::store::{Saved, Store};
use trimfuzz::{discover, network};

/// Find crashes, hangs and runaway memory in your own programs by sending them varied and broken input.
///
/// Only programs listed in trimfuzz.toml are run. Use it on software that you own or may test.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The config file
    #[arg(long, global = true, default_value = FILE_NAME)]
    config: PathBuf,
    /// Let the programs use the network, also when the config does not
    #[arg(long, global = true)]
    allow_network: bool,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Read a program's --help and print config for it
    Discover {
        /// The program, and a subcommand if it has any
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Fuzz the targets in the config. Exits with 1 when something failed
    Fuzz {
        /// Targets to fuzz [default: all]
        targets: Vec<String>,
        /// Seconds for each target
        #[arg(long, default_value_t = 60)]
        time: u64,
        /// Runs at the same time [default: half of the processors]
        #[arg(long)]
        jobs: Option<usize>,
        /// Start of the random numbers. With --jobs 1, the same seed tries the same inputs [default: the time]
        #[arg(long)]
        seed: Option<u64>,
        /// Print the result as JSON
        #[arg(long)]
        json: bool,
    },
    /// Run a saved failure again. Exits with 1 when it still fails
    Replay {
        target: String,
        /// The failure, or the start of an input's hash in the log [default: every saved failure of the target]
        input: Option<String>,
    },
    /// Make the input of a saved failure smaller
    Minimize {
        target: String,
        failure: String,
        /// Stop after this many seconds
        #[arg(long, default_value_t = 120)]
        time: u64,
    },
    /// List the saved failures
    Report {
        /// Print them as JSON
        #[arg(long)]
        json: bool,
    },
}

static STOP: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("trimfuzz: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// `false` when a program failed.
fn run(cli: Cli) -> Result<bool> {
    if let Cmd::Discover { command } = &cli.command {
        let dir = std::env::current_dir()?;
        let help = discover::help_of(command, &dir).with_context(|| format!("cannot run `{} --help`", command.join(" ")))?;
        print!("{}", discover::propose(command, &help));
        return Ok(true);
    }
    let config = Config::load(&cli.config)?;
    if let Cmd::Report { json } = cli.command {
        return report(&config, json).map(|_| true);
    }
    // Before the signal handler, which starts a thread.
    if config.network == Network::None && !cli.allow_network {
        network::cut_off()?;
    }
    ctrlc::set_handler(|| STOP.store(true, Ordering::SeqCst))?;
    match cli.command {
        Cmd::Fuzz { targets, time, jobs, seed, json } => {
            let half = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
            let clock = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
            fuzz_all(&config, &targets, &Options { time: Duration::from_secs(time), jobs: jobs.unwrap_or(half), seed: seed.unwrap_or(clock) }, json)
        }
        Cmd::Replay { target, input } => replay(&config, config.target(&target)?, input),
        Cmd::Minimize { target, failure, time } => shrink(&config, config.target(&target)?, &failure, Duration::from_secs(time)),
        Cmd::Discover { .. } | Cmd::Report { .. } => unreachable!("handled above"),
    }
}

fn fuzz_all(config: &Config, names: &[String], options: &Options, json: bool) -> Result<bool> {
    let targets: Vec<&Target> = if names.is_empty() { config.targets.iter().collect() } else { names.iter().map(|n| config.target(n)).collect::<Result<_>>()? };
    if targets.is_empty() {
        bail!("the config has no targets. `trimfuzz discover <program>` proposes some");
    }
    let mut all = Vec::new();
    for target in targets {
        if STOP.load(Ordering::SeqCst) {
            break;
        }
        eprintln!("{}: fuzzing for {} s, seed {}", target.name, options.time.as_secs(), options.seed);
        let summary = fuzz(config, target, options, &STOP).with_context(|| format!("target `{}`", target.name))?;
        if !json {
            print_summary(&summary);
        }
        all.push(summary);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&all)?);
    }
    Ok(all.iter().all(|s| s.failures.is_empty()))
}

fn print_summary(s: &Summary) {
    println!("{}: {} runs in {:.0} s, {} inputs kept, {} failures", s.target, s.runs, s.seconds, s.corpus, s.failures.len());
    if s.refused > 0 {
        println!("  {} inputs could not be passed to the program", s.refused);
    }
    if s.unconfirmed > 0 {
        println!("  {} hangs or memory failures did not repeat, and were left out", s.unconfirmed);
    }
    for f in &s.failures {
        print_failure(&f.saved, &format!("{}, {} times", if f.new { "new" } else { "known" }, f.times));
    }
}

fn print_failure(f: &Saved, note: &str) {
    println!("  {} ({note}{}): {}", f.id, if f.repeats { "" } else { ", did not repeat" }, f.failure.signature);
    println!("    {} bytes, {} ms. Run it again: {}", f.size, f.ms, f.replay);
}

fn report(config: &Config, json: bool) -> Result<()> {
    let mut all = Vec::new();
    for target in &config.targets {
        all.extend(Store::open(config, target)?.failures()?);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&all)?);
    } else {
        println!("{} saved failures", all.len());
        all.iter().for_each(|f| print_failure(f, &f.target));
    }
    Ok(())
}

/// Runs an input in a new folder. `None` when the system cannot pass it on.
fn once(runner: &Runner, base: &Base, input: &[u8]) -> Result<Option<Run>> {
    match runner.run(base.copy()?.path(), input)? {
        Outcome::Ran(run) => Ok(Some(run)),
        Outcome::Refused(_) => Ok(None),
        Outcome::Stopped => bail!("stopped"),
    }
}

fn replay(config: &Config, target: &Target, input: Option<String>) -> Result<bool> {
    let store = Store::open(config, target)?;
    let names = match input {
        Some(name) => vec![name],
        None => store.failures()?.into_iter().map(|f| f.id).collect(),
    };
    let (runner, base, oracle) = (Runner::new(config, target, &STOP), Base::prepare(config, target)?, Oracle::new(target)?);
    let mut fine = true;
    for name in names {
        let input = store.find(target, config.limits_of(target).max_input, &name)?;
        let run = once(&runner, &base, &input)?.context("the system cannot pass this input to the program")?;
        match oracle.judge(&run) {
            None => println!("{name}: no failure"),
            Some(f) => {
                fine = false;
                let shown = describe(target, f, &run, input.len(), true);
                println!("{name}: {} ({}) after {} ms", shown.failure.kind.name(), shown.failure.signature, shown.ms);
                println!("{}", shown.output.trim_end());
            }
        }
    }
    Ok(fine)
}

fn shrink(config: &Config, target: &Target, id: &str, time: Duration) -> Result<bool> {
    let store = Store::open(config, target)?;
    let saved = store.failures()?.into_iter().find(|f| f.id == id).with_context(|| format!("no failure is called `{id}`"))?;
    let (runner, base, oracle) = (Runner::new(config, target, &STOP), Base::prepare(config, target)?, Oracle::new(target)?);
    let same = |f: Option<Failure>| f.as_ref() == Some(&saved.failure);
    let before = store.failing_input(id)?;
    let size = before.len();
    let deadline = Instant::now() + time;
    if !once(&runner, &base, &before)?.is_some_and(|r| same(oracle.judge(&r))) {
        bail!("{id} does not fail this way any more");
    }
    let least = minimize(before, deadline, |input| Ok(once(&runner, &base, input)?.is_some_and(|r| same(oracle.judge(&r)))))?;
    store.save(&Saved { size: least.len(), ..saved }, &least)?;
    let path: &Path = &store.folder.join("failures").join(id).join("input");
    println!("{id}: from {size} to {} bytes, in {}", least.len(), path.display());
    Ok(true)
}
