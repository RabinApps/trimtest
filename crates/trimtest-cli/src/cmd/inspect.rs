//! Read-only subcommands: `check` and `detect`.

use anyhow::{bail, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use trimtest_core::adapter::Adapter;
use trimtest_core::config::Config;
use trimtest_core::glob;
use trimtest_core::map::Map;
use trimtest_core::select::{scan, Scan};

use super::shared::{excluded_names, excluded_note};

/// `trimtest check`: load and validate the config, then show what detection finds.
pub(crate) fn check(root: &Path) -> Result<()> {
    let p = root.join("trimtest.toml");
    let cfg = Config::load(root)?;
    if p.exists() {
        println!("{}: ok", p.display());
    } else {
        println!("no trimtest.toml (defaults apply)");
    }
    let (excluded, listed): (Vec<String>, Vec<String>) = trimtest_adapters::detect_all(root, &cfg).iter().map(|a| a.name()).partition(|n| cfg.excludes_project(n));
    if listed.is_empty() {
        bail!("no supported test project found under {}{}", root.display(), excluded_note(&excluded));
    }
    for name in &listed {
        println!("  {name}");
    }
    let adapters = trimtest_adapters::detect(root, &cfg);
    if adapters.iter().any(|a| a.opened_app().is_some()) {
        let sc = scan(root, &adapters, &cfg, None)?;
        note_unlinked_apps(root, &cfg, &adapters, &sc);
    }
    for g in &cfg.exclude_projects {
        if !excluded.iter().any(|n| trimtest_core::glob::matches_name(g, n)) {
            eprintln!("trimtest: warning: exclude_projects entry `{g}` matches no project (use the names `trimtest detect` prints)");
        }
    }
    for (k, v) in &cfg.runner {
        if ![
            "python",
            "js",
            "jest",
            "vitest",
            "playwright",
            "mocha",
            "node-test",
            "bun",
            "deno",
            "cypress",
            "wdio",
            "ruby",
            "rspec",
            "minitest",
            "php",
            "phpunit",
            "pest",
            "sql",
            "pg_prove",
            "psql",
            "xcode",
            "xcodebuild",
            "swift",
            "meson",
            "shell",
            "bats",
        ]
        .contains(&k.as_str())
        {
            eprintln!("trimtest: warning: [runner] key `{k}` is not used (python, js, jest, vitest, playwright, mocha, node-test, bun, deno, cypress, wdio, ruby, rspec, minitest, php, phpunit, pest, sql, pg_prove, psql, xcode, xcodebuild, swift, meson, shell, bats); value `{v}` ignored");
        }
    }
    Ok(())
}

pub(crate) fn detect(root: &Path) -> Result<()> {
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    let sc = scan(root, &adapters, &cfg, None)?;
    for (a, g) in adapters.iter().zip(&sc.graphs) {
        let tests = g.values().filter(|e| e.ex.is_test).count();
        let edges: usize = g.values().map(|e| e.edges.len()).sum();
        println!("{:<22} {} files, {} tests, {} edges", a.name(), g.len(), tests, edges);
    }
    if adapters.is_empty() {
        println!("no supported test project found{}", excluded_note(&excluded_names(root, &cfg)));
    }
    note_unlinked_apps(root, &cfg, &adapters, &sc);
    Ok(())
}

/// Folders that usually hold what a web app serves.
const APP_DIRS: &[&str] = &["app", "client", "components", "lib", "pages", "public", "server", "src", "static", "views"];

/// Point out each end-to-end project whose tests open an app while neither a `[map]` rule nor a recording says which of
/// its files they use, with a rule to start from.
fn note_unlinked_apps(root: &Path, cfg: &Config, adapters: &[Box<dyn Adapter>], sc: &Scan) {
    let recorded = Map::load(root).ok().flatten();
    // Folder of the app -> globs of the tests that open it.
    let mut rules: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (a, graph) in adapters.iter().zip(&sc.graphs) {
        let Some(config) = a.opened_app() else { continue };
        let tests: Vec<&String> = graph.iter().filter(|(_, e)| e.ex.is_test).map(|(p, _)| p).collect();
        let mapped = cfg.map.values().flatten().any(|g| tests.iter().any(|t| glob::matches(g, t)));
        let measured = recorded.as_ref().and_then(|m| m.rec.get(&a.name())).is_some_and(|r| !r.is_empty());
        if tests.is_empty() || mapped || measured {
            continue;
        }
        let mut specs: Vec<String> = tests.iter().map(|t| t.rsplit_once('/').map_or(t.to_string(), |(dir, _)| format!("{dir}/**"))).collect();
        specs.sort();
        specs.dedup();
        // `e2e/admin/**` adds nothing to `e2e/**`.
        let all = specs.clone();
        specs.retain(|s| !all.iter().any(|o| o != s && o.strip_suffix("**").is_some_and(|dir| s.starts_with(dir))));
        let at = |dir: &str| if a.root().is_empty() { dir.to_string() } else { format!("{}/{dir}", a.root()) };
        let holds_tests = |dir: &str| tests.iter().any(|t| t.starts_with(&format!("{dir}/")));
        let mut app: Vec<String> = APP_DIRS.iter().map(|d| at(d)).filter(|d| root.join(d).is_dir() && !holds_tests(d)).collect();
        if app.is_empty() {
            app.push("path/to/the/app".to_string());
        }
        for dir in app {
            rules.entry(dir).or_default().extend(specs.iter().cloned());
        }
        eprintln!("trimtest: note: {}: the tests open the app that {config} names, and nothing links them to its files, so a change to the app can miss them.", a.name());
    }
    if rules.is_empty() {
        return;
    }
    // One table for all projects: a second `[map]`, or the same folder twice, would not load.
    eprintln!("  Run `trimtest record --coverage`, or say which files they use in trimtest.toml. Rules to start from (check the folders):\n\n  [map]");
    for (dir, specs) in rules {
        let targets = specs.iter().map(|s| format!("{s:?}")).collect::<Vec<_>>().join(", ");
        eprintln!("  \"{dir}/**\" = [{targets}]");
    }
}
