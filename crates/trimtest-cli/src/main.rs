use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};
use std::process::Command as Proc;
use trimtest_core::adapter::join;
use trimtest_core::config::Config;
use trimtest_core::map::{load_failed, save_failed};
use trimtest_core::map::RecEntry;
use trimtest_core::select::{full_selection, git_changes, scan, select, Baseline, Tier};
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
        #[arg(long, value_enum, default_value = "auto")]
        tier: TierArg,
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
        Cmd::Record { run, coverage, lenient, remeasure } => record(&root, run, coverage, lenient, remeasure),
        Cmd::Select { base, full, json, paths, tier } => {
            let (_, sel) = compute(&root, base, full, tier.into())?;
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
        Cmd::Run { base, full, dry_run, tier } => {
            let (adapters, sel) = compute(&root, base, full, tier.into())?;
            write_last(&root, &sel)?;
            print_selection(&sel);
            let code = run_selection(&root, &adapters, &sel, dry_run)?;
            std::process::exit(code);
        }
        Cmd::Explain { test } => explain(&root, &test),
    }
}

fn compute(root: &Path, base: Option<String>, full: bool, tier: Tier) -> Result<(Vec<Box<dyn Adapter>>, Selection)> {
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
        // A recording describes execution at the commit it was made; against another base it can
        // miss dependencies added since. Use it only when the base is exactly that commit.
        let recorded = match (&baseline, map.as_ref()) {
            (Baseline::Git { merge_base, .. }, Some(m)) if m.commit == *merge_base => Some(m),
            (Baseline::Git { merge_base, .. }, Some(m)) if !m.rec.is_empty() => {
                eprintln!("trimtest: warning: recordings were made at {} but the base is {}; using the static graph", m.commit.chars().take(10).collect::<String>(), merge_base.chars().take(10).collect::<String>());
                None
            }
            _ => None,
        };
        select(&sc, &adapters, &cfg, &baseline, &failed, recorded, tier)?
    } else if let Some(m) = &map {
        select(&sc, &adapters, &cfg, &Baseline::Map(m), &failed, map.as_ref(), tier)?
    } else {
        full_selection(&sc, &adapters, "no baseline: run `trimtest record` (or pass --base <ref>)")
    };
    Ok((adapters, sel))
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

fn record(root: &Path, run_first: bool, coverage: bool, lenient: bool, remeasure: bool) -> Result<()> {
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root);
    if adapters.is_empty() {
        bail!("no supported test project found under {}", root.display());
    }
    let old = Map::load(root)?;
    let sc = scan(root, &adapters, &cfg, old.as_ref())?;
    // `--coverage` runs every test (under measurement), so a separate full run would be redundant.
    if run_first && !coverage {
        let sel = full_selection(&sc, &adapters, "recording baseline");
        let code = run_selection(root, &adapters, &sel, false)?;
        if code != 0 {
            bail!("tests failed; baseline not recorded");
        }
    }
    // Recordings stay valid while the test file and every file it executed are unchanged (same
    // inputs, same execution), so re-baselining only re-measures what changed.
    let reused = if remeasure { Default::default() } else { reuse_recordings(old.as_ref(), &adapters, &sc) };
    let kept: usize = reused.values().map(|m| m.len()).sum();
    let rec = if coverage { record_coverage(root, &adapters, &sc, lenient, reused)? } else { reused };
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
/// Recordings from the previous map that are still valid for the current tree.
fn reuse_recordings(old: Option<&Map>, adapters: &[Box<dyn Adapter>], sc: &trimtest_core::select::Scan) -> Recorded {
    let mut out: Recorded = Default::default();
    let Some(old) = old else { return out };
    for (a, graph) in adapters.iter().zip(&sc.graphs) {
        let Some(recs) = old.rec.get(&a.name()) else { continue };
        for (test, e) in recs {
            let unchanged_test = graph.get(test).map(|g| g.ex.is_test && g.fp == e.fp).unwrap_or(false);
            let unchanged_deps = e.files.iter().all(|f| old.snap.contains_key(f) && old.snap.get(f) == sc.snap.get(f));
            if unchanged_test && unchanged_deps {
                out.entry(a.name()).or_default().insert(test.clone(), e.clone());
            }
        }
    }
    out
}

fn record_coverage(root: &Path, adapters: &[Box<dyn Adapter>], sc: &trimtest_core::select::Scan, lenient: bool, reused: Recorded) -> Result<Recorded> {
    let scratch_root = Map::dir(root).join("tmp");
    let mut out: Recorded = reused;
    let mut failed: Vec<String> = Vec::new();
    for (a, graph) in adapters.iter().zip(&sc.graphs) {
        let tests: Vec<(&String, &trimtest_core::map::CacheEntry)> = graph.iter().filter(|(_, e)| e.ex.is_test).collect();
        let mut supported = false;
        for (i, (test, entry)) in tests.iter().enumerate() {
            if out.get(&a.name()).map(|m| m.contains_key(*test)).unwrap_or(false) {
                println!("[{}/{}] {} {} (recording still valid)", i + 1, tests.len(), a.name(), test);
                continue;
            }
            let scratch = scratch_root.join(format!("{}-{}", a.name().replace(['/', '@'], "_"), i));
            let _ = std::fs::remove_dir_all(&scratch);
            std::fs::create_dir_all(&scratch)?;
            let Some(run) = a.coverage(test, root, &scratch) else { break };
            supported = true;
            println!("[{}/{}] {} {}", i + 1, tests.len(), a.name(), test);
            (run.before)();
            let mut ok = true;
            for (cmd, env) in &run.steps {
                let dir = root.join(&cmd.cwd);
                let status = Proc::new(&cmd.argv[0]).args(&cmd.argv[1..]).envs(env.iter().map(|(k, v)| (k, v))).current_dir(&dir).status().with_context(|| format!("failed to start `{}` (is it installed?)", cmd.argv[0]))?;
                if !status.success() {
                    ok = false;
                    break;
                }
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
            // keep the ones the test statically depends on.
            if !covered.opaque.is_empty() {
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
                files.extend(seen.into_iter().filter(|f| covered.opaque.contains(*f)).map(String::from));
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
            out.entry(a.name()).or_default().insert((*test).clone(), RecEntry { fp: entry.fp.clone(), files: files.into_iter().collect(), exec });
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
