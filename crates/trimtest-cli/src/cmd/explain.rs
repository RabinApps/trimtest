//! `trimtest explain`: why a test was, or was not, selected.
//!
//! A selected test is explained from the stored selection (`.trimtest/last-selection.json`, or a fresh
//! computation with `--base`). A test that was not selected is explained by recomputing the same question
//! with the static tier and comparing with the recorded one. trimtest never calls a test safe to skip
//! unless a positive reason says so; anything it cannot establish is reported as "cannot tell".

use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use trimtest_core::adapter::{Index, ANY_SPEC, ANY_UNBUILT_SPEC};
use trimtest_core::config::Config;
use trimtest_core::map::CacheEntry;
use trimtest_core::select::{is_stopped, scan, stop_globs, Scan, Tier};
use trimtest_core::{Adapter, Map};

use super::shared::compute;
use crate::Scope;

pub(crate) fn strs(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect()
}

/// What kind of edge a reason describes.
pub(crate) fn edge_kind(reason: &str) -> &'static str {
    if reason.contains("(recorded)") || reason.contains("(function-level)") || reason.contains("changed)") || reason.starts_with("module-level code") || reason.starts_with("executes a method") {
        "recorded_coverage"
    } else if reason.contains(" -> ") || reason.starts_with("reads ") {
        "static_import_chain"
    } else {
        "rule"
    }
}

pub(crate) fn edge_label(kind: &str) -> &'static str {
    match kind {
        "recorded_coverage" => "recorded coverage edge",
        "static_import_chain" => "static import chain",
        "depends_on_all" => "depends on every file",
        _ => "rule",
    }
}

/// The stored selection of the last `select`/`run`, or a fresh one against `base`.
pub(crate) fn load_selection(root: &Path, base: &Option<String>) -> Result<(Value, String)> {
    Ok(match base {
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
    })
}

/// The adapter a changed file belongs to, and one chain per test it selected.
type Picked = (String, Vec<Vec<String>>);

