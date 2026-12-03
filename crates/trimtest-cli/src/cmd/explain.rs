//! `trimtest explain`: why a test was, or was not, selected.
//!
//! A selected test is explained from the stored selection (`.trimtest/last-selection.json`, or a fresh
//! computation with `--base`). A test that was not selected is explained by recomputing the same question
//! with the static tier and comparing with the recorded one. trimtest never calls a test safe to skip
//! unless a positive reason says so; anything it cannot establish is reported as "cannot tell".

use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::Path;
use trimtest_core::config::Config;
use trimtest_core::select::{scan, Tier};
use trimtest_core::Map;

use super::shared::compute;
use crate::Scope;

fn strs(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
}

/// What kind of edge a reason describes.
fn edge_kind(reason: &str) -> &'static str {
    if reason.contains("(recorded)") || reason.contains("(function-level)") || reason.contains("changed)") || reason.starts_with("module-level code") || reason.starts_with("executes a method") {
        "recorded_coverage"
    } else if reason.contains(" -> ") || reason.starts_with("reads ") {
        "static_import_chain"
    } else {
        "rule"
    }
}

fn edge_label(kind: &str) -> &'static str {
    match kind {
        "recorded_coverage" => "recorded coverage edge",
        "static_import_chain" => "static import chain",
        _ => "rule",
    }
}

pub(crate) fn explain(root: &Path, path: &str, json: bool, base: Option<String>) -> Result<()> {
    let path = path.trim_start_matches("./");
    let (sel, source) = match &base {
        Some(b) => {
            let c = compute(root, Some(b.clone()), false, Tier::Auto, &Scope::default())?;
            let mut v = serde_json::to_value(&c.sel)?;
            v["baseline_id"] = c.base_id.into();
            v["base_ref"] = b.clone().into();
            v["tier"] = "auto".into();
            (v, format!("recomputed against {b}"))
        }
        None => {
            let p = Map::dir(root).join("last-selection.json");
            let text = std::fs::read_to_string(&p).with_context(|| "no previous selection; run `trimtest select` first (or pass --base <ref>)")?;
            (serde_json::from_str::<Value>(&text)?, "last select/run".to_string())
        }
    };
    let report = report(root, path, &sel, &source);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&report);
    }
    Ok(())
}

fn report(root: &Path, path: &str, sel: &Value, source: &str) -> Value {
    let mut r = json!({
        "test": path,
        "selected": false,
        "source": source,
        "baseline": sel["baseline"],
        "baseline_id": sel.get("baseline_id").cloned().unwrap_or(Value::Null),
        "changed": sel["changed"],
        "unobserved": sel["unobserved"],
    });
    for a in sel["adapters"].as_array().into_iter().flatten() {
        for t in a["selected"].as_array().into_iter().flatten() {
            if t["test"].as_str() != Some(path) {
                continue;
            }
            let mut reasons = strs(&t["reasons"]);
            if reasons.is_empty() {
                reasons.push(t["reason"].as_str().unwrap_or("?").to_string());
            }
            let edges: Vec<Value> = reasons.iter().map(|x| json!({ "reason": x, "kind": edge_kind(x) })).collect();
            r["selected"] = true.into();
            r["adapter"] = a["adapter"].clone();
            r["tier"] = t["tier"].as_str().filter(|x| !x.is_empty()).unwrap_or("static").into();
            r["reasons"] = json!(reasons);
            r["edges"] = json!(edges);
            r["changed_files"] = t.get("files").cloned().unwrap_or(json!([]));
            r["changed_units"] = t.get("units").cloned().unwrap_or(json!([]));
            return r;
        }
    }
    // Not a selected test: maybe a changed source file. Show which tests it pulled in.
    if strs(&sel["changed"]).iter().any(|c| c == path) {
        let mut pulled = Vec::new();
        for a in sel["adapters"].as_array().into_iter().flatten() {
            for t in a["selected"].as_array().into_iter().flatten() {
                let from_file = strs(&t["files"]).iter().any(|f| f == path);
                let named = strs(&t["reasons"]).iter().chain(std::iter::once(&t["reason"].as_str().unwrap_or("").to_string())).any(|x| x.contains(path));
                if from_file || named {
                    pulled.push(json!({ "test": t["test"], "reason": t["reason"] }));
                }
            }
        }
        r["changed_file"] = true.into();
        r["no_known_test"] = strs(&sel["unobserved"]).iter().any(|c| c == path).into();
        r["pulled_in"] = json!(pulled);
        return r;
    }
    r["verdict"] = why_not(root, path, sel)
        .unwrap_or_else(|e| json!({ "status": "cannot_tell", "has_recording": null, "would_select_static": null, "detail": [format!("could not recompute the selection: {e:#}")], "caveats": [] }));
    r
}

fn selects(c: &super::shared::Computed, path: &str) -> Option<Vec<String>> {
    c.sel.adapters.iter().flat_map(|a| &a.selected).find(|t| t.test == path).map(|t| t.reasons.clone())
}

