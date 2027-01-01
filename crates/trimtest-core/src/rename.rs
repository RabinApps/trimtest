//! Carrying baseline state across renamed or moved files.
//!
//! Fingerprints are content-based but keyed by path, so a `git mv` looks like a deletion plus an addition: the
//! old path's recording and edges are lost and a deleted file nothing can be traced from forces a full run. A
//! rename is recognised here only when it is provable, and everything else keeps the conservative behaviour.
//!
//! A pair (old path gone, new path added) is a *candidate* when the content fingerprint matches and is unique on
//! both sides (an empty `__init__.py` exists many times: ambiguous, never matched). A candidate becomes a *move*
//! only when resolution is provably unchanged:
//!
//! * the file's own imports resolve to the same files after mapping every moved path (its edges are equal);
//! * every file that imported it is textually unchanged and still has the edge to the new path (an importer
//!   whose import line had to be edited, or that no longer resolves, means the move altered resolution);
//! * the file reads nothing at run time, loads nothing dynamically and is not a scope file (`conftest.py`);
//! * a moved test sees the same scope files (`conftest.py` chain) as before.
//!
//! Candidates that fail any rule are dropped, repeatedly, until the rest are consistent with each other.
//! The moves remap the old map's cache keys and edges, recordings (`rec` keys, `files`, `exec`) and snapshot, and
//! the old path stops counting as a deletion. The new path still counts as changed, so a renamed test always
//! runs once and tests that statically reach a moved source file are still selected; only recorded tests whose
//! executed units are identical skip it.

use crate::adapter::{under_root, Adapter, ANY_SOURCE_SPEC, ANY_SPEC};
use crate::map::{CacheEntry, Map};
use crate::select::{Scan, SelectedTest};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One proven rename inside one adapter's graph.
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub adapter: String,
    pub from: String,
    pub to: String,
    /// The old path had a recording that was carried to the new path.
    pub recorded: bool,
}

#[derive(Default, Debug)]
pub struct Renames {
    pub moves: Vec<Move>,
}

/// Old path -> new path for every file whose content fingerprint is unique among the removed files and
/// unique among the added files. Several removed or several added files with one fingerprint (copies,
/// empty files, a split) are ambiguous and match nothing.
pub fn unique_matches(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut gone: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut added: HashMap<&str, Vec<&str>> = HashMap::new();
    for (p, fp) in old {
        if !new.contains_key(p) {
            gone.entry(fp.as_str()).or_default().push(p.as_str());
        }
    }
    for (p, fp) in new {
        if !old.contains_key(p) {
            added.entry(fp.as_str()).or_default().push(p.as_str());
        }
    }
    let mut out = BTreeMap::new();
    for (fp, g) in &gone {
        if fp.starts_with("unreadable:") {
            continue;
        }
        if let (&[from], Some(&[to])) = (g.as_slice(), added.get(fp).map(Vec::as_slice)) {
            out.insert(from.to_string(), to.to_string());
        }
    }
    out
}

/// The files of `graph` that give `test` its scope (`conftest.py` and friends), with their fingerprints.
fn scope_chain<'a>(graph: &'a BTreeMap<String, CacheEntry>, test: &str, scope: &dyn Fn(&str) -> Option<String>) -> BTreeSet<(&'a str, &'a str)> {
    graph.iter().filter(|(p, _)| scope(p).map(|d| under_root(&d, test)).unwrap_or(false)).map(|(p, e)| (p.as_str(), e.fp.as_str())).collect()
}

/// A package `__init__.py`. A move may land on one: it only adds scope beneath the package, and the changed file's
/// scope then selects every test there that has no valid recording. Leaving one is still blocked, because that
/// removes scope from tests that may be selected only through it.
fn is_package_init(p: &str) -> bool {
    p.rsplit('/').next() == Some("__init__.py")
}

