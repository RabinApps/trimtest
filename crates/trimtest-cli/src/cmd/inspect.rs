//! Read-only subcommands: `check` and `detect`.

use anyhow::{bail, Result};
use std::path::Path;
use trimtest_core::config::Config;
use trimtest_core::select::scan;

/// `trimtest check`: load and validate the config, then show what detection finds.
pub(crate) fn check(root: &Path) -> Result<()> {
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
        ]
        .contains(&k.as_str())
        {
            eprintln!("trimtest: warning: [runner] key `{k}` is not used (python, js, jest, vitest, playwright, mocha, node-test, bun, deno, cypress, wdio, ruby, rspec, minitest, php, phpunit, pest, sql, pg_prove, psql, xcode, xcodebuild, swift); value `{v}` ignored");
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
        println!("no supported test project found");
    }
    Ok(())
}
