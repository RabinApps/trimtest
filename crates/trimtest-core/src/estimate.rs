//! Savings estimate for a selection: how much test time a selection is expected to skip, from the
//! wall times recorded in the map (`RecEntry::dur`). Read-only; it never changes what is selected.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::map::RecEntry;
use crate::select::Selection;

/// Counts and recorded time for one selection.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Estimate {
    /// Tests selected across all adapters.
    pub selected: usize,
    /// Tests the adapters know about, selected or not.
    pub total: usize,
    /// Selected tests that have a recorded duration.
    pub selected_timed: usize,
    /// Tests with a recorded duration, selected or not.
    pub total_timed: usize,
    /// Recorded milliseconds of the selected timed tests.
    pub selected_ms: u64,
    /// Recorded milliseconds of all timed tests.
    pub total_ms: u64,
}

impl Estimate {
    /// Share of recorded test time the selection skips, in percent. `None` when nothing is timed,
    /// since a saving cannot be stated without durations.
    pub fn saved_percent(&self) -> Option<f64> {
        (self.total_ms > 0).then_some(100.0 * (1.0 - self.selected_ms as f64 / self.total_ms as f64))
    }
}

/// Estimate a selection from the map's recorded durations (`rec`: adapter -> test -> entry).
pub fn estimate(sel: &Selection, rec: &BTreeMap<String, BTreeMap<String, RecEntry>>) -> Estimate {
    let mut e = Estimate::default();
    for a in &sel.adapters {
        e.selected += a.selected.len();
        e.total += a.total_tests;
        let timed = rec.get(&a.adapter);
        if let Some(entries) = timed {
            for entry in entries.values() {
                if let Some(ms) = entry.dur {
                    e.total_timed += 1;
                    e.total_ms += ms;
                }
            }
        }
        for t in &a.selected {
            if let Some(ms) = timed.and_then(|m| m.get(&t.test)).and_then(|x| x.dur) {
                e.selected_timed += 1;
                e.selected_ms += ms;
            }
        }
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::select::{AdapterSelection, SelectedTest};

    fn entry(dur: Option<u64>) -> RecEntry {
        RecEntry {
            fp: String::new(),
            files: vec![],
            exec: BTreeMap::new(),
            spawn_checked: false,
            bundles_checked: false,
            every_file: None,
            unbuilt: false,
            tool: String::new(),
            stop_at: vec![],
            by_function: vec![],
            whole: vec![],
            unrun: vec![],
            checked: Vec::new(),
            partial: false,
            traced: None,
            dur,
        }
    }

    fn picked(test: &str) -> SelectedTest {
        SelectedTest { test: test.into(), reason: "changed".into(), rank: 1, reasons: vec![], tier: "static".into(), recorded_only: false, files: vec![], units: vec![], more_reasons: 0 }
    }

    fn selection(adapter: &str, total: usize, selected: &[&str]) -> Selection {
        Selection {
            baseline: "map".into(),
            changed: vec![],
            unobserved: vec![],
            partly_reached: vec![],
            adapters: vec![AdapterSelection { adapter: adapter.into(), full: None, total_tests: total, selected: selected.iter().map(|t| picked(t)).collect(), reached: Vec::new() }],
        }
    }

    #[test]
    fn saving_is_the_share_of_recorded_time_not_selected() {
        // Four timed tests of 1000 ms each; the selection keeps one of them.
        let rec: BTreeMap<String, BTreeMap<String, RecEntry>> = BTreeMap::from([(
            "pytest".to_string(),
            BTreeMap::from([("a".to_string(), entry(Some(1000))), ("b".to_string(), entry(Some(1000))), ("c".to_string(), entry(Some(1000))), ("d".to_string(), entry(Some(1000)))]),
        )]);
        let sel = selection("pytest", 4, &["a"]);
        let e = estimate(&sel, &rec);
        assert_eq!((e.selected, e.total), (1, 4));
        assert_eq!((e.selected_timed, e.total_timed), (1, 4));
        assert_eq!((e.selected_ms, e.total_ms), (1000, 4000));
        assert_eq!(e.saved_percent(), Some(75.0));
    }

    #[test]
    fn untimed_tests_count_but_do_not_move_the_saving() {
        // "b" is selected but has no duration: it is counted, not timed.
        let rec: BTreeMap<String, BTreeMap<String, RecEntry>> = BTreeMap::from([("pytest".to_string(), BTreeMap::from([("a".to_string(), entry(Some(500))), ("b".to_string(), entry(None))]))]);
        let sel = selection("pytest", 3, &["a", "b"]);
        let e = estimate(&sel, &rec);
        assert_eq!((e.selected, e.total), (2, 3));
        assert_eq!((e.selected_timed, e.total_timed), (1, 1));
        assert_eq!(e.saved_percent(), Some(0.0));
    }

    #[test]
    fn no_durations_means_no_percentage() {
        let sel = selection("cargo", 5, &["x"]);
        let e = estimate(&sel, &BTreeMap::new());
        assert_eq!((e.selected, e.total), (1, 5));
        assert_eq!(e.saved_percent(), None);
    }

    #[test]
    fn a_map_entry_for_another_adapter_is_ignored() {
        let rec: BTreeMap<String, BTreeMap<String, RecEntry>> = BTreeMap::from([("jest".to_string(), BTreeMap::from([("a".to_string(), entry(Some(900)))]))]);
        let e = estimate(&selection("pytest", 1, &["a"]), &rec);
        assert_eq!(e.total_ms, 0);
        assert_eq!(e.selected_timed, 0);
    }
}
