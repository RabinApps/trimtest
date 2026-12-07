//! `trimtest select`.

use anyhow::{Context, Result};
use std::path::Path;
use trimtest_core::{Adapter, Selection};

use super::shared::{compute, nothing_to_run, print_selection, run_shape, write_last, Computed, LastCtx};
use crate::{Format, Level, Scope, TierArg};

/// The flags of `trimtest select`.
pub(crate) struct SelectOpts {
    pub(crate) base: Option<String>,
    pub(crate) full: bool,
    pub(crate) json: bool,
    pub(crate) paths: bool,
    pub(crate) tier: TierArg,
    pub(crate) format: Format,
    pub(crate) exit_code: bool,
    pub(crate) scope: Scope,
}

pub(crate) fn select_cmd(root: &Path, o: SelectOpts, level: Level) -> Result<()> {
    let SelectOpts { base, full, json, paths, tier, format, exit_code, scope } = o;
    let base_ref = base.clone();
    let Computed { adapters, sel, base_id } = compute(root, base, full, tier.into(), &scope)?;
    write_last(root, &sel, &LastCtx { base_ref: base_ref.as_deref().filter(|_| !full), base_id: &base_id, tier: tier.into() });
    let format = if json { Format::Json } else { format };
    let reasons = uncertainty(&adapters, &sel);
    if format == Format::Json {
        println!("{}", serde_json::to_string_pretty(&selection_json(&sel, &reasons)?)?);
    } else if paths {
        for a in &sel.adapters {
            for t in &a.selected {
                println!("{}", t.test);
            }
        }
    } else {
        print_selection(&sel, level);
        if level != Level::Quiet {
            if let Some(hint) = coverage_hint(&sel) {
                eprintln!("{hint}");
            }
        }
    }
    if format == Format::Github {
        github_output(&adapters, &sel)?;
    }
    if format != Format::Json {
        for r in &reasons {
            eprintln!("trimtest: uncertain: {r}");
        }
    }
    if exit_code {
        let code = select_exit_code(&sel, !reasons.is_empty());
        if code != 0 {
            std::process::exit(code);
        }
    }
    Ok(())
}

/// Write `any`, `count` and `matrix` for GitHub Actions (`needs.x.outputs.matrix` with `fromJSON`).
pub(crate) fn github_output(adapters: &[Box<dyn Adapter>], sel: &Selection) -> Result<()> {
    let mut matrix = Vec::new();
    let mut count = 0;
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        let full = s.full.is_some();
        if nothing_to_run(a.as_ref(), s) {
            continue;
        }
        count += if full { s.total_tests } else { tests.len() };
        let (full, size) = run_shape(a.as_ref(), s);
        for batch in if full { vec![Vec::new()] } else { tests.chunks(size).map(|c| c.to_vec()).collect() } {
            for c in a.run_commands(&batch, full) {
                matrix.push(serde_json::json!({ "adapter": a.name(), "cwd": if c.cwd.is_empty() { ".".to_string() } else { c.cwd.clone() }, "command": c.argv.join(" ") }));
            }
        }
    }
    let body = format!("any={}\ncount={}\nmatrix={}\n", !matrix.is_empty(), count, serde_json::to_string(&serde_json::json!({ "include": matrix }))?);
    match std::env::var("GITHUB_OUTPUT") {
        Ok(path) if !path.is_empty() => {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).create(true).open(&path).with_context(|| format!("cannot write {path}"))?;
            f.write_all(body.as_bytes())?;
        }
        _ => print!("{body}"),
    }
    Ok(())
}

/// Fewest tests in a SwiftPM package for the hint below to apply; smaller packages select little either way.
const HINT_MIN_TESTS: usize = 20;

/// A SwiftPM selection that covers most of the package, with no recorded test in it, is what a single large
/// target produces from the static graph: name links reach most files. Recording with coverage narrows it.
/// Returns the hint for stderr, if this selection is one.
pub(crate) fn coverage_hint(sel: &Selection) -> Option<String> {
    sel.adapters.iter().find_map(|a| {
        let wide = a.full.is_none() && a.total_tests >= HINT_MIN_TESTS && a.selected.len() * 100 >= a.total_tests * 90;
        let recorded = a.selected.iter().any(|t| t.tier == "recorded");
        (a.adapter.starts_with("swiftpm") && wide && !recorded).then(|| {
            format!(
                "trimtest: {} selects {} of {} tests from the static graph. Name links in one large target reach most tests; \
                 `trimtest record --coverage` (then `select` again) narrows this to the tests that run the changed code.",
                a.adapter,
                a.selected.len(),
                a.total_tests
            )
        })
    })
}

