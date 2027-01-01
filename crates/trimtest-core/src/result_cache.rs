//! `.trimtest/results.json`: the result reuse cache. A test unit that passed under some set of inputs is remembered
//! under a key that hashes those inputs; when the same key comes up again the unit can be skipped by `run`.
//!
//! Only passes are stored. A unit with any unknown input (no recording, a stale or spawning recording, a file that
//! is gone or cannot be read) gets no key and always runs. A missing, corrupt or other-version file is an empty
//! cache, never an error: nothing is skipped.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::adapter::{ANY_SOURCE_SPEC, ANY_SPEC, ANY_UNBUILT_SPEC};
use crate::hash_str;
use crate::map::{write_atomic, CacheEntry, Map, RecEntry};

const VERSION: u32 = 1;
/// Most passes kept; the ones recorded longest ago are dropped first.
pub const MAX_ENTRIES: usize = 5000;

/// One remembered pass: the test unit and the commit it passed at (for reporting only, never for the key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pass {
    pub test: String,
    pub commit: String,
    /// Unix seconds when it was recorded.
    pub at: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Results {
    version: u32,
    /// key -> pass
    pub passes: BTreeMap<String, Pass>,
}

impl Default for Results {
    fn default() -> Self {
        Results { version: VERSION, passes: BTreeMap::new() }
    }
}

impl Results {
    pub fn path(root: &Path) -> std::path::PathBuf {
        Map::dir(root).join("results.json")
    }

