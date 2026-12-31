//! Property tests for `select` through its public API, with a tiny mock adapter over real files.
//!
//! Model: modules `m{i}.py` import lower-numbered modules, tests `test_{j}.py` import any module
//! (`import mK` lines). Soundness: every test that transitively imports a changed module is
//! selected, a changed test selects itself, and a larger change set never selects fewer tests.
use proptest::prelude::*;
use std::collections::BTreeSet;
use trimtest_core::config::Config;
use trimtest_core::select::{scan, select, Baseline, Scan, Tier};
use trimtest_core::{Adapter, Command, Extracted, Index};

struct Mock;

impl Adapter for Mock {
    fn name(&self) -> String {
        "mock".into()
    }
    fn root(&self) -> &str {
        ""
    }
    fn owns(&self, rel: &str) -> bool {
        rel.ends_with(".py")
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        trimtest_core::hash_str(src)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let imports = src.lines().filter_map(|l| l.strip_prefix("import ")).map(|s| s.trim().to_string()).collect();
        let reads = src.lines().filter_map(|l| l.strip_prefix("reads ")).map(String::from).collect();
        Extracted { imports, provides: vec![], is_test: rel.starts_with("test_"), reads }
    }
    fn resolve(&self, _from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let f = format!("{spec}.py");
        if idx.has(&f) {
            vec![f]
        } else {
            vec![]
        }
    }
    fn full_run_triggers(&self) -> Vec<String> {
        vec![]
    }
    fn run_commands(&self, _tests: &[String], _all: bool) -> Vec<Command> {
        vec![]
    }
}

#[derive(Debug, Clone)]
struct Graph {
    /// module i imports these lower modules
    mod_imports: Vec<Vec<usize>>,
    /// test j imports these modules
    test_imports: Vec<Vec<usize>>,
}

fn graph() -> impl Strategy<Value = Graph> {
    (2usize..7, 1usize..5).prop_flat_map(|(nm, nt)| {
        let mods = (0..nm).map(|i| proptest::collection::vec(0..nm.max(1), 0..3).prop_map(move |v| v.into_iter().filter(|&x| x < i).collect::<Vec<_>>())).collect::<Vec<_>>();
        let tests = proptest::collection::vec(proptest::collection::vec(0..nm, 0..3), nt);
        (mods, tests).prop_map(|(mod_imports, test_imports)| Graph { mod_imports, test_imports })
    })
}

fn write(d: &std::path::Path, g: &Graph) -> Scan {
    for (i, imps) in g.mod_imports.iter().enumerate() {
        let body: String = imps.iter().map(|k| format!("import m{k}\n")).collect();
        std::fs::write(d.join(format!("m{i}.py")), format!("{body}X = {i}\n")).unwrap();
    }
    for (j, imps) in g.test_imports.iter().enumerate() {
        let body: String = imps.iter().map(|k| format!("import m{k}\n")).collect();
        std::fs::write(d.join(format!("test_{j}.py")), format!("{body}def test(): pass\n")).unwrap();
    }
    let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Mock)];
    scan(d, &adapters, &Config::default(), None).unwrap()
}

fn picked(s: &Scan, changed: &[String], deleted: &[String]) -> (BTreeSet<String>, bool) {
    let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Mock)];
    let b = Baseline::Git { changed: changed.to_vec(), deleted: deleted.to_vec(), ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
    let sel = select(s, &adapters, &Config::default(), &b, &[], None, Tier::Static).unwrap();
    let a = &sel.adapters[0];
    (a.selected.iter().map(|t| t.test.clone()).collect(), a.full.is_some())
}

