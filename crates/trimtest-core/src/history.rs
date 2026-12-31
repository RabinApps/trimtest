//! `.trimtest/history.json`: per test unit pass/fail/flaky counters, kept across runs.
//!
//! The history informs reporting and suggestions (`quarantine_after`), and orders the selected tests so that
//! recent and frequent failures run first. It never changes which tests are selected or run. A missing,
//! corrupt or wrong-version file is an empty history, never an error, and no reordering.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

use crate::map::{write_atomic, Map};
use crate::select::{SelectedTest, Selection};

const VERSION: u32 = 1;
/// Most test units kept; the ones seen longest ago are dropped first.
pub const MAX_ENTRIES: usize = 5000;
/// A failure this recent (seven days) makes a test count as recently failing when ordering.
const RECENT_FAILURE_SECS: u64 = 7 * 24 * 3600;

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
    /// Unix seconds of the last run where this test failed, a flaky pass included (0 = never).
    #[serde(default)]
    pub last_fail: u64,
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
            Observed::Fail => {
                e.fails += 1;
                e.last_fail = now;
            }
            Observed::FlakyPass => {
                e.passes += 1;
                e.flaky_passes += 1;
                e.last_flaky = now;
                e.last_fail = now;
            }
        }
    }

    /// Ordering key for one test, higher first: (failed recently, failure rate, last failure).
    fn failure_key(&self, test: &str, now: u64) -> (bool, f64, u64) {
        let Some(e) = self.tests.get(test) else { return (false, 0.0, 0) };
        let failures = e.fails + e.flaky_passes;
        if failures == 0 || e.runs == 0 {
            return (false, 0.0, 0);
        }
        let recent = e.last_fail > 0 && now.saturating_sub(e.last_fail) <= RECENT_FAILURE_SECS;
        (recent, failures as f64 / e.runs as f64, e.last_fail)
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

fn is_new(t: &SelectedTest) -> bool {
    t.reason == "new test" || t.reasons.iter().any(|r| r == "new test")
}

/// Reorder each adapter's selected tests in place so recent and frequent failures run first (fail fast).
/// The rank stays the first key (failed last run, then new and changed, then affected). Within a rank, new
/// tests come first, then tests that failed recently, then higher failure rates, then later failures, then name.
/// This is a permutation: the selected set never changes, and an empty history keeps the rank-then-name order.
pub fn order_selected(sel: &mut Selection, history: &History, now: u64) {
    for a in &mut sel.adapters {
        a.selected.sort_by(|x, y| {
            let (kx, ky) = (history.failure_key(&x.test, now), history.failure_key(&y.test, now));
            x.rank
                .cmp(&y.rank)
                .then_with(|| is_new(y).cmp(&is_new(x)))
                .then_with(|| ky.0.cmp(&kx.0))
                .then_with(|| ky.1.total_cmp(&kx.1))
                .then_with(|| ky.2.cmp(&kx.2))
                .then_with(|| x.test.cmp(&y.test))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::select::{AdapterSelection, SelectedTest, Selection};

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

    fn selection(tests: &[(&str, u8, &str)]) -> Selection {
        Selection {
            baseline: "map".into(),
            changed: Vec::new(),
            unobserved: Vec::new(),
            partly_reached: vec![],
            adapters: vec![AdapterSelection {
                adapter: "pytest".into(),
                full: None,
                total_tests: tests.len(),
                selected: tests
                    .iter()
                    .map(|(t, rank, reason)| SelectedTest {
                        test: t.to_string(),
                        reason: reason.to_string(),
                        rank: *rank,
                        reasons: vec![reason.to_string()],
                        tier: "static".into(),
                        recorded_only: false,
                        files: Vec::new(),
                        units: Vec::new(),
                        more_reasons: 0,
                    })
                    .collect(),
                reached: Vec::new(),
            }],
        }
    }

    fn order(sel: &Selection) -> Vec<String> {
        sel.adapters[0].selected.iter().map(|t| t.test.clone()).collect()
    }

    fn sorted(sel: &Selection) -> Vec<String> {
        let mut v = order(sel);
        v.sort();
        v
    }

    const DAY: u64 = 24 * 3600;
    const NOW: u64 = 100 * DAY;

    #[test]
    fn history_reorders_within_a_rank_but_never_changes_the_set() {
        let mut h = History::default();
        // b: failed twice in ten runs, the latest failure yesterday.
        for i in 0..10 {
            h.record("tests/test_b.py", if i < 2 { Observed::Fail } else { Observed::Pass }, NOW - DAY - i);
        }
        // c: failed once in ten runs, a long time ago.
        for i in 0..10 {
            h.record("tests/test_c.py", if i == 0 { Observed::Fail } else { Observed::Pass }, NOW - 90 * DAY - i);
        }
        // chg: changed, failed once in one run, yesterday.
        h.record("tests/test_chg.py", Observed::Fail, NOW - DAY);
        let mut sel = selection(&[
            ("tests/test_a.py", 2, "imports a changed file"),
            ("tests/test_b.py", 2, "imports a changed file"),
            ("tests/test_c.py", 2, "imports a changed file"),
            ("tests/test_chg.py", 1, "changed"),
            ("tests/test_new.py", 1, "new test"),
            ("tests/test_failed.py", 0, "failed last run"),
        ]);
        let before = sorted(&sel);
        order_selected(&mut sel, &h, NOW);
        assert_eq!(sorted(&sel), before, "the selected set must not change");
        assert_eq!(
            order(&sel),
            ["tests/test_failed.py", "tests/test_new.py", "tests/test_chg.py", "tests/test_b.py", "tests/test_c.py", "tests/test_a.py",],
            "rank stays the first key; within a rank, recent failures and higher failure rates run first"
        );
    }

    #[test]
    fn empty_or_unreadable_history_keeps_the_rank_then_name_order() {
        let d = tempfile::tempdir().unwrap();
        let input = [("tests/test_b.py", 2, "x"), ("tests/test_a.py", 2, "x"), ("tests/test_z.py", 1, "changed")];
        let mut want = selection(&input);
        want.adapters[0].selected.sort_by(|x, y| x.rank.cmp(&y.rank).then(x.test.cmp(&y.test)));
        let mut sel = selection(&input);
        order_selected(&mut sel, &History::default(), NOW);
        assert_eq!(order(&sel), order(&want));
        // A corrupt file loads as an empty history, so the order is unchanged too.
        std::fs::create_dir_all(Map::dir(d.path())).unwrap();
        std::fs::write(History::path(d.path()), "{ nope").unwrap();
        let mut sel = selection(&input);
        order_selected(&mut sel, &History::load(d.path()), NOW);
        assert_eq!(order(&sel), order(&want));
    }

    #[test]
    fn failures_recorded_before_last_failure_time_existed_still_load() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(Map::dir(d.path())).unwrap();
        std::fs::write(History::path(d.path()), r#"{"version":1,"tests":{"tests/test_a.py":{"runs":3,"passes":2,"fails":1,"flaky_passes":0,"last_flaky":0,"last_seen":5}}}"#).unwrap();
        let h = History::load(d.path());
        assert_eq!(h.tests["tests/test_a.py"].fails, 1);
        assert_eq!(h.tests["tests/test_a.py"].last_fail, 0);
    }
}