    /// The saved cache, or an empty one when the file is missing, unreadable, corrupt or from another version.
    pub fn load(root: &Path) -> Results {
        let path = Self::path(root);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Results::default(),
            Err(e) => {
                eprintln!("trimtest: warning: cannot read {}: {e}; nothing is reused from it", path.display());
                return Results::default();
            }
        };
        match serde_json::from_str::<Results>(&text) {
            Ok(r) if r.version == VERSION => r,
            Ok(_) => Results::default(),
            Err(e) => {
                eprintln!("trimtest: warning: {} is corrupt ({e}); nothing is reused from it", path.display());
                Results::default()
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&Pass> {
        self.passes.get(key)
    }

    /// Remember a pass under `key`.
    pub fn remember(&mut self, key: &str, test: &str, commit: &str, now: u64) {
        self.passes.insert(key.to_string(), Pass { test: test.to_string(), commit: commit.to_string(), at: now });
    }

    /// Forget whatever passed under `key`: the unit failed (or may have) with those inputs.
    pub fn forget(&mut self, key: &str) {
        self.passes.remove(key);
    }

    /// Keep at most `cap` passes, dropping the oldest first.
    pub fn prune(&mut self, cap: usize) {
        if self.passes.len() > cap {
            let mut by_age: Vec<(u64, String)> = self.passes.iter().map(|(k, p)| (p.at, k.clone())).collect();
            by_age.sort();
            for (_, k) in by_age.into_iter().take(self.passes.len() - cap) {
                self.passes.remove(&k);
            }
        }
    }

    pub fn save(&mut self, root: &Path) -> Result<()> {
        self.prune(MAX_ENTRIES);
        self.version = VERSION;
        write_atomic(&Self::path(root), serde_json::to_string(self)?.as_bytes())
    }
}

/// The key of one test unit, or `None` when any input is unknown and the unit must run.
///
/// The inputs are: the test file, every file the recording says the unit executed, every file the static graph
/// reaches from those (so an import the recording missed still counts), and `env` (the runner command and anything
/// else that decides how the unit runs). Each file contributes its path and its fingerprint, so an edit, a rename
/// or a deletion all change the key. A spawning unit (one that may run any project file) depends on every tracked
/// file.
///
/// `rec` must be the recording of `test`; the function refuses recordings that are stale (the test file changed
/// since), made by another coverage tool version (`cur_tool`), that did not check for spawned processes, or that
/// may have missed build-output files or did not measure the whole run. One that saw file accesses is refused, too: a new
/// file can matter to it, and the key holds no folders.
pub fn unit_key(snap: &BTreeMap<String, String>, text: &BTreeMap<String, String>, graph: &BTreeMap<String, CacheEntry>, test: &str, rec: &RecEntry, cur_tool: &str, env: &str) -> Option<String> {
    let entry = graph.get(test)?;
    if snap.get(test)? != &entry.fp || rec.fp != entry.fp {
        return None;
    }
    if rec.tool != cur_tool || !rec.spawn_checked || rec.unbuilt || rec.partial || rec.traced.is_some() {
        return None;
    }
    let mut closure: BTreeSet<String> = BTreeSet::new();
    closure.insert(test.to_string());
    closure.extend(rec.files.iter().cloned());
    let mut queue: Vec<String> = closure.iter().cloned().collect();
    let mut everything = false;
    let mut any_source = false;
    while let Some(p) = queue.pop() {
        let Some(e) = graph.get(&p) else { continue };
        for edge in &e.edges {
            if edge == ANY_SPEC || edge == ANY_UNBUILT_SPEC {
                everything = true;
            } else if edge == ANY_SOURCE_SPEC {
                // A computed load reaches every non-test file (and what those import); once is enough.
                if !std::mem::replace(&mut any_source, true) {
                    for (f, _) in graph.iter().filter(|(_, g)| !g.ex.is_test) {
                        if closure.insert(f.clone()) {
                            queue.push(f.clone());
                        }
                    }
                }
            } else if closure.insert(edge.clone()) {
                queue.push(edge.clone());
            }
        }
    }
    let everything = everything || rec.every_file == Some(true);
    if everything {
        closure = snap.keys().cloned().collect();
    }
    let mut parts = String::new();
    for p in &closure {
        // A file that is gone (deleted, renamed away, ignored now) or whose fingerprint could not be computed is unknown.
        let fp = snap.get(p)?;
        if fp.starts_with("unreadable:") {
            return None;
        }
        parts.push_str(p);
        parts.push('\0');
        parts.push_str(fp);
        // The other programs a spawning unit starts can read comments too.
        if let Some(whole) = text.get(p).filter(|_| everything) {
            parts.push('\0');
            parts.push_str(whole);
        }
        parts.push('\n');
    }
    Some(hash_str(&format!("trimtest-result-v{VERSION}\n{env}\n{parts}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::Extracted;

    fn entry(fp: &str, edges: &[&str]) -> CacheEntry {
        CacheEntry { fp: fp.into(), ex: Extracted { imports: vec![], provides: vec![], is_test: false, reads: vec![] }, edges: edges.iter().map(|s| s.to_string()).collect(), units: None }
    }

    fn rec(fp: &str, files: &[&str]) -> RecEntry {
        RecEntry {
            fp: fp.into(),
            files: files.iter().map(|s| s.to_string()).collect(),
            exec: Default::default(),
            spawn_checked: true,
            bundles_checked: true,
            every_file: None,
            unbuilt: false,
            tool: "t1".into(),
            stop_at: vec![],
            by_function: vec![],
            whole: vec![],
            unrun: vec![],
            checked: Vec::new(),
            partial: false,
            traced: None,
            dur: None,
        }
    }

    /// test/a.py executes src/a.py, which imports src/b.py.
    fn world() -> (BTreeMap<String, String>, BTreeMap<String, CacheEntry>) {
        let snap: BTreeMap<String, String> = [("test/a.py", "T"), ("src/a.py", "A"), ("src/b.py", "B"), ("other.py", "O")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let graph: BTreeMap<String, CacheEntry> = [
            ("test/a.py".to_string(), entry("T", &["src/a.py"])),
            ("src/a.py".to_string(), entry("A", &["src/b.py"])),
            ("src/b.py".to_string(), entry("B", &[])),
            ("other.py".to_string(), entry("O", &[])),
        ]
        .into_iter()
        .collect();
        (snap, graph)
    }

    fn key(snap: &BTreeMap<String, String>, graph: &BTreeMap<String, CacheEntry>, r: &RecEntry) -> Option<String> {
        unit_key(snap, &BTreeMap::new(), graph, "test/a.py", r, "t1", "env")
    }

    #[test]
    fn key_is_stable_and_changes_with_any_file_in_the_closure() {
        let (mut snap, graph) = world();
        let r = rec("T", &["src/a.py", "test/a.py"]);
        let k = key(&snap, &graph, &r).expect("a fully recorded unit has a key");
        assert_eq!(key(&snap, &graph, &r), Some(k.clone()));
        // A leaf reached only through the static graph (src/b.py, imported by src/a.py) still counts.
        snap.insert("src/b.py".into(), "B2".into());
        assert_ne!(key(&snap, &graph, &r), Some(k.clone()));
        snap.insert("src/b.py".into(), "B".into());
        snap.insert("src/a.py".into(), "A2".into());
        assert_ne!(key(&snap, &graph, &r), Some(k.clone()));
        // A file outside the closure does not change the key.
        snap.insert("src/a.py".into(), "A".into());
        snap.insert("other.py".into(), "O2".into());
        assert_eq!(key(&snap, &graph, &r), Some(k));
    }

    #[test]
    fn a_deleted_or_renamed_file_in_the_closure_is_unknown() {
        let (mut snap, graph) = world();
        let r = rec("T", &["src/a.py", "test/a.py"]);
        snap.remove("src/a.py");
        assert_eq!(key(&snap, &graph, &r), None);
    }

    #[test]
    fn unknown_recordings_and_fingerprints_give_no_key() {
        let (mut snap, graph) = world();
        let good = rec("T", &["src/a.py", "test/a.py"]);
        assert!(key(&snap, &graph, &good).is_some());
        assert_eq!(key(&snap, &graph, &rec("stale", &["test/a.py"])), None, "test file changed since recording");
        assert_eq!(unit_key(&snap, &BTreeMap::new(), &graph, "test/a.py", &good, "t2", "env"), None, "coverage tool changed");
        assert_eq!(key(&snap, &graph, &RecEntry { spawn_checked: false, ..good.clone() }), None);
        assert_eq!(key(&snap, &graph, &RecEntry { unbuilt: true, ..good.clone() }), None);
        assert_eq!(key(&snap, &graph, &RecEntry { partial: true, ..good.clone() }), None);
        assert_eq!(unit_key(&snap, &BTreeMap::new(), &graph, "test/none.py", &good, "t1", "env"), None, "no such unit");
        snap.insert("src/b.py".into(), "unreadable:123".into());
        assert_eq!(key(&snap, &graph, &good), None, "a fingerprint that cannot be computed is never trusted");
    }

    #[test]
    fn a_spawning_unit_depends_on_every_tracked_file() {
        let (mut snap, mut graph) = world();
        graph.get_mut("src/a.py").unwrap().edges.push(ANY_SPEC.into());
        let r = rec("T", &["src/a.py", "test/a.py"]);
        let k = key(&snap, &graph, &r).unwrap();
        snap.insert("other.py".into(), "O2".into());
        assert_ne!(key(&snap, &graph, &r), Some(k));
    }

    #[test]
    fn env_changes_the_key() {
        let (snap, graph) = world();
        let r = rec("T", &["src/a.py", "test/a.py"]);
        assert_ne!(unit_key(&snap, &BTreeMap::new(), &graph, "test/a.py", &r, "t1", "cmd --a"), unit_key(&snap, &BTreeMap::new(), &graph, "test/a.py", &r, "t1", "cmd --b"));
    }

    #[test]
    fn missing_corrupt_and_other_version_files_are_empty() {
        let d = tempfile::tempdir().unwrap();
        assert!(Results::load(d.path()).passes.is_empty());
        std::fs::create_dir_all(Map::dir(d.path())).unwrap();
        std::fs::write(Results::path(d.path()), "{ nope").unwrap();
        assert!(Results::load(d.path()).passes.is_empty());
        std::fs::write(Results::path(d.path()), r#"{"version":99,"passes":{"k":{"test":"t","commit":"c","at":1}}}"#).unwrap();
        assert!(Results::load(d.path()).passes.is_empty());
    }

    #[test]
    fn passes_round_trip_forget_and_stay_bounded() {
        let d = tempfile::tempdir().unwrap();
        let mut r = Results::default();
        for (i, k) in ["k1", "k2", "k3"].iter().enumerate() {
            r.remember(k, "t", "c", i as u64 + 1);
        }
        r.forget("k2");
        r.save(d.path()).unwrap();
        let mut back = Results::load(d.path());
        assert_eq!(back.passes.keys().map(String::as_str).collect::<Vec<_>>(), ["k1", "k3"]);
        assert_eq!(back.get("k3").map(|p| p.commit.as_str()), Some("c"));
        back.prune(1);
        assert_eq!(back.passes.keys().map(String::as_str).collect::<Vec<_>>(), ["k3"], "the oldest go first");
    }
}
