use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use trimfuzz::config::{Config, Network, FILE_NAME};
use trimfuzz::engines::{self, Engine, Options, Summary};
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
    /// Print config for what can be fuzzed here, or for one program after reading its --help
    Discover {
        /// The program, and a subcommand if it has any [default: look through this folder]
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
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
        if command.is_empty() {
            let found = engines::discover(&dir)?;
            if found.is_empty() {
                bail!("found nothing here. For a program, name it: `trimfuzz discover <program>`");
            }
            print!("{found}");
            return Ok(true);
        }
        let help = discover::help_of(command, &dir).with_context(|| format!("cannot run `{} --help`", command.join(" ")))?;
        print!("{}", discover::propose(command, &help));
        return Ok(true);
    }
    let mut config = Config::load(&cli.config)?;
    // An engine may have to know: what it fuzzes can have a network of its own.
    if cli.allow_network {
        config.network = Network::Allow;
    }
    if let Cmd::Report { json } = cli.command {
        return report(&config, json).map(|_| true);
    }
    let names: &[String] = match &cli.command {
        Cmd::Fuzz { targets, .. } => targets,
        Cmd::Replay { target, .. } | Cmd::Minimize { target, .. } => std::slice::from_ref(target),
        Cmd::Discover { .. } | Cmd::Report { .. } => unreachable!("handled above"),
    };
    let mut engines: Vec<&dyn Engine> = if names.is_empty() { config.engines() } else { names.iter().map(|n| config.engines_called(n)).collect::<Result<Vec<_>>>()?.concat() };
    if let (Cmd::Replay { target, .. } | Cmd::Minimize { target, .. }, 2..) = (&cli.command, engines.len()) {
        bail!("`{target}` stands for several targets. Name one of them: {}", engines.iter().map(|e| e.name()).collect::<Vec<_>>().join(", "));
    }
    if engines.is_empty() {
        bail!("the config has no targets. `trimfuzz discover` proposes some");
    }
    let mut broken = Broken::default();
    engines.retain(|e| broken.passes(*e, e.prepare(&config)).is_some());
    if engines.is_empty() {
        return broken.end();
    }
    // Before the signal handler, which starts a thread.
    if config.network == Network::None {
        network::cut_off()?;
    }
    ctrlc::set_handler(|| STOP.store(true, Ordering::SeqCst))?;
    match cli.command {
        Cmd::Fuzz { time, jobs, seed, json, .. } => {
            let half = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
            let clock = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
            fuzz_all(&config, &engines, &Options { time: Duration::from_secs(time), jobs: jobs.unwrap_or(half), seed: seed.unwrap_or(clock) }, json, broken)
        }
        Cmd::Replay { input, .. } => replay(&config, engines[0], input.as_slice()),
        Cmd::Minimize { failure, time, .. } => shrink(&config, engines[0], &failure, Duration::from_secs(time)),
        Cmd::Discover { .. } | Cmd::Report { .. } => unreachable!("handled above"),
    }
}

fn fuzz_all(config: &Config, engines: &[&dyn Engine], options: &Options, json: bool, mut broken: Broken) -> Result<bool> {
    let mut all = Vec::new();
    for engine in engines {
        if STOP.load(Ordering::SeqCst) {
            break;
        }
        eprintln!("{}: fuzzing for {} s, seed {}", engine.name(), options.time.as_secs(), options.seed);
        let Some(summary) = broken.passes(*engine, engine.fuzz(config, options, &STOP)) else { continue };
        if !json {
            print_summary(&summary);
        }
        all.push(summary);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&all)?);
    }
    broken.end()?;
    Ok(all.iter().all(|s| s.failures.is_empty()))
}

/// Targets that could not be built or run. One of them must not keep the others from being fuzzed, nor be forgotten.
#[derive(Default)]
struct Broken(Vec<String>);

impl Broken {
    /// Says at once what went wrong.
    fn passes<T>(&mut self, engine: &dyn Engine, result: Result<T>) -> Option<T> {
        let error = match result {
            Ok(value) => return Some(value),
            Err(e) => e,
        };
        eprintln!("trimfuzz: target `{}`: {error:#}", engine.name());
        self.0.push(engine.name().into());
        None
    }

    fn end(self) -> Result<bool> {
        if !self.0.is_empty() {
            bail!("could not run {}", self.0.join(", "));
        }
        Ok(true)
    }
}

fn print_summary(s: &Summary) {
    println!("{}: {} runs in {:.0} s, {} inputs kept, {} failures", s.target, s.runs, s.seconds, s.corpus, s.failures.len());
    if s.refused > 0 {
        println!("  {} inputs could not be passed to the program", s.refused);
    }
    if s.unconfirmed > 0 {
        println!("  {} hangs or memory failures did not repeat, and were left out", s.unconfirmed);
    }
    s.notes.iter().for_each(|n| println!("  {n}"));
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
    for engine in config.engines() {
        all.extend(Store::open(config, engine.name())?.failures()?);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&all)?);
    } else {
        println!("{} saved failures", all.len());
        all.iter().for_each(|f| print_failure(f, &f.target));
    }
    Ok(())
}

fn replay(config: &Config, engine: &dyn Engine, names: &[String]) -> Result<bool> {
    let all = engine.replay(config, names, &STOP)?;
    for r in &all {
        match &r.failure {
            None => println!("{}: no failure", r.name),
            Some(f) => println!("{}: {} ({}) after {} ms\n{}", r.name, f.failure.kind.name(), f.failure.signature, f.ms, f.output.trim_end()),
        }
    }
    Ok(all.iter().all(|r| r.failure.is_none()))
}

fn shrink(config: &Config, engine: &dyn Engine, id: &str, time: Duration) -> Result<bool> {
    let store = Store::open(config, engine.name())?;
    let saved = store.failures()?.into_iter().find(|f| f.id == id).with_context(|| format!("no failure is called `{id}`"))?;
    let size = engine.minimize(config, &saved, time, &STOP)?;
    println!("{id}: from {} to {size} bytes, in {}", saved.size, store.folder.join("failures").join(id).join("input").display());
    Ok(true)
}
