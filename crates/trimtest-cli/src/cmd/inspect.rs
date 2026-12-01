//! Read-only subcommands: `check`, `detect` and `explain`.

use anyhow::{bail, Context, Result};
use std::path::Path;
use trimtest_core::config::Config;
use trimtest_core::select::scan;
use trimtest_core::Map;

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
        ]
        .contains(&k.as_str())
        {
            eprintln!("trimtest: warning: [runner] key `{k}` is not used (python, js, jest, vitest, playwright, mocha, node-test, bun, deno, cypress, wdio, ruby, rspec, minitest, php, phpunit, pest, sql, pg_prove, psql, xcode, xcodebuild); value `{v}` ignored");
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

pub(crate) fn explain(root: &Path, path: &str) -> Result<()> {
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
