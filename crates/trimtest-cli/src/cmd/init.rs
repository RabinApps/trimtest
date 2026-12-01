//! `trimtest init`.

use anyhow::Result;
use std::path::Path;

pub(crate) fn init(root: &Path) -> Result<()> {
    let cfg = root.join("trimtest.toml");
    if !cfg.exists() {
        std::fs::write(
            &cfg,
            "#:schema https://trimtest.rabinapps.com/schema/trimtest.schema.json\n# trimtest configuration (all sections optional)\n# Top-level keys must come before any [table] below.\n\n# Globs of files that are never tracked\n# ignore = [\"vendor/**\"]\n\n# What to do with a changed file no test is known to reach. The default, \"warn\", lists those files and\n# runs only the selected tests (`select --exit-code` then exits 3 when nothing else is selected).\n# \"full\" runs every test instead (the safe choice; same as --strict).\n# on_unobserved = \"full\"\n\n[full_run]\n# Extra globs that force a full run when changed\nextra = []\n\n# Changed-file glob -> test globs, for suites with no import link to app code (e.g. Playwright)\n# [map]\n# \"api/src/**\" = [\"web/e2e/**\"]\n",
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