/// Keep the candidates (old path -> new path) whose move provably leaves resolution unchanged; see the module docs.
pub fn valid_moves(old: &BTreeMap<String, CacheEntry>, new: &BTreeMap<String, CacheEntry>, mut cand: BTreeMap<String, String>, scope: &dyn Fn(&str) -> Option<String>) -> BTreeMap<String, String> {
    cand.retain(|from, to| {
        let (Some(o), Some(n)) = (old.get(from), new.get(to)) else { return false };
        let opaque = |e: &CacheEntry| !e.ex.reads.is_empty() || e.ex.imports.iter().any(|i| i == ANY_SPEC);
        o.fp == n.fp
            && o.ex.is_test == n.ex.is_test
            && scope(from).is_none()
            && (scope(to).is_none() || is_package_init(to))
            && !opaque(o)
            && !opaque(n)
            && (!o.ex.is_test || scope_chain(old, from, scope) == scope_chain(new, to, scope))
    });
    let mut importers: HashMap<&str, Vec<&str>> = HashMap::new();
    for (p, e) in old {
        for t in &e.edges {
            importers.entry(t.as_str()).or_default().push(p.as_str());
        }
    }
    // A file with a computed load imports every non-test file through one marker edge (`ANY_SOURCE_SPEC`). The edges
    // compared below are what that marker stands for, as if each file were named.
    let any = |e: &CacheEntry| e.edges.iter().any(|t| t == ANY_SOURCE_SPEC);
    let old_any: Vec<&str> = old.iter().filter(|(_, e)| any(e)).map(|(p, _)| p.as_str()).collect();
    let new_non_test: BTreeSet<&str> = new.iter().filter(|(_, e)| !e.ex.is_test).map(|(p, _)| p.as_str()).collect();
    loop {
        let mapped_path = |t: &'_ str| -> String { cand.get(t).cloned().unwrap_or_else(|| t.to_string()) };
        let old_non_test: BTreeSet<String> = old.iter().filter(|(_, e)| !e.ex.is_test).map(|(p, _)| mapped_path(p)).collect();
        let differ: Vec<&str> = old_non_test.iter().map(String::as_str).filter(|p| !new_non_test.contains(p)).chain(new_non_test.iter().copied().filter(|p| !old_non_test.contains(*p))).collect();
        // `f` is unchanged text whose resolution maps one to one onto the new graph.
        let consistent = |f: &str| -> bool {
            let target = cand.get(f).map(String::as_str).unwrap_or(f);
            let (Some(o), Some(n)) = (old.get(f), new.get(target)) else { return false };
            if o.fp != n.fp {
                return false;
            }
            let mapped: BTreeSet<&str> = o.edges.iter().filter(|t| *t != ANY_SOURCE_SPEC).map(|t| cand.get(t).map(String::as_str).unwrap_or(t.as_str())).collect();
            let now: BTreeSet<&str> = n.edges.iter().filter(|t| *t != ANY_SOURCE_SPEC).map(String::as_str).collect();
            // The files each side's marker adds (never the file itself).
            let (old_marker, new_marker) = (any(o), any(n));
            let in_old = |x: &str| old_marker && x != target && old_non_test.contains(x);
            let in_new = |x: &str| new_marker && x != target && new_non_test.contains(x);
            mapped.iter().all(|x| now.contains(x) || in_new(x))
                && now.iter().all(|x| mapped.contains(x) || in_old(x))
                && match (old_marker, new_marker) {
                    (false, false) => true,
                    (true, true) => differ.iter().all(|x| *x == target || if old_non_test.contains(*x) { now.contains(x) } else { mapped.contains(x) }),
                    (true, false) => old_non_test.iter().all(|x| x == target || now.contains(x.as_str())),
                    (false, true) => new_non_test.iter().all(|x| *x == target || mapped.contains(x)),
                }
        };
        // The files with a computed load import every file that was not a test.
        let any_consistent = old_any.iter().all(|f| consistent(f));
        let imported_by_any = |c: &str| old.get(c).is_some_and(|e| !e.ex.is_test);
        let bad: Vec<String> = cand
            .keys()
            .filter(|c| !(consistent(c) && importers.get(c.as_str()).map(|v| v.iter().all(|i| consistent(i))).unwrap_or(true) && (any_consistent || !imported_by_any(c))))
            .cloned()
            .collect();
        if bad.is_empty() {
            return cand;
        }
        for b in bad {
            cand.remove(&b);
        }
    }
}