/// Why a selection may be missing tests (empty = nothing is in doubt): selected tests no runner can run
/// here, and changed files no test is known to reach (unless everything is selected anyway).
pub(crate) fn uncertainty(adapters: &[Box<dyn Adapter>], sel: &Selection) -> Vec<String> {
    let mut out = Vec::new();
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        // Configured but nothing found: never let that read as "nothing to run".
        if let Some(r) = a.run_all_reason(s.total_tests) {
            out.push(format!("{}: {r}", s.adapter));
        }
        if nothing_to_run(a.as_ref(), s) {
            continue;
        }
        let missing = a.unrunnable(&tests);
        if !missing.is_empty() {
            out.push(format!("{} selected test(s) cannot be run by {}: {}", missing.len(), a.name(), missing.join(", ")));
        }
    }
    if !sel.unobserved.is_empty() && sel.adapters.iter().all(|a| a.full.is_none()) {
        out.push(format!("{} changed file(s) are not known to affect any test: {}", sel.unobserved.len(), sel.unobserved.join(", ")));
    }
    out
}

/// The selection as JSON, plus `uncertain` and `uncertain_reasons` (see [`uncertainty`]).
pub(crate) fn selection_json(sel: &Selection, reasons: &[String]) -> Result<serde_json::Value> {
    let mut v = serde_json::to_value(sel)?;
    if let Some(o) = v.as_object_mut() {
        o.insert("uncertain".into(), serde_json::json!(!reasons.is_empty()));
        o.insert("uncertain_reasons".into(), serde_json::json!(reasons));
    }
    Ok(v)
}

/// `select --exit-code`: 1 when anything is selected (this outranks uncertainty, as `run`'s 1 outranks 3),
/// else 3 when the selection is uncertain, else 0.
pub(crate) fn select_exit_code(sel: &Selection, uncertain: bool) -> i32 {
    if sel.adapters.iter().any(|a| !a.selected.is_empty() || a.full.is_some()) {
        1
    } else if uncertain {
        3
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trimtest_core::select::{AdapterSelection, SelectedTest};

    fn pick(test: &str, tier: &str) -> SelectedTest {
        SelectedTest { test: test.into(), reason: "x".into(), rank: 2, reasons: vec![], tier: tier.into(), files: vec![], units: vec![] }
    }

    fn sel(adapter: &str, total: usize, picks: Vec<SelectedTest>, full: Option<&str>) -> Selection {
        Selection {
            baseline: "HEAD~1".into(),
            changed: vec!["a.swift".into()],
            unobserved: vec![],
            adapters: vec![AdapterSelection { adapter: adapter.into(), full: full.map(Into::into), total_tests: total, selected: picks }],
        }
    }

    fn many(n: usize, tier: &str) -> Vec<SelectedTest> {
        (0..n).map(|i| pick(&format!("T{i}"), tier)).collect()
    }

    #[test]
    fn hints_when_a_swiftpm_selection_covers_most_tests_statically() {
        assert!(coverage_hint(&sel("swiftpm", 482, many(476, "static"), None)).is_some());
        assert!(coverage_hint(&sel("swiftpm@pkg", 100, many(90, "static"), None)).is_some());
    }

    #[test]
    fn no_hint_for_a_narrow_selection_a_recording_or_a_small_package() {
        assert!(coverage_hint(&sel("swiftpm", 482, many(14, "static"), None)).is_none());
        assert!(coverage_hint(&sel("swiftpm", 482, many(476, "recorded"), None)).is_none());
        assert!(coverage_hint(&sel("swiftpm", 10, many(10, "static"), None)).is_none());
        assert!(coverage_hint(&sel("swiftpm", 482, many(0, "static"), Some("full"))).is_none());
    }

    #[test]
    fn no_hint_for_other_adapters() {
        assert!(coverage_hint(&sel("cargo", 482, many(476, "static"), None)).is_none());
    }
}
