//! Splitting selected tests across `--shard i/n`.
//!
//! Every shard computes the whole partition from the same inputs and keeps its own part, so the
//! partition must be a pure function of (tests, durations, n): no clocks, no randomness, no
//! platform-dependent hashing.

/// Shard index (0-based, `< n`) for each test, in input order.
///
/// When every test has a recorded duration, tests are packed longest-first onto the currently
/// lightest shard (ties to the lowest index), so shards finish at about the same time. If any test
/// lacks a duration the whole call falls back to a stable hash of the test name: a mix of the two
/// would make shards disagree about who owns a test.
pub fn assign(tests: &[(&str, Option<u64>)], n: usize) -> Vec<usize> {
    let n = n.max(1);
    let Some(durs) = tests.iter().map(|(_, d)| *d).collect::<Option<Vec<u64>>>() else {
        return tests.iter().map(|(t, _)| hash_shard(t, n)).collect();
    };
    // Longest first; the name (then the input position) makes the order total, so it never depends
    // on how the selection happened to be listed.
    let mut order: Vec<usize> = (0..tests.len()).collect();
    order.sort_by(|&a, &b| durs[b].cmp(&durs[a]).then_with(|| tests[a].0.cmp(tests[b].0)).then(a.cmp(&b)));
    let mut load = vec![0u128; n];
    let mut out = vec![0usize; tests.len()];
    for i in order {
        // `min_by_key` returns the first minimum, i.e. the lowest shard index on a tie.
        let s = (0..n).min_by_key(|&s| load[s]).unwrap_or(0);
        load[s] += durs[i] as u128;
        out[i] = s;
    }
    out
}

/// The hash split used when durations are unknown.
pub fn hash_shard(test: &str, n: usize) -> usize {
    let h = crate::hash_str(test).bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
    (h % n as u64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lpt_balances_where_hash_would_not() {
        // 4 long tests and 4 short ones on 2 shards: LPT puts two long and two short on each.
        let t: Vec<(String, Option<u64>)> = (0..4).map(|i| (format!("long{i}"), Some(1000))).chain((0..4).map(|i| (format!("short{i}"), Some(10)))).collect();
        let v: Vec<(&str, Option<u64>)> = t.iter().map(|(a, b)| (a.as_str(), *b)).collect();
        let a = assign(&v, 2);
        let load = |s: usize| -> u64 { v.iter().zip(&a).filter(|(_, x)| **x == s).map(|((_, d), _)| d.unwrap()).sum() };
        assert_eq!(load(0), load(1), "{a:?}");
    }

    #[test]
    fn classic_lpt_example_and_tie_rules() {
        // 7,6,5,4,3 on 2 shards: 7->s0, 6->s1, 5->s1 (6<7), 4->s0 (7<11), 3->s0 (11 vs 11 ties to the lowest index)
        let v = [("a", Some(7)), ("b", Some(6)), ("c", Some(5)), ("d", Some(4)), ("e", Some(3))];
        assert_eq!(assign(&v, 2), vec![0, 1, 1, 0, 0]);
        // equal durations: sorted by name, then lightest-then-lowest shard: round robin by name.
        let w = [("z", Some(5)), ("y", Some(5)), ("x", Some(5)), ("w", Some(5))];
        assert_eq!(assign(&w, 2), vec![1, 0, 1, 0]);
        // input order must not matter
        let w2 = [("w", Some(5)), ("x", Some(5)), ("y", Some(5)), ("z", Some(5))];
        assert_eq!(assign(&w2, 2), vec![0, 1, 0, 1]);
    }

    #[test]
    fn one_missing_duration_means_hash_split_for_all() {
        let v = [("a", Some(900)), ("b", Some(1)), ("c", None), ("d", Some(5))];
        let expect: Vec<usize> = v.iter().map(|(t, _)| hash_shard(t, 3)).collect();
        assert_eq!(assign(&v, 3), expect);
    }

    #[test]
    fn partitions_are_complete_in_range_and_order_independent() {
        let mut seed = 0x2545F4914F6CDD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..300 {
            let n = (next() % 7 + 1) as usize;
            let count = (next() % 40) as usize;
            let all_known = round % 3 != 0;
            let names: Vec<String> = (0..count).map(|i| format!("tests/t{}_{i}.py", next() % 5)).collect();
            let durs: Vec<Option<u64>> = names.iter().map(|_| if all_known || next() % 4 != 0 { Some(next() % 50) } else { None }).collect();
            let v: Vec<(&str, Option<u64>)> = names.iter().zip(&durs).map(|(a, b)| (a.as_str(), *b)).collect();
            let a = assign(&v, n);
            assert_eq!(a.len(), v.len());
            assert!(a.iter().all(|s| *s < n), "every test lands in exactly one in-range shard");
            let rv: Vec<(&str, Option<u64>)> = v.iter().rev().copied().collect();
            let ra = assign(&rv, n);
            let mut x: Vec<(&str, usize)> = v.iter().zip(&a).map(|((t, _), s)| (*t, *s)).collect();
            let mut y: Vec<(&str, usize)> = rv.iter().zip(&ra).map(|((t, _), s)| (*t, *s)).collect();
            x.sort();
            y.sort();
            assert_eq!(x, y, "order-independent");
        }
    }
}
