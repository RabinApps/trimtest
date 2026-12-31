//! Read-only subcommands: `check` and `detect`.

use anyhow::{bail, Result};
use std::path::Path;
use trimtest_core::config::Config;
use trimtest_core::select::scan;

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
        ]
        .contains(&k.as_str())
        {
            eprintln!("trimtest: warning: [runner] key `{k}` is not used (python, js, jest, vitest, playwright, mocha, node-test, bun, deno, cypress, wdio, ruby, rspec, minitest, php, phpunit, pest, sql, pg_prove, psql, xcode, xcodebuild, swift, meson); value `{v}` ignored");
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
    Ok(())
}