/// Which changed files select the most tests, with the chain of files (and the names linking them) behind each.
pub(crate) fn hubs(root: &Path, top: usize, json: bool, base: Option<String>) -> Result<()> {
    let (sel, source) = load_selection(root, &base)?;
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    let map = Map::load(root)?;
    let sc = scan(root, &adapters, &cfg, map.as_ref())?;

    // changed file -> (adapter, tests it selected); intermediate file -> chains through it
    let mut by_file: BTreeMap<String, Picked> = BTreeMap::new();
    let mut through: BTreeMap<String, usize> = BTreeMap::new();
    let mut full = Vec::new();
    let mut total = 0;
    for a in sel["adapters"].as_array().into_iter().flatten() {
        let name = a["adapter"].as_str().unwrap_or("?").to_string();
        total += a["total_tests"].as_u64().unwrap_or(0);
        if let Some(r) = a["full"].as_str() {
            full.push(json!({ "adapter": name, "reason": r }));
            continue;
        }
        for t in a["selected"].as_array().into_iter().flatten() {
            let reasons = strs(&t["reasons"]);
            for f in strs(&t["files"]) {
                let chain: Vec<String> = reasons.iter().find(|r| r.starts_with(&format!("{f} -> "))).map(|r| r.split(" -> ").map(String::from).collect()).unwrap_or_default();
                for mid in chain.iter().skip(1).take(chain.len().saturating_sub(2)) {
                    *through.entry(mid.clone()).or_default() += 1;
                }
                by_file.entry(f).or_insert_with(|| (name.clone(), Vec::new())).1.push(chain);
            }
        }
    }
    let mut ranked: Vec<_> = by_file.into_iter().collect();
    ranked.sort_by(|a, b| b.1 .1.len().cmp(&a.1 .1.len()).then(a.0.cmp(&b.0)));
    let hubs: Vec<Value> = ranked
        .into_iter()
        .take(top)
        .map(|(file, (adapter, tests))| {
            // The longest chain shows the most of how the change travels.
            let chain = tests.iter().max_by_key(|c| c.len()).cloned().unwrap_or_default();
            let hops: Vec<Value> = chain.windows(2).map(|w| json!({ "file": w[0], "used_by": w[1], "names": linking_names(&adapters, &sc, &adapter, &w[1], &w[0]) })).collect();
            let note = chain.is_empty().then_some("no chain to show: recorded coverage, a changed test, a rule, or the module-level fallback");
            json!({ "file": file, "adapter": adapter, "tests": tests.len(), "chain": hops, "note": note })
        })
        .collect();
    let mut shared: Vec<(String, usize)> = through.into_iter().collect();
    shared.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let shared: Vec<Value> = shared.into_iter().take(top).map(|(file, chains)| json!({ "file": file, "chains": chains })).collect();
    let report = json!({ "source": source, "total_tests": total, "hubs": hubs, "shared": shared, "full": full });
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!("changed files by tests selected ({source}, {total} tests in all):");
    for h in report["hubs"].as_array().into_iter().flatten() {
        println!("  {:>5}  {}", h["tests"], h["file"].as_str().unwrap_or("?"));
        if let Some(n) = h["note"].as_str() {
            println!("           {n}");
        }
        for hop in h["chain"].as_array().into_iter().flatten() {
            let names = strs(&hop["names"]);
            let why = if names.is_empty() { String::new() } else { format!("  (names {})", names.join(", ")) };
            println!("           <- {}{why}", hop["used_by"].as_str().unwrap_or("?"));
        }
    }
    for f in report["full"].as_array().into_iter().flatten() {
        println!("  {} runs everything: {}", f["adapter"].as_str().unwrap_or("?"), f["reason"].as_str().unwrap_or("?"));
    }
    if !shared_is_empty(&report) {
        println!("files most chains pass through:");
        for s in report["shared"].as_array().into_iter().flatten() {
            println!("  {:>5}  {}", s["chains"], s["file"].as_str().unwrap_or("?"));
        }
    }
    Ok(())
}

fn shared_is_empty(report: &Value) -> bool {
    report["shared"].as_array().is_none_or(|a| a.is_empty())
}

/// Up to three names by which `from` reaches `to`.
fn linking_names(adapters: &[Box<dyn Adapter>], sc: &Scan, adapter: &str, from: &str, to: &str) -> Vec<String> {
    let Some((a, g)) = adapters.iter().zip(&sc.graphs).find(|(a, _)| a.name() == adapter) else { return vec![] };
    let Some(entry) = g.get(from) else { return vec![] };
    // An index holding only the target, so resolving an import answers "does it lead there?".
    let mut idx = Index::default();
    idx.files.insert(to.to_string());
    for (path, e) in g {
        for sym in &e.ex.provides {
            // Type declarations elsewhere still decide how an extension is reached.
            if path == to || sym.starts_with("type:") || sym.starts_with("own:") {
                idx.provides.entry(sym.clone()).or_default().push(path.clone());
            }
        }
    }
    let by_symbol: Vec<String> =
        entry.ex.imports.iter().filter_map(|spec| spec.strip_prefix("sym:").filter(|_| a.resolve(from, spec, &idx).iter().any(|t| t == to))).take(3).map(String::from).collect();
    if !by_symbol.is_empty() {
        return by_symbol;
    }
    // Followed declaration by declaration (`Adapter::reach_units`): what a unit of `from` mentions that a unit of `to` declares.
    let (Some(users), Some(declared)) = (entry.units.as_ref(), g.get(to).and_then(|e| e.units.as_ref())) else { return vec![] };
    let names: std::collections::BTreeSet<&str> = declared.iter().flat_map(|u| u.names.iter().map(String::as_str)).filter(|n| !n.starts_with('\u{1}')).collect();
    let mut found: Vec<String> = users.iter().flat_map(|u| u.refs.iter()).filter(|r| names.contains(r.as_str())).cloned().collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    found.truncate(3);
    found
}

