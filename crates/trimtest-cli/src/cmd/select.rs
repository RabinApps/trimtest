//! `trimtest select`.

use anyhow::{Context, Result};
use std::path::Path;
use trimtest_core::{Adapter, Selection};

use super::shared::{compute, nothing_to_run, print_selection, write_last, Computed, LastCtx, CHUNK};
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
        let full = full && !(a.full_run_needs_files() && !tests.is_empty());
        for batch in if full { vec![Vec::new()] } else { tests.chunks(CHUNK).map(|c| c.to_vec()).collect() } {
            for c in a.run_commands(&batch, full) {
                matrix.push(serde_json::json!({ "adapter": a.name(), "cwd": if c.cwd.is_empty() { ".".to_string() } else { c.cwd.clone() }, "command": c.argv.join(" ") }));
            }
        }
    }
    let body = format!("any={}\ncount={}\nmatrix={}\n", count > 0, count, serde_json::to_string(&serde_json::json!({ "include": matrix }))?);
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

/// Why a selection may be missing tests (empty = nothing is in doubt): selected tests no runner can run
/// here, and changed files no test is known to reach (unless everything is selected anyway).
pub(crate) fn uncertainty(adapters: &[Box<dyn Adapter>], sel: &Selection) -> Vec<String> {
    let mut out = Vec::new();
    for (a, s) in adapters.iter().zip(&sel.adapters) {
        let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
        // Configured but nothing found: never let that read as "nothing to run".
        if s.total_tests == 0 {
            if let Some(r) = a.run_all_reason(0) {
                out.push(format!("{}: {r}", s.adapter));
            }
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
