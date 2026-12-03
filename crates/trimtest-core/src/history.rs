//! `.trimtest/history.json`: per test unit pass/fail/flaky counters, kept across runs.
//!
//! The history only informs reporting and suggestions (`quarantine_after`); it never changes which tests
//! are selected or run. A missing, corrupt or wrong-version file is an empty history, never an error.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

use crate::map::{write_atomic, Map};

const VERSION: u32 = 1;
/// Most test units kept; the ones seen longest ago are dropped first.
pub const MAX_ENTRIES: usize = 5000;

/// What one run observed about one test unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observed {
    Pass,
    Fail,
    /// Failed, then passed when re-run alone.
    FlakyPass,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub runs: u64,
    pub passes: u64,
    pub fails: u64,
    /// Passed only after a retry.
    pub flaky_passes: u64,
    /// Unix seconds of the last flaky pass (0 = never).
    pub last_flaky: u64,
    /// Unix seconds of the last run that included this test.
    #[serde(default)]
    pub last_seen: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct History {
    version: u32,
    pub tests: BTreeMap<String, Entry>,
}

impl Default for History {
    fn default() -> Self {
        History { version: VERSION, tests: BTreeMap::new() }
    }
}

impl History {
    pub fn path(root: &Path) -> std::path::PathBuf {
        Map::dir(root).join("history.json")
    }

    /// The saved history, or an empty one when the file is missing, unreadable, corrupt or from another version.
    pub fn load(root: &Path) -> History {
        let path = Self::path(root);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return History::default(),
            Err(e) => {
                eprintln!("trimtest: warning: cannot read {}: {e}; starting an empty flaky-test history", path.display());
                return History::default();
            }
        };
        match serde_json::from_str::<History>(&text) {
            Ok(h) if h.version == VERSION => h,
            Ok(_) => History::default(),
            Err(e) => {
                eprintln!("trimtest: warning: {} is corrupt ({e}); starting an empty flaky-test history", path.display());
                History::default()
            }
        }
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        write_atomic(&Self::path(root), serde_json::to_string(self)?.as_bytes())
    }

    /// Fold one observation in. `now` is unix seconds.
    pub fn record(&mut self, test: &str, o: Observed, now: u64) {
        let e = self.tests.entry(test.to_string()).or_default();
        e.runs += 1;
        e.last_seen = now;
        match o {
            Observed::Pass => e.passes += 1,
            Observed::Fail => e.fails += 1,
            Observed::FlakyPass => {
                e.passes += 1;
                e.flaky_passes += 1;
                e.last_flaky = now;
            }
        }
    }

    /// Drop tests that no longer exist (`exists` says so), then the least recently seen beyond `cap`.
    pub fn prune(&mut self, cap: usize, exists: impl Fn(&str) -> bool) {
        self.tests.retain(|t, _| exists(t));
        if self.tests.len() > cap {
            let mut by_age: Vec<(u64, String)> = self.tests.iter().map(|(t, e)| (e.last_seen, t.clone())).collect();
            by_age.sort();
            for (_, t) in by_age.into_iter().take(self.tests.len() - cap) {
                self.tests.remove(&t);
            }
        }
    }

    /// Tests with at least `n` flaky passes (n of 0 never suggests anything), most flaky first.
    pub fn flaky_at_least(&self, n: u32) -> Vec<(&str, u64)> {
        if n == 0 {
            return Vec::new();
        }
        let mut v: Vec<(&str, u64)> = self.tests.iter().filter(|(_, e)| e.flaky_passes >= n as u64).map(|(t, e)| (t.as_str(), e.flaky_passes)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_counts_and_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let mut h = History::default();
        h.record("a", Observed::Pass, 10);
        h.record("a", Observed::Fail, 11);
        h.record("a", Observed::FlakyPass, 12);
        h.save(d.path()).unwrap();
        let e = &History::load(d.path()).tests["a"];
        assert_eq!((e.runs, e.passes, e.fails, e.flaky_passes, e.last_flaky, e.last_seen), (3, 2, 1, 1, 12, 12));
    }

    #[test]
    fn missing_corrupt_and_wrong_version_are_empty() {
        let d = tempfile::tempdir().unwrap();
        assert!(History::load(d.path()).tests.is_empty());
        std::fs::create_dir_all(Map::dir(d.path())).unwrap();
        std::fs::write(History::path(d.path()), "{ nope").unwrap();
        assert!(History::load(d.path()).tests.is_empty());
        std::fs::write(History::path(d.path()), r#"{"version":99,"tests":{"a":{"runs":1,"passes":1,"fails":0,"flaky_passes":0,"last_flaky":0}}}"#).unwrap();
        assert!(History::load(d.path()).tests.is_empty());
    }

    #[test]
    fn prune_drops_vanished_tests_then_the_oldest_beyond_the_cap() {
        let mut h = History::default();
        for (t, ts) in [("gone", 100), ("old", 1), ("mid", 2), ("new", 3)] {
            h.record(t, Observed::Pass, ts);
        }
        h.prune(2, |t| t != "gone");
        assert_eq!(h.tests.keys().map(String::as_str).collect::<Vec<_>>(), ["mid", "new"]);
    }

    #[test]
    fn flaky_suggestions_need_the_threshold() {
        let mut h = History::default();
        h.record("a", Observed::FlakyPass, 1);
        h.record("b", Observed::FlakyPass, 1);
        h.record("b", Observed::FlakyPass, 2);
        assert_eq!(h.flaky_at_least(2), [("b", 2)]);
        assert_eq!(h.flaky_at_least(1).len(), 2);
        assert!(h.flaky_at_least(0).is_empty());
    }
}