pub(crate) fn explain(root: &Path, path: &str, json: bool, base: Option<String>) -> Result<()> {
    let path = path.trim_start_matches("./");
    let (sel, source) = load_selection(root, &base)?;
    let mut report = report(root, path, &sel, &source);
    if report["selected"] == true && report["tier"] == "static" {
        add_every_file_causes(root, path, &mut report)?;
    }
    let adapter = report["adapter"].as_str().or(report["verdict"]["adapter"].as_str()).map(String::from);
    report["notes"] = json!(adapter_notes(root, adapter.as_deref())?);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&report);
    }
    Ok(())
}

/// A hop of a chain as (imported file, importing file).
pub(crate) type Hop = (String, String);

/// Most causes named for one hop.
const MAX_CAUSES: usize = 5;

/// The hops of a static chain reason, in order.
pub(crate) fn hops_of(reason: &str) -> Vec<Hop> {
    let files: Vec<&str> = reason.split(" -> ").collect();
    files.windows(2).map(|w| (w[0].to_string(), w[1].to_string())).collect()
}

/// Of the hops given per adapter, the ones no import backs because the importer depends on every file. Each comes
/// with what makes it so: the imports from the importer to a file that says why, and that reason.
pub(crate) fn every_file_hops(root: &Path, wanted: &BTreeMap<String, BTreeSet<Hop>>) -> Result<BTreeMap<Hop, Vec<String>>> {
    let mut out = BTreeMap::new();
    if wanted.values().all(|h| h.is_empty()) {
        return Ok(out);
    }
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    let map = Map::load(root)?;
    let sc = scan(root, &adapters, &cfg, map.as_ref())?;
    for (a, g) in adapters.iter().zip(&sc.graphs) {
        let name = a.name();
        let Some(hops) = wanted.get(&name) else { continue };
        let mut idx = Index::default();
        for (p, e) in g {
            idx.files.insert(p.clone());
            for sym in &e.ex.provides {
                idx.provides.entry(sym.clone()).or_default().push(p.clone());
            }
        }
        // A deleted or renamed file is gone from the tree, but the import that names it is still an import.
        idx.files.extend(hops.iter().map(|(dep, _)| dep.clone()));
        let old = map.as_ref().and_then(|m| m.cache.get(&name));
        let resolves = |e: &CacheEntry, from: &str, to: &str| e.ex.imports.iter().filter(|s| s.as_str() != ANY_SPEC).any(|s| a.resolve(from, s, &idx).iter().any(|t| t == to));
        let imports = |from: &str, to: &str| g.get(from).is_some_and(|e| resolves(e, from, to)) || (!g.contains_key(to) && old.and_then(|c| c.get(from)).is_some_and(|e| resolves(e, from, to)));
        let broad =
            |f: &str| g.get(f).is_some_and(|e| e.ex.imports.iter().any(|s| s == ANY_SPEC) || e.edges.iter().any(|t| t == ANY_SPEC || t == ANY_UNBUILT_SPEC) || e.ex.reads.iter().any(|r| r == "**"));
        let stop = stop_globs(&cfg, &name);
        let causes = |from: &str| -> Vec<String> {
            let mut found = Vec::new();
            let mut parent: BTreeMap<&str, &str> = BTreeMap::new();
            let mut queue = VecDeque::from([from]);
            while let Some(f) = queue.pop_front() {
                let Some((f, entry)) = g.get_key_value(f) else { continue };
                if !entry.ex.is_test && is_stopped(stop, f) {
                    continue;
                }
                if let Some(why) = sc.sources.get(f).and_then(|src| a.every_file_cause(f, src, entry.ex.is_test)) {
                    let mut path = vec![f.as_str()];
                    while let Some(&p) = parent.get(path[path.len() - 1]) {
                        path.push(p);
                    }
                    path.reverse();
                    found.push(format!("{}, {why}", path.join(" -> ")));
                    if found.len() == MAX_CAUSES {
                        break;
                    }
                }
                for to in &entry.edges {
                    if to != from && !parent.contains_key(to.as_str()) && g.contains_key(to) && imports(f, to) {
                        parent.insert(to.as_str(), f.as_str());
                        queue.push_back(to.as_str());
                    }
                }
            }
            found
        };
        for hop in hops {
            if broad(&hop.1) && !imports(&hop.1, &hop.0) {
                let found = causes(&hop.1);
                if !found.is_empty() {
                    out.insert(hop.clone(), found);
                }
            }
        }
    }
    Ok(out)
}

