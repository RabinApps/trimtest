use crate::adapter::{under_root, Adapter, Index, Unit, UnitKind};
use crate::config::Config;
use crate::glob;
use crate::map::{CacheEntry, Map, RecEntry};
use crate::hash_bytes;
use anyhow::{bail, Result};
use ignore::WalkBuilder;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::process::Command as Proc;

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
pub const SKIP_DIRS: &[&str] = &["node_modules", "target", ".git", ".trimtest", "__pycache__", ".venv", "venv", ".dart_tool", ".build", "build", "dist", ".gradle", "Pods", "zig-cache", ".zig-cache", "zig-out"];
/// Changed files with these extensions cannot affect test results.
const INERT_EXT: &[&str] = &["md", "markdown", "txt", "png", "jpg", "jpeg", "gif", "svg", "ico", "rst", "license"];

/// The current state of the working tree, parsed once and shared by all adapters.
pub struct Scan {
    pub snap: BTreeMap<String, String>,
    /// adapter index -> path -> extraction cache entry (edges resolved against the current tree).
    pub graphs: Vec<BTreeMap<String, CacheEntry>>,
    /// Sources of files owned by at least one adapter.
    pub sources: BTreeMap<String, String>,
    pub commit: String,
}

pub fn scan(root: &Path, adapters: &[Box<dyn Adapter>], cfg: &Config, old: Option<&Map>) -> Result<Scan> {
    let mut snap = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut paths: Vec<String> = Vec::new();

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !(e.file_type().map(|t| t.is_dir()).unwrap_or(false) && SKIP_DIRS.contains(&name.as_ref()))
        })
        .build();
    for entry in walker {
        let entry = entry?;
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let rel = entry.path().strip_prefix(root)?.to_string_lossy().replace('\\', "/");
        if cfg.ignore.iter().any(|g| glob::matches(g, &rel)) {
            continue;
        }
        paths.push(rel);
    }

    for rel in &paths {
        let abs = root.join(rel);
        let too_big = std::fs::metadata(&abs).map(|m| m.len() > MAX_FILE_BYTES).unwrap_or(true);
        let bytes = if too_big { Vec::new() } else { std::fs::read(&abs).unwrap_or_default() };
        let owner = adapters.iter().find(|a| a.owns(rel));
        let fp = match (owner, std::str::from_utf8(&bytes)) {
            (Some(a), Ok(src)) if !too_big => {
                sources.insert(rel.clone(), src.to_string());
                a.fingerprint(rel, src)
            }
            _ => hash_bytes(&bytes),
        };
        snap.insert(rel.clone(), fp);
    }

    let mut graphs = Vec::new();
    for a in adapters {
        let old_cache = old.and_then(|m| m.cache.get(&a.name()));
        let mut entries: BTreeMap<String, CacheEntry> = BTreeMap::new();
        let mut idx = Index::default();
        for rel in paths.iter().filter(|p| a.owns(p)) {
            let Some(src) = sources.get(rel) else { continue };
            let fp = a.fingerprint(rel, src);
            let (ex, units) = match old_cache.and_then(|c| c.get(rel)) {
                Some(hit) if hit.fp == fp && hit.units.is_some() => (hit.ex.clone(), hit.units.clone()),
                Some(hit) if hit.fp == fp => (hit.ex.clone(), a.units(rel, src)),
                _ => (a.extract(rel, src), a.units(rel, src)),
            };
            idx.files.insert(rel.clone());
            for sym in &ex.provides {
                idx.provides.entry(sym.clone()).or_default().push(rel.clone());
            }
            entries.insert(rel.clone(), CacheEntry { fp, ex, edges: Vec::new(), units });
        }
        let froms: Vec<String> = entries.keys().cloned().collect();
        for from in froms {
            let mut edges: BTreeSet<String> = BTreeSet::new();
            for spec in &entries[&from].ex.imports {
                for target in a.resolve(&from, spec, &idx) {
                    if target != from && idx.has(&target) {
                        edges.insert(target);
                    }
                }
            }
            entries.get_mut(&from).unwrap().edges = edges.into_iter().collect();
        }
        graphs.push(entries);
    }

    Ok(Scan { snap, graphs, sources, commit: git_head(root) })
}