impl Renames {
    /// Renames between the baseline `old` and the tree `scan` describes. Empty when the map's cached
    /// extractions were written by another trimtest version.
    pub fn detect(old: &Map, scan: &Scan, adapters: &[Box<dyn Adapter>]) -> Renames {
        let mut out = Renames::default();
        if old.tool != crate::map::TOOL_VERSION {
            return out;
        }
        let candidates = unique_matches(&old.snap, &scan.snap);
        if candidates.is_empty() {
            return out;
        }
        for (a, new_g) in adapters.iter().zip(&scan.graphs) {
            let Some(old_g) = old.cache.get(&a.name()) else { continue };
            let cand: BTreeMap<String, String> = candidates.iter().filter(|(f, t)| old_g.contains_key(*f) && new_g.contains_key(*t)).map(|(f, t)| (f.clone(), t.clone())).collect();
            for (from, to) in valid_moves(old_g, new_g, cand, &|p| a.scope_dir(p)) {
                let recorded = old.rec.get(&a.name()).map(|r| r.contains_key(&from)).unwrap_or(false);
                out.moves.push(Move { adapter: a.name(), from, to, recorded });
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.moves.is_empty()
    }

    fn of(&self, adapter: &str) -> BTreeMap<&str, &str> {
        self.moves.iter().filter(|m| m.adapter == adapter).map(|m| (m.from.as_str(), m.to.as_str())).collect()
    }

    /// Old paths whose move this adapter proved.
    pub fn from_paths<'a>(&'a self, adapter: &'a str) -> impl Iterator<Item = &'a String> {
        self.moves.iter().filter(move |m| m.adapter == adapter).map(|m| &m.from)
    }

    /// The old map with every moved path renamed: cache keys and edges, recordings, snapshot. `None` when nothing moved.
    pub fn apply(&self, old: &Map) -> Option<Map> {
        if self.is_empty() {
            return None;
        }
        let mut m = old.clone();
        let mut all: BTreeMap<&str, &str> = BTreeMap::new();
        for mv in &self.moves {
            all.insert(&mv.from, &mv.to);
        }
        for name in self.moves.iter().map(|m| m.adapter.as_str()).collect::<BTreeSet<_>>() {
            let r = self.of(name);
            let map = |p: &str| r.get(p).map(|s| s.to_string()).unwrap_or_else(|| p.to_string());
            if let Some(cache) = m.cache.get_mut(name) {
                *cache = std::mem::take(cache)
                    .into_iter()
                    .map(|(p, mut e)| {
                        e.edges = e.edges.iter().map(|t| map(t)).collect();
                        (map(&p), e)
                    })
                    .collect();
            }
            if let Some(rec) = m.rec.get_mut(name) {
                *rec = std::mem::take(rec)
                    .into_iter()
                    .map(|(t, mut e)| {
                        let files: BTreeSet<String> = e.files.iter().map(|f| map(f)).collect();
                        e.files = files.into_iter().collect();
                        e.whole = e.whole.iter().map(|f| map(f)).collect();
                        e.unrun = e.unrun.iter().map(|f| map(f)).collect();
                        e.checked = e.checked.iter().map(|f| map(f)).collect();
                        e.exec = std::mem::take(&mut e.exec).into_iter().map(|(f, k)| (map(&f), k)).collect();
                        (map(&t), e)
                    })
                    .collect();
            }
        }
        m.rewritten = std::mem::take(&mut m.rewritten).into_iter().map(|(p, fp)| (all.get(p.as_str()).map(|s| s.to_string()).unwrap_or(p), fp)).collect();
        m.snap = std::mem::take(&mut m.snap).into_iter().map(|(p, fp)| (all.get(p.as_str()).map(|s| s.to_string()).unwrap_or(p), fp)).collect();
        m.text = std::mem::take(&mut m.text).into_iter().map(|(p, h)| (all.get(p.as_str()).map(|s| s.to_string()).unwrap_or(p), h)).collect();
        Some(m)
    }

    /// `deleted` without the old paths of proven moves: they were carried to their new path, not removed.
    /// A path stays deleted when any adapter that tracked it did not prove the move, and when only adapters lying over other
    /// projects did: a test of those may still open the old path.
    pub fn without_moved(&self, old: &Map, adapters: &[Box<dyn Adapter>], deleted: Vec<String>) -> Vec<String> {
        let over: BTreeSet<String> = adapters.iter().filter(|a| !a.holds_projects()).map(|a| a.name()).collect();
        deleted
            .into_iter()
            .filter(|d| {
                let owners: Vec<&String> = old.cache.iter().filter(|(n, g)| !over.contains(*n) && g.contains_key(d)).map(|(n, _)| n).collect();
                owners.is_empty() || !owners.iter().all(|n| self.moves.iter().any(|m| &m.adapter == *n && &m.from == d))
            })
            .collect()
    }

    /// Add the "renamed from" reason to selected tests that were carried over.
    pub fn annotate(&self, adapter: &str, picked: &mut BTreeMap<String, SelectedTest>) {
        for m in self.moves.iter().filter(|m| m.adapter == adapter) {
            if let Some(s) = picked.get_mut(&m.to) {
                let r = if m.recorded { format!("renamed from {} (recording carried over)", m.from) } else { format!("renamed from {} (edges carried over)", m.from) };
                if !s.reasons.contains(&r) {
                    s.reasons.push(r);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::Extracted;

    fn snap(items: &[(&str, &str)]) -> BTreeMap<String, String> {
        items.iter().map(|(p, f)| (p.to_string(), f.to_string())).collect()
    }

    #[test]
    fn a_unique_fingerprint_on_both_sides_matches() {
        let m = unique_matches(&snap(&[("a.py", "1"), ("keep.py", "2")]), &snap(&[("b.py", "1"), ("keep.py", "2")]));
        assert_eq!(m, BTreeMap::from([("a.py".to_string(), "b.py".to_string())]));
    }

    #[test]
    fn ambiguous_fingerprints_match_nothing() {
        // Two removed files with one fingerprint, one added.
        assert!(unique_matches(&snap(&[("a.py", "1"), ("b.py", "1")]), &snap(&[("c.py", "1")])).is_empty());
        // One removed, two added (a copy).
        assert!(unique_matches(&snap(&[("a.py", "1")]), &snap(&[("b.py", "1"), ("c.py", "1")])).is_empty());
        // Duplicates on both sides.
        assert!(unique_matches(&snap(&[("a.py", "1"), ("b.py", "1")]), &snap(&[("c.py", "1"), ("d.py", "1")])).is_empty());
        // A file that is still there with the same content is not a candidate: only b.py is gone.
        assert_eq!(unique_matches(&snap(&[("a.py", "1"), ("b.py", "1")]), &snap(&[("a.py", "1"), ("c.py", "1")])), BTreeMap::from([("b.py".to_string(), "c.py".to_string())]));
        // Content that changed along the way is a different file.
        assert!(unique_matches(&snap(&[("a.py", "1")]), &snap(&[("b.py", "2")])).is_empty());
        assert!(unique_matches(&snap(&[("a.py", "unreadable:1")]), &snap(&[("b.py", "unreadable:1")])).is_empty());
    }

    fn entry(fp: &str, edges: &[&str], is_test: bool) -> CacheEntry {
        CacheEntry { fp: fp.into(), ex: Extracted { is_test, ..Default::default() }, edges: edges.iter().map(|s| s.to_string()).collect(), units: None }
    }

    fn graph(items: &[(&str, CacheEntry)]) -> BTreeMap<String, CacheEntry> {
        items.iter().map(|(p, e)| (p.to_string(), e.clone())).collect()
    }

    fn pair(a: &str, b: &str) -> BTreeMap<String, String> {
        BTreeMap::from([(a.to_string(), b.to_string())])
    }

    fn no_scope(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn a_move_needs_every_importer_unchanged_and_still_resolving_to_it() {
        let old = graph(&[("lib.py", entry("L", &[], false)), ("app.py", entry("A", &["lib.py"], false))]);
        // Importer text and resolution unchanged: the move is proven.
        let new = graph(&[("pkg/lib.py", entry("L", &[], false)), ("app.py", entry("A", &["pkg/lib.py"], false))]);
        assert_eq!(valid_moves(&old, &new, pair("lib.py", "pkg/lib.py"), &no_scope), pair("lib.py", "pkg/lib.py"));
        // The importer had to be edited: resolution changed with the move.
        let edited = graph(&[("pkg/lib.py", entry("L", &[], false)), ("app.py", entry("A2", &["pkg/lib.py"], false))]);
        assert!(valid_moves(&old, &edited, pair("lib.py", "pkg/lib.py"), &no_scope).is_empty());
        // The importer is unchanged but no longer reaches the file.
        let broken = graph(&[("pkg/lib.py", entry("L", &[], false)), ("app.py", entry("A", &[], false))]);
        assert!(valid_moves(&old, &broken, pair("lib.py", "pkg/lib.py"), &no_scope).is_empty());
        // The importer is gone.
        let gone = graph(&[("pkg/lib.py", entry("L", &[], false))]);
        assert!(valid_moves(&old, &gone, pair("lib.py", "pkg/lib.py"), &no_scope).is_empty());
    }

    #[test]
    fn a_module_may_move_into_a_package_init() {
        // `pkg/util.py` -> `pkg/util/__init__.py`: identical content, importers unchanged, and the new scope is the package.
        let scope = |p: &str| (p == "pkg/util/__init__.py").then(|| "pkg/util".to_string());
        let old = graph(&[("pkg/util.py", entry("U", &[], false)), ("app.py", entry("A", &["pkg/util.py"], false))]);
        let new = graph(&[("pkg/util/__init__.py", entry("U", &[], false)), ("app.py", entry("A", &["pkg/util/__init__.py"], false))]);
        assert_eq!(valid_moves(&old, &new, pair("pkg/util.py", "pkg/util/__init__.py"), &scope), pair("pkg/util.py", "pkg/util/__init__.py"));
    }

    #[test]
    fn a_conftest_moving_in_and_a_package_init_leaving_still_do_not_move() {
        // A conftest brings its scope to a new directory: still a full run, not a rename.
        let scope = |p: &str| (p == "tests/conftest.py").then(|| "tests".to_string());
        let old = graph(&[("helpers.py", entry("H", &[], false))]);
        let new = graph(&[("tests/conftest.py", entry("H", &[], false))]);
        assert!(valid_moves(&old, &new, pair("helpers.py", "tests/conftest.py"), &scope).is_empty());
        // A package init leaving its package removes scope from the tests beneath it.
        let scope = |p: &str| (p == "pkg/util/__init__.py").then(|| "pkg/util".to_string());
        let old = graph(&[("pkg/util/__init__.py", entry("U", &[], false))]);
        let new = graph(&[("pkg/util.py", entry("U", &[], false))]);
        assert!(valid_moves(&old, &new, pair("pkg/util/__init__.py", "pkg/util.py"), &scope).is_empty());
    }

    #[test]
    fn a_moved_file_must_resolve_its_own_imports_to_the_same_files() {
        let old = graph(&[("a.py", entry("X", &["dep.py"], false)), ("dep.py", entry("D", &[], false))]);
        let same = graph(&[("sub/a.py", entry("X", &["dep.py"], false)), ("dep.py", entry("D", &[], false))]);
        assert_eq!(valid_moves(&old, &same, pair("a.py", "sub/a.py"), &no_scope).len(), 1);
        let other = graph(&[("sub/a.py", entry("X", &[], false)), ("dep.py", entry("D", &[], false))]);
        assert!(valid_moves(&old, &other, pair("a.py", "sub/a.py"), &no_scope).is_empty());
    }

    #[test]
    fn moving_a_directory_together_keeps_the_relative_edges() {
        let old = graph(&[("a/x.py", entry("X", &["a/y.py"], false)), ("a/y.py", entry("Y", &[], false))]);
        let new = graph(&[("b/x.py", entry("X", &["b/y.py"], false)), ("b/y.py", entry("Y", &[], false))]);
        let cand = BTreeMap::from([("a/x.py".to_string(), "b/x.py".to_string()), ("a/y.py".to_string(), "b/y.py".to_string())]);
        assert_eq!(valid_moves(&old, &new, cand.clone(), &no_scope), cand);
        // One of the two is not provable: the other depends on it and falls with it.
        let mut half = new.clone();
        half.get_mut("b/y.py").unwrap().edges = vec!["elsewhere.py".into()];
        assert!(valid_moves(&old, &half, cand, &no_scope).is_empty());
    }

    #[test]
    fn scope_files_dynamic_loaders_and_readers_are_never_carried() {
        let old = graph(&[("conftest.py", entry("C", &[], false))]);
        let new = graph(&[("sub/conftest.py", entry("C", &[], false))]);
        let scope = |p: &str| p.ends_with("conftest.py").then(|| p.rsplit_once('/').map(|x| x.0).unwrap_or("").to_string());
        assert!(valid_moves(&old, &new, pair("conftest.py", "sub/conftest.py"), &scope).is_empty());

        let mut dynamic = entry("D", &[], true);
        dynamic.ex.imports = vec![ANY_SPEC.into()];
        assert!(valid_moves(&graph(&[("t.py", dynamic.clone())]), &graph(&[("u.py", dynamic)]), pair("t.py", "u.py"), &no_scope).is_empty());
        let mut reads = entry("R", &[], false);
        reads.ex.reads = vec!["data/*.json".into()];
        assert!(valid_moves(&graph(&[("r.py", reads.clone())]), &graph(&[("s.py", reads)]), pair("r.py", "s.py"), &no_scope).is_empty());
    }

    #[test]
    fn a_moved_test_must_keep_its_scope_files() {
        let scope = |p: &str| p.ends_with("conftest.py").then(|| p.rsplit_once('/').map(|x| x.0).unwrap_or("").to_string());
        let old = graph(&[("a/conftest.py", entry("C", &[], false)), ("a/test_x.py", entry("T", &[], true))]);
        // Moved next to a different conftest: same test text, different fixtures.
        let moved = graph(&[("a/conftest.py", entry("C", &[], false)), ("b/conftest.py", entry("C2", &[], false)), ("b/test_x.py", entry("T", &[], true))]);
        assert!(valid_moves(&old, &moved, pair("a/test_x.py", "b/test_x.py"), &scope).is_empty());
        // Same directory: same conftest chain.
        let renamed = graph(&[("a/conftest.py", entry("C", &[], false)), ("a/test_y.py", entry("T", &[], true))]);
        assert_eq!(valid_moves(&old, &renamed, pair("a/test_x.py", "a/test_y.py"), &scope).len(), 1);
    }

    #[test]
    fn apply_renames_cache_recordings_and_snapshot() {
        use crate::map::RecEntry;
        let old_g = graph(&[("lib.py", entry("L", &[], false)), ("t.py", entry("T", &["lib.py"], true))]);
        let rec = RecEntry {
            stop_at: Vec::new(),
            by_function: Vec::new(),
            whole: Vec::new(),
            unrun: Vec::new(),
            checked: Vec::new(),
            spawn_checked: false,
            bundles_checked: false,
            every_file: None,
            unbuilt: false,
            fp: "T".into(),
            files: vec!["lib.py".into(), "t.py".into()],
            exec: BTreeMap::from([("lib.py".to_string(), vec!["f".to_string()])]),
            tool: String::new(),
            partial: false,
            traced: None,
            dur: None,
        };
        let map = Map {
            text: Default::default(),
            rewritten: Default::default(),
            discovery: Default::default(),
            version: crate::map::MAP_VERSION,
            tool: crate::map::TOOL_VERSION.into(),
            created: 0,
            commit: String::new(),
            snap: snap(&[("lib.py", "L"), ("t.py", "T")]),
            cache: BTreeMap::from([("py".to_string(), old_g)]),
            rec: BTreeMap::from([("py".to_string(), BTreeMap::from([("t.py".to_string(), rec)]))]),
            ignored: BTreeMap::new(),
            ignored_truncated: false,
        };
        let r = Renames {
            moves: vec![
                Move { adapter: "py".into(), from: "lib.py".into(), to: "pkg/lib.py".into(), recorded: false },
                Move { adapter: "py".into(), from: "t.py".into(), to: "t2.py".into(), recorded: true },
            ],
        };
        let m = r.apply(&map).unwrap();
        assert_eq!(m.cache["py"].keys().cloned().collect::<Vec<_>>(), vec!["pkg/lib.py", "t2.py"]);
        assert_eq!(m.cache["py"]["t2.py"].edges, vec!["pkg/lib.py"]);
        let e = &m.rec["py"]["t2.py"];
        assert_eq!(e.files, vec!["pkg/lib.py", "t2.py"]);
        assert!(e.exec.contains_key("pkg/lib.py"));
        assert_eq!(m.snap.keys().cloned().collect::<Vec<_>>(), vec!["pkg/lib.py", "t2.py"]);
        assert_eq!(r.without_moved(&map, &[], vec!["lib.py".into(), "other.py".into()]), vec!["other.py".to_string()]);
        assert!(Renames::default().apply(&map).is_none());
    }
}
