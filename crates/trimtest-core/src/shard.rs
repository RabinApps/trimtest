//! Splitting selected tests across `--shard i/n`.
//!
//! Every shard job computes the split itself and keeps its own part, so a test's shard must be a pure
//! function of (the recorded map, the test name, n), never of which tests happen to be selected:
//! a leftover failure record or a different selection must not move a test to another shard, or a
//! test could land on no shard at all.

use std::collections::HashMap;

/// Fixed test -> shard table: every test with a recorded duration, packed longest-first onto the
/// currently lightest shard (ties to the lowest index). Sorted by duration descending, then name, so
/// the table depends only on the (name, duration) pairs, not their order.
pub fn table(timed: &[(&str, u64)], n: usize) -> HashMap<String, usize> {
    let n = n.max(1);
    let mut order: Vec<&(&str, u64)> = timed.iter().collect();
    order.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut load = vec![0u128; n];
    let mut out = HashMap::new();
    for (name, d) in order {
        if out.contains_key(*name) {
            continue;
        }
        // `min_by_key` returns the first minimum, i.e. the lowest shard index on a tie.
        let s = (0..n).min_by_key(|&s| load[s]).unwrap_or(0);
        load[s] += *d as u128;
        out.insert((*name).to_string(), s);
    }
    out
}

/// Shard (0-based) of one test: its slot in the duration table, else the stable hash split. Tests
/// outside the table (no duration, new, extra) hash by name alone, which no other test influences.
pub fn shard_of(test: &str, table: &HashMap<String, usize>, n: usize) -> usize {
    table.get(test).copied().unwrap_or_else(|| hash_shard(test, n.max(1)))
}

/// A short digest of the table: shard jobs that print different digests were given different maps and will not
/// partition the tests (a test can land on two shards or on none). Same table, same digest, whatever the order.
pub fn digest(table: &HashMap<String, usize>) -> String {
    let mut rows: Vec<(&String, &usize)> = table.iter().collect();
    rows.sort();
    let text: String = rows.iter().map(|(t, s)| format!("{t}\0{s}\n")).collect();
    crate::hash_str(&text).chars().take(10).collect()
}

/// The hash split used when durations are unknown.
pub fn hash_shard(test: &str, n: usize) -> usize {
    let h = crate::hash_str(test).bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
    (h % n as u64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: &[(&'static str, u64)]) -> Vec<(&'static str, u64)> {
        v.to_vec()
    }

    #[test]
    fn lpt_balances_where_hash_would_not() {
        // Skewed: 4 long tests and 12 short ones on 2 shards.
        let names: Vec<(String, u64)> = (0..4).map(|i| (format!("long{i}"), 1000)).chain((0..12).map(|i| (format!("short{i}"), 10))).collect();
        let timed: Vec<(&str, u64)> = names.iter().map(|(a, b)| (a.as_str(), *b)).collect();
        let t = table(&timed, 2);
        let load = |f: &dyn Fn(&str) -> usize, s: usize| -> u64 { timed.iter().filter(|(n, _)| f(n) == s).map(|(_, d)| d).sum() };
        let lpt = |n: &str| shard_of(n, &t, 2);
        let hash = |n: &str| hash_shard(n, 2);
        let spread = |f: &dyn Fn(&str) -> usize| load(f, 0).abs_diff(load(f, 1));
        assert_eq!(spread(&lpt), 0, "two long and six short on each");
        assert!(spread(&lpt) < spread(&hash), "better than the hash split: {} vs {}", spread(&lpt), spread(&hash));
    }

    #[test]
    fn classic_lpt_example_and_tie_rules() {
        // 7,6,5,4,3 on 2 shards: 7->s0, 6->s1, 5->s1 (6<7), 4->s0 (7<11), 3->s0 (11 vs 11 ties to the lowest index)
        let t = table(&ms(&[("a", 7), ("b", 6), ("c", 5), ("d", 4), ("e", 3)]), 2);
        assert_eq!(["a", "b", "c", "d", "e"].map(|k| t[k]), [0, 1, 1, 0, 0]);
        // equal durations: by name, round robin
        let t = table(&ms(&[("z", 5), ("y", 5), ("x", 5), ("w", 5)]), 2);
        assert_eq!(["w", "x", "y", "z"].map(|k| t[k]), [0, 1, 0, 1]);
        // input order does not matter
        let t2 = table(&ms(&[("w", 5), ("x", 5), ("y", 5), ("z", 5)]), 2);
        assert_eq!(t, t2);
    }

    #[test]
    fn the_digest_follows_the_table_and_nothing_else() {
        let a = table(&ms(&[("a", 7), ("b", 6), ("c", 5)]), 2);
        let b = table(&ms(&[("c", 5), ("b", 6), ("a", 7)]), 2);
        assert_eq!(digest(&a), digest(&b));
        // A map with other durations moves a test: the digests tell the two jobs apart.
        let other = table(&ms(&[("a", 1), ("b", 6), ("c", 5)]), 2);
        assert_ne!(a, other);
        assert_ne!(digest(&a), digest(&other));
    }

    #[test]
    fn a_test_outside_the_table_hashes_by_name_alone() {
        let t = table(&ms(&[("a", 900), ("b", 1)]), 3);
        for name in ["c", "new/test.py", "x"] {
            assert_eq!(shard_of(name, &t, 3), hash_shard(name, 3));
        }
    }

    #[test]
    fn a_tests_shard_does_not_depend_on_which_tests_are_selected() {
        let timed = ms(&[("a", 900), ("b", 40), ("c", 700), ("d", 5), ("e", 300)]);
        let t = table(&timed, 3);
        // selection 1 and selection 2 (with an extra, untimed, last-failed test) agree on every common test
        let sel1 = ["a", "c", "d"];
        let sel2 = ["a", "c", "d", "failed_extra", "e"];
        for x in sel1 {
            assert!(sel2.contains(&x));
            assert_eq!(shard_of(x, &t, 3), shard_of(x, &table(&timed, 3), 3));
        }
        // the table is built from the map alone, so nothing about the selections can enter it
        let again = table(&timed, 3);
        for x in sel1.iter().chain(sel2.iter()) {
            assert_eq!(shard_of(x, &t, 3), shard_of(x, &again, 3));
        }
    }

    #[test]
    fn every_selected_test_lands_in_exactly_one_shard_even_when_absent_from_the_table() {
        let mut seed = 0x2545F4914F6CDD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..300 {
            let n = (next() % 7 + 1) as usize;
            let names: Vec<String> = (0..(next() % 40) as usize).map(|i| format!("tests/t{}_{i}.py", next() % 5)).collect();
            // about a third have no duration
            let mut timed: Vec<(&str, u64)> = Vec::new();
            for s in &names {
                if next() % 3 != 0 {
                    timed.push((s.as_str(), next() % 50));
                }
            }
            let t = table(&timed, n);
            let mut seen = vec![0usize; names.len()];
            for s in 0..n {
                for (i, name) in names.iter().enumerate() {
                    if shard_of(name, &t, n) == s {
                        seen[i] += 1;
                    }
                }
            }
            assert!(seen.iter().all(|c| *c == 1), "{seen:?}");
        }
    }
}