impl Scan {
    pub fn to_map(&self, adapters: &[Box<dyn Adapter>]) -> Map {
        let mut cache = BTreeMap::new();
        for (a, g) in adapters.iter().zip(&self.graphs) {
            cache.insert(a.name(), g.clone());
        }
        Map {
            version: crate::map::MAP_VERSION,
            created: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            commit: self.commit.clone(),
            snap: self.snap.clone(),
            cache,
            rec: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct SelectedTest {
    pub test: String,
    pub reason: String,
    /// 0 = failed last run, 1 = changed/new, 2 = affected
    pub rank: u8,
}

#[derive(Debug, Serialize, Clone)]
pub struct AdapterSelection {
    pub adapter: String,
    pub full: Option<String>,
    pub total_tests: usize,
    pub selected: Vec<SelectedTest>,
}

#[derive(Debug, Serialize, Clone)]
pub struct Selection {
    pub baseline: String,
    pub changed: Vec<String>,
    /// Changed files that no test is known to reach.
    pub unobserved: Vec<String>,
    pub adapters: Vec<AdapterSelection>,
}

/// How "what changed" is determined.
pub enum Baseline<'a> {
    /// Compare against the recorded map by fingerprint (works on uncommitted edits).
    Map(&'a Map),
    /// Compare against a git ref; no map is needed.
    Git { changed: Vec<String>, deleted: Vec<String>, label: String },
}

/// Which evidence selection may use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    /// Use recorded coverage for tests that have a valid recording; static graph for the rest.
    Auto,
    /// Ignore recordings.
    Static,
}

pub fn select(scan: &Scan, adapters: &[Box<dyn Adapter>], cfg: &Config, baseline: &Baseline, failed: &[String], recorded: Option<&Map>, tier: Tier) -> Result<Selection> {
    let (changed, deleted, old_map, label): (Vec<String>, Vec<String>, Option<&Map>, String) = match baseline {
        Baseline::Map(m) => {
            let mut changed = Vec::new();
            let mut deleted = Vec::new();
            for (p, fp) in &scan.snap {
                if m.snap.get(p) != Some(fp) {
                    changed.push(p.clone());
                }
            }
            for p in m.snap.keys() {
                if !scan.snap.contains_key(p) {
                    deleted.push(p.clone());
                }
            }
            (changed, deleted, Some(*m), format!("map {}", short(&m.commit)))
        }
        Baseline::Git { changed, deleted, label } => (
            changed.iter().filter(|p| scan.snap.contains_key(*p)).cloned().collect(),
            deleted.clone(),
            None,
            label.clone(),
        ),
    };
    let all_changed: Vec<String> = changed.iter().chain(deleted.iter()).cloned().collect();

    let mut out = Vec::new();
    let mut handled: BTreeSet<String> = BTreeSet::new();
    let mut unobserved: BTreeSet<String> = BTreeSet::new();

    for (ai, a) in adapters.iter().enumerate() {
        let graph = &scan.graphs[ai];
        let tests: Vec<&String> = graph.iter().filter(|(_, e)| e.ex.is_test).map(|(p, _)| p).collect();
        let mut sel = AdapterSelection { adapter: a.name(), full: None, total_tests: tests.len(), selected: Vec::new() };

        // 1. Full-run triggers.
        let triggers = a.full_run_triggers();
        let extra = cfg.full_run.extra.clone();
        let mut full_reason = None;
        for c in &all_changed {
            let t_hit = under_root(a.root(), c) && triggers.iter().any(|g| glob::matches(g, c));
            if t_hit || extra.iter().any(|g| glob::matches(g, c)) {
                full_reason = Some(format!("{c} is a full-run trigger"));
                handled.insert(c.clone());
                break;
            }
        }
        // Deleting a tracked source file we cannot trace without a map edge -> be conservative.
        if full_reason.is_none() && old_map.is_none() {
            if let Some(d) = deleted.iter().find(|d| a.owns(d)) {
                full_reason = Some(format!("{d} was deleted and there is no map to trace its dependents"));
            }
        }
        if let Some(r) = full_reason {
            sel.selected = tests.iter().map(|t| SelectedTest { test: (*t).clone(), reason: r.clone(), rank: 2 }).collect();
            sel.full = Some(r);
            out.push(sel);
            continue;
        }

        // 2. Reverse dependency graph: current edges plus edges recorded in the map (covers deletions).
        let mut rev: HashMap<&str, Vec<&str>> = HashMap::new();
        for (p, e) in graph {
            for t in &e.edges {
                rev.entry(t.as_str()).or_default().push(p.as_str());
            }
        }
        if let Some(old_cache) = old_map.and_then(|m| m.cache.get(&a.name())) {
            for (p, e) in old_cache {
                if !graph.contains_key(p) {
                    continue;
                }
                for t in &e.edges {
                    rev.entry(t.as_str()).or_default().push(p.as_str());
                }
            }
        }

        // Recorded tier: only trust a recording made against the current version of the test file.
        let rec: Option<&BTreeMap<String, RecEntry>> = if tier == Tier::Auto { recorded.and_then(|m| m.rec.get(&a.name())) } else { None };
        let valid_rec = |t: &str| -> Option<&RecEntry> { rec.and_then(|r| r.get(t)).filter(|e| graph.get(t).map(|g| g.fp == e.fp).unwrap_or(false)) };
        let mut rec_hit: BTreeSet<&str> = BTreeSet::new();
        if let Some(r) = rec {
            for (t, e) in r {
                if valid_rec(t).is_some() {
                    for c in &all_changed {
                        if e.files.binary_search(c).is_ok() {
                            rec_hit.insert(c.as_str());
                        }
                    }
                }
            }
        }

        let mut chosen: BTreeMap<String, SelectedTest> = BTreeMap::new();
        let mut add = |t: &str, reason: String, rank: u8| {
            if !graph.get(t).map(|e| e.ex.is_test).unwrap_or(false) {
                return;
            }
            chosen.entry(t.to_string()).and_modify(|s| s.rank = s.rank.min(rank)).or_insert(SelectedTest { test: t.to_string(), reason, rank });
        };

        // 3. Propagate each owned change through the reverse graph.
        for seed in all_changed.iter().filter(|c| a.owns(c)) {
            handled.insert(seed.clone());
            let mut parent: HashMap<&str, &str> = HashMap::new();
            let mut seen: BTreeSet<&str> = BTreeSet::new();
            let mut queue: VecDeque<&str> = VecDeque::new();
            seen.insert(seed.as_str());
            queue.push_back(seed.as_str());
            let mut reached_test = false;
            while let Some(n) = queue.pop_front() {
                if let Some(importers) = rev.get(n) {
                    for &imp in importers {
                        if seen.insert(imp) {
                            parent.insert(imp, n);
                            queue.push_back(imp);
                        }
                    }
                }
            }
            for &r in &seen {
                if !graph.get(r).map(|e| e.ex.is_test).unwrap_or(false) {
                    continue;
                }
                if r != seed.as_str() && valid_rec(r).is_some() {
                    // Measured execution replaces the static guess for this test (see below).
                    continue;
                }
                reached_test = true;
                if r == seed {
                    add(r, "test changed".to_string(), 1);
                } else {
                    let mut chain = vec![r];
                    let mut cur = r;
                    while let Some(&p) = parent.get(cur) {
                        chain.push(p);
                        cur = p;
                    }
                    let hops: Vec<&str> = chain.iter().rev().cloned().collect();
                    add(r, hops.join(" -> "), 2);
                }
            }
            if !reached_test && !rec_hit.contains(seed.as_str()) && !deleted.contains(seed) {
                unobserved.insert(seed.clone());
            }
            // Scope files (conftest.py etc.) affect everything beneath their directory.
            if let Some(dir) = a.scope_dir(seed) {
                for t in &tests {
                    if under_root(&dir, t) {
                        add(t, format!("{seed} changed (applies to {dir}/)"), 1);
                    }
                }
            }
        }

        // 3b. Recorded tier: tests that actually executed a changed file, narrowed to the
        // changed functions/statements when line-level data is available.
        if let Some(r) = rec {
            let old_cache = recorded.and_then(|m| m.cache.get(&a.name()));
            for (t, e) in r {
                if valid_rec(t).is_none() {
                    continue;
                }
                for f in all_changed.iter().filter(|c| e.files.binary_search(c).is_ok()) {
                    let new_units = graph.get(f.as_str()).and_then(|g| g.units.as_ref());
                    let old_units = old_cache.and_then(|c| c.get(f.as_str())).and_then(|c| c.units.as_ref());
                    let reason = match (new_units, old_units, e.exec.get(f)) {
                        (Some(n), Some(o), Some(exec)) => {
                            let importers: Vec<&str> = rev.get(f.as_str()).map(|v| v.iter().copied().filter(|g| e.files.binary_search(&g.to_string()).is_ok()).collect()).unwrap_or_default();
                            unit_decision(f, o, n, exec, e, &importers, old_cache)
                        }
                        // No line-level data or no parse: the whole file counts.
                        _ => Some(format!("executes {f} (recorded)")),
                    };
                    if let Some(reason) = reason {
                        add(t, reason, 2);
                        break;
                    }
                }
            }
        }

        // 4. New tests (not seen when the map was recorded) always run.
        if let Some(old_cache) = old_map.and_then(|m| m.cache.get(&a.name())) {
            for t in &tests {
                if !old_cache.contains_key(*t) {
                    add(t, "new test".to_string(), 1);
                }
            }
        }

        // 5. User-declared path mappings (E2E suites with no import link to app code).
        for c in &all_changed {
            for (pat, targets) in &cfg.map {
                if glob::matches(pat, c) {
                    handled.insert(c.clone());
                    for t in &tests {
                        if targets.iter().any(|g| glob::matches(g, t)) {
                            add(t, format!("mapped from {c} via [{pat}]"), 2);
                        }
                    }
                }
            }
        }

        // 6. Non-code files (fixtures, snapshots, data): tests whose source mentions the file name.
        for c in changed.iter().filter(|c| !adapters.iter().any(|x| x.owns(c))) {
            if handled.contains(c) {
                continue;
            }
            if INERT_EXT.contains(&c.rsplit('.').next().unwrap_or("")) {
                handled.insert(c.clone());
                continue;
            }
            let base = c.rsplit('/').next().unwrap_or(c);
            let mut hit = false;
            for t in &tests {
                if scan.sources.get(*t).map(|s| s.contains(base)).unwrap_or(false) {
                    add(t, format!("mentions {base}"), 2);
                    hit = true;
                }
            }
            if hit {
                handled.insert(c.clone());
            }
        }

        // 7. Failed last time.
        for f in failed {
            if graph.contains_key(f) {
                add(f, "failed last run".to_string(), 0);
            }
        }

        let mut v: Vec<SelectedTest> = chosen.into_values().collect();
        v.sort_by(|x, y| x.rank.cmp(&y.rank).then(x.test.cmp(&y.test)));
        sel.selected = v;
        out.push(sel);
    }

    for c in &changed {
        if !handled.contains(c) && !INERT_EXT.contains(&c.rsplit('.').next().unwrap_or("")) {
            unobserved.insert(c.clone());
        }
    }

    Ok(Selection { baseline: label, changed: all_changed, unobserved: unobserved.into_iter().collect(), adapters: out })
}

fn short(sha: &str) -> String {
    sha.chars().take(10).collect()
}

pub fn git_head(root: &Path) -> String {
    Proc::new("git").args(["rev-parse", "HEAD"]).current_dir(root).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Files changed relative to `base` (merge-base when available), including untracked files.
pub fn git_changes(root: &Path, base: &str) -> Result<Baseline<'static>> {
    let git = |args: &[&str]| -> Result<String> {
        let o = Proc::new("git").args(args).current_dir(root).output()?;
        if !o.status.success() {
            bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&o.stdout).to_string())
    };
    let from = git(&["merge-base", base, "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_else(|_| base.to_string());
    let mut changed = BTreeSet::new();
    let mut deleted = BTreeSet::new();
    for line in git(&["diff", "--name-status", "--no-renames", &from])?.lines() {
        let mut it = line.splitn(2, '\t');
        let (st, path) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
        if path.is_empty() {
            continue;
        }
        if st.starts_with('D') {
            deleted.insert(path.to_string());
        } else {
            changed.insert(path.to_string());
        }
    }
    for p in git(&["ls-files", "--others", "--exclude-standard"])?.lines() {
        changed.insert(p.to_string());
    }
    Ok(Baseline::Git { changed: changed.into_iter().collect(), deleted: deleted.into_iter().collect(), label: format!("git {}", short(&from)) })
}

/// Selection that runs every test (no baseline available, or user asked for `--full`).
pub fn full_selection(scan: &Scan, adapters: &[Box<dyn Adapter>], reason: &str) -> Selection {
    let out = adapters
        .iter()
        .zip(&scan.graphs)
        .map(|(a, g)| {
            let selected: Vec<SelectedTest> = g.iter().filter(|(_, e)| e.ex.is_test).map(|(p, _)| SelectedTest { test: p.clone(), reason: reason.to_string(), rank: 2 }).collect();
            AdapterSelection { adapter: a.name(), full: Some(reason.to_string()), total_tests: selected.len(), selected }
        })
        .collect();
    Selection { baseline: "none".into(), changed: vec![], unobserved: vec![], adapters: out }
}

/// Function-level decision for one test and one changed file it executed.
/// `exec` = function keys the test ran in `file` (from the recording, i.e. the old version).
fn unit_decision(file: &str, old: &[Unit], new: &[Unit], exec: &[String], rec: &RecEntry, importers: &[&str], old_cache: Option<&BTreeMap<String, CacheEntry>>) -> Option<String> {
    let om: HashMap<&str, &Unit> = old.iter().map(|u| (u.key.as_str(), u)).collect();
    let nm: HashMap<&str, &Unit> = new.iter().map(|u| (u.key.as_str(), u)).collect();
    let keys: BTreeSet<&str> = om.keys().chain(nm.keys()).copied().collect();
    for k in keys {
        let (o, n) = (om.get(k), nm.get(k));
        if let (Some(o), Some(n)) = (o, n) {
            if o.hash == n.hash {
                continue;
            }
        }
        let u = o.or(n).copied().unwrap();
        match u.kind {
            UnitKind::Func => {
                // A function that is new in this version cannot have run before.
                if o.is_some() && exec.iter().any(|x| x == k) {
                    return Some(format!("executes {file}::{k} (function-level)"));
                }
            }
            UnitKind::Class | UnitKind::Stmt => {
                let names: BTreeSet<&str> = o.iter().chain(n.iter()).flat_map(|u| u.names.iter().map(String::as_str)).collect();
                if names.is_empty() {
                    return Some(format!("module-level code in {file} changed ({k})"));
                }
                if u.kind == UnitKind::Class {
                    let prefix = format!("{}.", k.trim_start_matches("class:"));
                    if exec.iter().any(|x| x.starts_with(&prefix)) {
                        return Some(format!("executes a method of {} (class header changed)", k.trim_start_matches("class:")));
                    }
                }
                // Name-based propagation: executed code (here and in importers) that mentions a
                // changed name. Statements and class headers run on import, so they always count.
                let mentions = |units: &[Unit], ran: Option<&Vec<String>>, skip_key: Option<&str>| -> Option<String> {
                    for v in units {
                        if Some(v.key.as_str()) == skip_key {
                            continue;
                        }
                        if v.kind == UnitKind::Func && ran.map(|r| !r.contains(&v.key)).unwrap_or(false) {
                            continue;
                        }
                        if v.refs.iter().any(|r| r == "*") {
                            return Some("*".to_string());
                        }
                        if let Some(nm) = names.iter().find(|nm| v.refs.iter().any(|r| r == **nm)) {
                            return Some(nm.to_string());
                        }
                    }
                    None
                };
                if let Some(name) = mentions(old, Some(&exec.to_vec()), Some(k)) {
                    return Some(format!("reads {name} from {file} ({k} changed)"));
                }
                for g in importers {
                    let Some(gu) = old_cache.and_then(|c| c.get(*g)).and_then(|c| c.units.as_ref()) else {
                        return Some(format!("imports {file}, whose {k} changed (no unit data for {g})"));
                    };
                    if let Some(name) = mentions(gu, rec.exec.get(*g), None) {
                        return Some(format!("{g} reads {name} from {file} ({k} changed)"));
                    }
                }
            }
        }
    }
    None
}
