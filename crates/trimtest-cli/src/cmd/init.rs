//! `trimtest init`.

use anyhow::Result;
use std::collections::BTreeSet;
use std::path::Path;
use trimtest_core::config::Config;

/// Directory names that usually hold sample or template projects rather than the code under test.
const SAMPLE_DIRS: &[&str] = &["example", "examples", "sample", "samples", "template", "templates", "demo", "demos"];

/// Say which detected projects look like samples. Ignoring them would stop their tests from ever running, so that
/// stays the user's decision.
fn suggest_ignores(root: &Path) {
    let Ok(cfg) = Config::load(root) else { return };
    let mut globs = BTreeSet::new();
    let mut projects = Vec::new();
    for a in trimtest_adapters::detect(root, &cfg) {
        let parts: Vec<&str> = a.root().split('/').collect();
        let Some(at) = parts.iter().position(|p| SAMPLE_DIRS.contains(&p.to_ascii_lowercase().as_str())) else { continue };
        let glob = format!("{}/**", parts[..=at].join("/"));
        if !cfg.ignore.contains(&glob) {
            globs.insert(glob);
            projects.push(a.name());
        }
    }
    if globs.is_empty() {
        return;
    }
    let list = globs.iter().map(|g| format!("\"{g}\"")).collect::<Vec<_>>().join(", ");
    println!("{} project(s) look like samples or templates: {}", projects.len(), projects.join(", "));
    // A second `ignore` key would make the file unreadable.
    if !Config::sets(root, "ignore") {
        println!("if their tests need not run, add this to trimtest.toml (above any [table]); nothing is ignored until you do:");
        println!("  ignore = [{list}]");
    } else {
        println!("if their tests need not run, add {list} to the `ignore` list in trimtest.toml; nothing is ignored until you do");
    }
}

/// Browser and device suites never import the app code they drive, so nothing links a change in the app to them.
/// Name the detected ones and show how a `[map]` rule links them; nothing is written for the user.
fn suggest_map(root: &Path) {
    let Ok(cfg) = Config::load(root) else { return };
    if !cfg.map.is_empty() {
        return;
    }
    let e2e: Vec<String> = trimtest_adapters::detect(root, &cfg)
        .iter()
        .map(|a| a.name())
        .filter(|n| ["playwright", "cypress", "wdio", "maestro", "detox", "patrol"].iter().any(|p| n.split(['@', '#']).next() == Some(*p)))
        .collect();
    if e2e.is_empty() {
        return;
    }
    println!("end-to-end suites detected: {}", e2e.join(", "));
    println!("they do not import your app code, so a change to it selects none of them until a [map] rule links it; add to trimtest.toml:");
    println!("  [map]\n  \"src/**\" = [\"e2e/**\"]   # changed app files -> the specs that exercise them (adjust the globs)");
}

pub(crate) fn init(root: &Path) -> Result<()> {
    let cfg = root.join("trimtest.toml");
    if !cfg.exists() {
        std::fs::write(
            &cfg,
            "#:schema https://trimtest.dev/schema/trimtest.schema.json\n# trimtest configuration (all sections optional)\n# Top-level keys must come before any [table] below.\n\n# Globs of files that are never tracked\n# ignore = [\"vendor/**\"]\n\n# Projects to leave out, by the names `trimtest detect` prints; their tests never run\n# exclude_projects = [\"gradle@android\"]\n\n# What to do with a changed file no test is known to reach. The default, \"warn\", lists those files and\n# runs only the selected tests (`select --exit-code` then exits 3 when nothing else is selected).\n# \"full\" runs every test instead (the safe choice; same as --strict).\n# on_unobserved = \"full\"\n\n# Changed files acknowledged as not test input: never reported as unobserved, so they never force a\n# strict full run (unlike `ignore`, a test that reads one still selects normally).\n# unobserved_exclude = [\"skills/**\"]\n\n[full_run]\n# Extra globs that force a full run when changed\nextra = []\n\n# Changed-file glob -> test globs, for suites with no import link to app code (e.g. Playwright)\n# [map]\n# \"api/src/**\" = [\"web/e2e/**\"]\n",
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
    suggest_ignores(root);
    suggest_map(root);
    println!("next: `trimtest detect`, then `trimtest record --run`");
    Ok(())
}