/// Why a test that was not selected was not selected, established by recomputing the question.
fn why_not(root: &Path, path: &str, sel: &Value) -> Result<Value> {
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    let map = Map::load(root)?;
    let sc = scan(root, &adapters, &cfg, map.as_ref())?;
    let Some((a, g)) = adapters.iter().zip(&sc.graphs).find(|(_, g)| g.get(path).map(|e| e.ex.is_test).unwrap_or(false)) else {
        return Ok(json!({
            "status": "unknown",
            "has_recording": null,
            "would_select_static": null,
            "detail": [format!("{path} is not a test file trimtest recognises here (see `trimtest detect`); trimtest cannot tell whether the change affects it, and it is never selected by trimtest. Run it yourself if it matters.")],
            "caveats": [],
        }));
    };
    let base_ref = sel["base_ref"].as_str().map(String::from);
    let tier = if sel["tier"].as_str() == Some("static") { Tier::Static } else { Tier::Auto };
    let mut detail = Vec::new();
    let mut caveats = Vec::new();

    // Did the tree or the narrowing flags change since the last run?
    let now = compute(root, base_ref.clone(), false, tier, &Scope::default())?;
    if let Some(why) = selects(&now, path) {
        return Ok(json!({
            "status": "selected_now",
            "has_recording": null,
            "would_select_static": null,
            "detail": [format!("recomputing now selects it ({}): the tree changed since the last run, or that run was narrowed with --project/--shard. Run `trimtest select` again.", why.join("; "))],
            "caveats": [],
        }));
    }
    let changed = strs(&sel["changed"]);
    if changed.is_empty() {
        detail.push("nothing changed since the baseline".to_string());
    }

    let rec = map.as_ref().and_then(|m| m.rec.get(&a.name())).and_then(|r| r.get(path));
    let valid = rec.filter(|e| g.get(path).map(|x| x.fp == e.fp).unwrap_or(false));
    let mut would_static = Value::Null;
    if let Some(e) = valid {
        let hits: Vec<&String> = changed.iter().filter(|c| e.files.contains(c)).collect();
        if hits.is_empty() {
            detail.push(format!("a valid recording shows it executed none of the {} changed file(s)", changed.len()));
        } else {
            detail.push(format!("a valid recording shows it executed {} but not the changed unit(s) in it (function-level narrowing)", hits.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
        }
    } else if rec.is_some() {
        detail.push("its recording is stale (the test file or the coverage tool changed since), so the static graph decides".to_string());
    }
    if tier == Tier::Auto {
        let st = compute(root, base_ref, false, Tier::Static, &Scope::default())?;
        let hit = selects(&st, path);
        would_static = hit.is_some().into();
        match hit {
            Some(why) if valid.is_some() => {
                detail.push(format!("under --tier static it WOULD be selected ({}); the measured recording overrides that guess. Pass --tier static to be conservative", why.join("; ")))
            }
            Some(why) => detail.push(format!("static graph: {}", why.join("; "))),
            None => detail.push("no changed file is reachable from it in the static import graph".to_string()),
        }
    } else {
        detail.push("no changed file is reachable from it in the static import graph".to_string());
    }
    if valid.is_none() && rec.is_none() {
        caveats.push("it has no recording, so only the import graph was consulted: a dynamic dependency would be invisible (`trimtest record --coverage` measures them)".to_string());
    }
    let unobserved = strs(&sel["unobserved"]);
    if !unobserved.is_empty() {
        caveats.push(format!("cannot tell whether {} affect it: no test is known to reach them", unobserved.join(", ")));
    }
    Ok(json!({
        "status": "not_selected",
        "adapter": a.name(),
        "has_recording": valid.is_some(),
        "would_select_static": would_static,
        "detail": detail,
        "caveats": caveats,
    }))
}

fn print_report(r: &Value) {
    let path = r["test"].as_str().unwrap_or("?");
    let changed = strs(&r["changed"]);
    let header = || {
        let shown: Vec<&str> = changed.iter().take(10).map(|s| s.as_str()).collect();
        let more = if changed.len() > shown.len() { format!(" (+{} more)", changed.len() - shown.len()) } else { String::new() };
        println!(
            "  baseline: {} · {} changed file(s){}{} [{}]",
            r["baseline"].as_str().unwrap_or("?"),
            changed.len(),
            if shown.is_empty() { "" } else { ": " },
            shown.join(", ") + &more,
            r["source"].as_str().unwrap_or("?")
        );
    };
    if r["selected"] == true {
        println!("{path} was SELECTED by {} ({} evidence):", r["adapter"].as_str().unwrap_or("?"), r["tier"].as_str().unwrap_or("static"));
        header();
        for f in strs(&r["changed_files"]) {
            println!("  changed file: {f}");
        }
        for u in strs(&r["changed_units"]) {
            println!("  changed unit: {u}");
        }
        for e in r["edges"].as_array().into_iter().flatten() {
            println!("  - {}  [{}]", e["reason"].as_str().unwrap_or("?"), edge_label(e["kind"].as_str().unwrap_or("")));
        }
    } else if r["changed_file"] == true {
        let pulled = r["pulled_in"].as_array().cloned().unwrap_or_default();
        if r["no_known_test"] == true {
            println!("{path} changed, but no test is known to reach it.");
        } else if pulled.is_empty() {
            println!("{path} changed; it selected no test directly (see `trimtest select` for the full list).");
        } else {
            println!("{path} changed and pulled in:");
            for h in pulled {
                println!("  {}  [{}]", h["test"].as_str().unwrap_or("?"), h["reason"].as_str().unwrap_or("?"));
            }
        }
    } else {
        let v = &r["verdict"];
        match v["status"].as_str() {
            Some("unknown") => println!("{path}: cannot tell."),
            Some("selected_now") => println!("{path} was NOT selected in the last run, but would be now:"),
            Some("cannot_tell") => println!("{path}: cannot tell why it was not selected."),
            _ => println!("{path} was NOT selected{}:", v["adapter"].as_str().map(|a| format!(" (by {a})")).unwrap_or_default()),
        }
        if v["status"] == "not_selected" {
            header();
        }
        for d in strs(&v["detail"]) {
            println!("  - {d}");
        }
        for c in strs(&v["caveats"]) {
            println!("  ! {c}");
        }
    }
}