/// Every module/test that can reach `target` through imports.
fn dependents(g: &Graph, changed_mods: &BTreeSet<usize>) -> BTreeSet<String> {
    let mut hit: BTreeSet<usize> = changed_mods.clone();
    loop {
        let before = hit.len();
        for (i, imps) in g.mod_imports.iter().enumerate() {
            if imps.iter().any(|k| hit.contains(k)) {
                hit.insert(i);
            }
        }
        if hit.len() == before {
            break;
        }
    }
    g.test_imports.iter().enumerate().filter(|(_, imps)| imps.iter().any(|k| hit.contains(k))).map(|(j, _)| format!("test_{j}.py")).collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    /// Soundness: changed modules select every transitive dependent test; a changed test selects itself.
    #[test]
    fn dependents_are_selected(g in graph(), mods in proptest::collection::btree_set(0usize..7, 0..4), tests in proptest::collection::btree_set(0usize..5, 0..3)) {
        let d = tempfile::tempdir().unwrap();
        let s = write(d.path(), &g);
        let mods: BTreeSet<usize> = mods.into_iter().filter(|&i| i < g.mod_imports.len()).collect();
        let tests: BTreeSet<usize> = tests.into_iter().filter(|&j| j < g.test_imports.len()).collect();
        let changed: Vec<String> = mods.iter().map(|i| format!("m{i}.py")).chain(tests.iter().map(|j| format!("test_{j}.py"))).collect();
        let (got, _) = picked(&s, &changed, &[]);
        let mut want = dependents(&g, &mods);
        want.extend(tests.iter().map(|j| format!("test_{j}.py")));
        prop_assert!(want.is_subset(&got), "missing {:?}", want.difference(&got).collect::<Vec<_>>());
    }

    /// Files that read a changed file reach exactly the tests they reach on their own, however their paths overlap.
    #[test]
    fn readers_of_a_changed_file_select_their_dependents(g in graph(), readers in proptest::collection::btree_set((0usize..12, 0usize..2), 0..8)) {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), &g);
        let (nm, nt) = (g.mod_imports.len(), g.test_imports.len());
        let name = |x: usize| if x < nm { format!("m{x}.py") } else { format!("test_{}.py", x - nm) };
        let readers: BTreeSet<(usize, usize)> = readers.into_iter().map(|(x, data)| (x % (nm + nt), data)).collect();
        for data in 0..2 {
            std::fs::write(d.path().join(format!("d{data}.txt")), "data").unwrap();
        }
        for (x, data) in &readers {
            let file = d.path().join(name(*x));
            let body = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, format!("reads d{data}.txt\n{body}")).unwrap();
        }
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Mock)];
        let s = scan(d.path(), &adapters, &Config::default(), None).unwrap();
        let mut want = dependents(&g, &readers.iter().map(|(x, _)| *x).filter(|x| *x < nm).collect());
        want.extend(readers.iter().filter(|(x, _)| *x >= nm).map(|(x, _)| name(*x)));
        let (got, _) = picked(&s, &["d0.txt".to_string(), "d1.txt".to_string()], &[]);
        prop_assert_eq!(got, want);
    }

    /// Monotonicity: changed set A subset of B implies selected(A) subset of selected(B).
    #[test]
    fn selection_is_monotone(g in graph(), a in proptest::collection::btree_set(0usize..12, 0..4), extra in proptest::collection::btree_set(0usize..12, 0..4)) {
        let d = tempfile::tempdir().unwrap();
        let s = write(d.path(), &g);
        let (nm, nt) = (g.mod_imports.len(), g.test_imports.len());
        let name = |x: usize| if x < nm { format!("m{x}.py") } else { format!("test_{}.py", (x - nm) % nt) };
        let small: BTreeSet<String> = a.iter().map(|&x| name(x % (nm + nt))).collect();
        let big: BTreeSet<String> = small.iter().cloned().chain(extra.iter().map(|&x| name(x % (nm + nt)))).collect();
        let (sa, _) = picked(&s, &small.into_iter().collect::<Vec<_>>(), &[]);
        let (sb, _) = picked(&s, &big.into_iter().collect::<Vec<_>>(), &[]);
        prop_assert!(sa.is_subset(&sb), "{:?} not within {:?}", sa, sb);
    }

    /// A deleted tracked source with no map to trace it must not select fewer than every test.
    #[test]
    fn deletion_without_a_map_runs_everything(g in graph(), gone in 0usize..7) {
        let d = tempfile::tempdir().unwrap();
        let s = write(d.path(), &g);
        let all: BTreeSet<String> = (0..g.test_imports.len()).map(|j| format!("test_{j}.py")).collect();
        let (got, _) = picked(&s, &[], &[format!("ghost{gone}.py")]);
        prop_assert_eq!(got, all);
    }
}
