use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::Command as Proc;
use trimtest_core::adapter::join;
use trimtest_core::config::Config;
use trimtest_core::map::{load_failed, save_failed};
use trimtest_core::select::{full_selection, git_changes, scan, select, Baseline, Scan};
use trimtest_core::{Adapter, Map, Selection};

#[derive(Parser)]
#[command(name = "trimtest", version, about = "Run only the tests a change can reach, across languages.")]
struct Cli {
    /// Repository root (default: current directory).
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create trimtest.toml and ignore .trimtest/.
    Init,
    /// List detected test projects and how many tests each tracks.
    Detect,
    /// Record the current tree as the baseline (optionally after a full green run).
    Record {
        /// Run the full test suites first and only record when they pass.
        #[arg(long)]
        run: bool,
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

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let root = match cli.root {
        Some(r) => r,
        None => std::env::current_dir()?,
    };
    let root = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
    match cli.cmd {
        Cmd::Init => init(&root),
        Cmd::Detect => detect(&root),
        Cmd::Record { run } => record(&root, run),
        Cmd::Select { base, full, json, paths } => {
            let (_, _, _, sel) = compute(&root, base, full)?;
            write_last(&root, &sel)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&sel)?);
            } else if paths {
                for a in &sel.adapters {
                    for t in &a.selected {
                        println!("{}", t.test);
                    }
                }
            } else {
                print_selection(&sel);
            }
            Ok(())
        }
        Cmd::Run { base, full, dry_run } => {
            let (_, adapters, _, sel) = compute(&root, base, full)?;
            write_last(&root, &sel)?;
            print_selection(&sel);
            let code = run_selection(&root, &adapters, &sel, dry_run)?;
            std::process::exit(code);
        }
        Cmd::Explain { test } => explain(&root, &test),
    }
}

fn compute(root: &Path, base: Option<String>, full: bool) -> Result<(Config, Vec<Box<dyn Adapter>>, Scan, Selection)> {
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root);
    if adapters.is_empty() {
        bail!("no supported test project found under {} (looked for pytest, jest, vitest, playwright, cargo, go, flutter/dart, gradle/maven, swiftpm, zig)", root.display());
    }
    let map = Map::load(root)?;
    let sc = scan(root, &adapters, &cfg, map.as_ref())?;
    let failed = load_failed(root);
    let sel = if full {
        full_selection(&sc, &adapters, "--full requested")
    } else if let Some(b) = base {
        let baseline = git_changes(root, &b)?;
        select(&sc, &adapters, &cfg, &baseline, &failed)?
    } else if let Some(m) = &map {
        select(&sc, &adapters, &cfg, &Baseline::Map(m), &failed)?
    } else {
        full_selection(&sc, &adapters, "no baseline: run `trimtest record` (or pass --base <ref>)")
    };
    Ok((cfg, adapters, sc, sel))
}

fn write_last(root: &Path, sel: &Selection) -> Result<()> {
    std::fs::create_dir_all(Map::dir(root))?;
    std::fs::write(Map::dir(root).join("last-selection.json"), serde_json::to_string_pretty(sel)?)?;
    Ok(())
}

fn print_selection(sel: &Selection) {
    println!("trimtest: baseline {} · {} changed file(s)", sel.baseline, sel.changed.len());
    for a in &sel.adapters {
        match &a.full {
            Some(r) => println!("\n{}: FULL RUN, {} tests ({r})", a.adapter, a.total_tests),
            None => {
                println!("\n{}: {} of {} tests selected", a.adapter, a.selected.len(), a.total_tests);
                for t in &a.selected {
                    println!("  {}  [{}]", t.test, t.reason);
                }
            }
        }
    }
    if !sel.unobserved.is_empty() {
        println!("\nchanged files no test is known to reach:");
        for u in &sel.unobserved {
            println!("  {u}");
        }
    }
}

fn run_selection(root: &Path, adapters: &[Box<dyn Adapter>], sel: &Selection, dry_run: bool) -> Result<i32> {
    let mut failed_tests: Vec<String> = Vec::new();
    let mut any_fail = false;
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        let full = s.full.is_some();
        if !full && tests.is_empty() {
            continue;
        }
        for c in a.run_commands(&tests, full) {
            let dir = root.join(join("", &c.cwd));
            println!("\n$ (cd {}) {}", if c.cwd.is_empty() { "." } else { &c.cwd }, c.argv.join(" "));
            if dry_run {
                continue;
            }
            let status = Proc::new(&c.argv[0]).args(&c.argv[1..]).current_dir(&dir).status().with_context(|| format!("failed to start `{}` (is it installed?)", c.argv[0]))?;
            if !status.success() {
                any_fail = true;
                failed_tests.extend(tests.iter().cloned());
            }
        }
    }
    if !dry_run {
        save_failed(root, &failed_tests)?;
    }
    Ok(if any_fail { 1 } else { 0 })
}

fn record(root: &Path, run_first: bool) -> Result<()> {
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root);
    if adapters.is_empty() {
        bail!("no supported test project found under {}", root.display());
    }
    let old = Map::load(root)?;
    let sc = scan(root, &adapters, &cfg, old.as_ref())?;
    if run_first {
        let sel = full_selection(&sc, &adapters, "recording baseline");
        let code = run_selection(root, &adapters, &sel, false)?;
        if code != 0 {
            bail!("tests failed; baseline not recorded");
        }
    }
    let map = sc.to_map(&adapters);
    map.save(root)?;
    let tests: usize = sc.graphs.iter().map(|g| g.values().filter(|e| e.ex.is_test).count()).sum();
    println!("recorded baseline: {} files, {} test units across {} project(s)", map.snap.len(), tests, adapters.len());
    Ok(())
}

fn detect(root: &Path) -> Result<()> {
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root);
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
            "# trimtest configuration (all sections optional)\n\n[full_run]\n# Extra globs that force a full run when changed\nextra = []\n\n# Changed-file glob -> test globs, for suites with no import link to app code (e.g. Playwright)\n# [map]\n# \"api/src/**\" = [\"web/e2e/**\"]\n\n# ignore = [\"vendor/**\"]\n",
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

fn explain(root: &Path, test: &str) -> Result<()> {
    let p = Map::dir(root).join("last-selection.json");
    let text = std::fs::read_to_string(&p).with_context(|| "no previous selection; run `trimtest select` first")?;
    let sel: serde_json::Value = serde_json::from_str(&text)?;
    let test = test.trim_start_matches("./");
    let mut tracked = false;
    for a in sel["adapters"].as_array().into_iter().flatten() {
        for t in a["selected"].as_array().into_iter().flatten() {
            if t["test"].as_str() == Some(test) {
                println!("{test} was SELECTED by {}: {}", a["adapter"].as_str().unwrap_or("?"), t["reason"].as_str().unwrap_or("?"));
                return Ok(());
            }
        }
        tracked |= a["total_tests"].as_u64().unwrap_or(0) > 0;
    }
    if tracked {
        println!("{test} was NOT selected: nothing it depends on changed (or it is not a recognised test file; see `trimtest detect`).");
    } else {
        println!("{test}: no tests are tracked");
    }
    Ok(())
}