/// Relabel the chains of a selected test that hold an every-file hop, and say what is behind them.
fn add_every_file_causes(root: &Path, test: &str, report: &mut Value) -> Result<()> {
    let adapter = report["adapter"].as_str().unwrap_or("").to_string();
    let hops = |e: &Value| {
        let reason = e["reason"].as_str().unwrap_or("");
        match reason.strip_prefix("reads ") {
            Some(file) => vec![(file.to_string(), test.to_string())],
            None if e["kind"] == "static_import_chain" => hops_of(reason),
            None => Vec::new(),
        }
    };
    let chains: Vec<Vec<Hop>> = report["edges"].as_array().into_iter().flatten().map(hops).collect();
    let found = every_file_hops(root, &BTreeMap::from([(adapter, chains.iter().flatten().cloned().collect())]))?;
    let mut causes: Vec<String> = Vec::new();
    for (i, hops) in chains.iter().enumerate() {
        for (j, hop) in hops.iter().enumerate() {
            let Some(behind) = found.get(hop) else { continue };
            report["edges"][i]["kind"] = "depends_on_all".into();
            // From the test down to the importer, then on to the file behind it.
            let mut lead: Vec<&str> = hops[j + 1..].iter().map(|(_, importer)| importer.as_str()).collect();
            lead.reverse();
            for cause in behind {
                let full = if lead.first() == Some(&test) { format!("{} -> {cause}", lead.join(" -> ")) } else { cause.clone() };
                if !causes.contains(&full) {
                    causes.push(full);
                }
            }
        }
    }
    if !causes.is_empty() {
        report["depends_on_all"] = json!(causes);
    }
    Ok(())
}

/// The notes of the named adapter (see `Adapter::notes`), found by detecting the project's adapters again.
fn adapter_notes(root: &Path, adapter: Option<&str>) -> Result<Vec<String>> {
    let Some(name) = adapter else { return Ok(Vec::new()) };
    let cfg = Config::load(root)?;
    let adapters = trimtest_adapters::detect(root, &cfg);
    Ok(adapters.iter().find(|a| a.name() == name).map(|a| a.notes()).unwrap_or_default())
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
            r["more_reasons"] = t.get("more_reasons").cloned().unwrap_or(json!(0));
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
        r["no_known_test"] = (strs(&sel["unobserved"]).iter().any(|c| c == path) && !strs(&sel["partly_reached"]).iter().any(|c| c == path)).into();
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
    if a.name().starts_with("playwright") && !cfg.playwright.stop_at.is_empty() {
        detail.push(format!("[playwright] stop_at is set ({}): a change to a matching file selects a spec only through [map]", cfg.playwright.stop_at.join(", ")));
    }
    if valid.is_none() && rec.is_none() {
        caveats.push("it has no recording, so only the import graph was consulted: a dynamic dependency would be invisible (`trimtest record --coverage` measures them)".to_string());
    }
    let unobserved = strs(&sel["unobserved"]);
    if !unobserved.is_empty() {
        caveats.push(format!("cannot tell whether {} affect it: no import, recording or [map] rule links it to them", unobserved.join(", ")));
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
        for c in strs(&r["depends_on_all"]) {
            println!("  depends on every file: {c}");
        }
        if let Some(n) = r["more_reasons"].as_u64().filter(|n| *n > 0) {
            println!("  - ... and {n} more reasons");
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
    for n in strs(&r["notes"]) {
        println!("  note: {n}");
    }
}
