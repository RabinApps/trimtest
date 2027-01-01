//! A computed import (`ANY_SPEC`) makes a file depend on every non-test file. `scan` stores that as one
//! `ANY_SOURCE_SPEC` marker rather than an edge to each file (issue #125: files² edges in every adapter). These tests
//! check that selection is exactly what the explicit edges gave, and that the graph stays linear in size.

use super::*;
use crate::adapter::{ANY_SOURCE_SPEC, ANY_SPEC};
use crate::{Command, Extracted};

/// One file per line of source: `import <path>`, `any` (a computed load), `spawn` (starts processes).
struct Lines {
    name: &'static str,
    coarse: bool,
}

impl Adapter for Lines {
    fn name(&self) -> String {
        self.name.into()
    }
    fn root(&self) -> &str {
        ""
    }
    fn owns(&self, rel: &str) -> bool {
        rel.ends_with(".py")
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        crate::hash_str(src)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let mut imports = Vec::new();
        for line in src.lines() {
            if let Some(p) = line.strip_prefix("import ") {
                imports.push(p.trim().to_string());
            } else if line.trim() == "any" {
                imports.push(ANY_SPEC.to_string());
            }
        }
        let base = rel.rsplit('/').next().unwrap_or(rel);
        Extracted { imports, provides: vec![], is_test: base.starts_with("test_"), reads: vec![] }
    }
    fn resolve(&self, _from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if idx.has(spec) {
            vec![spec.to_string()]
        } else {
            vec![]
        }
    }
    fn coarse_resolve(&self, from: &str, spec: &str, idx: &Index) -> Option<Vec<String>> {
        self.coarse.then(|| self.resolve(from, spec, idx))
    }
    fn spawns_processes(&self, src: &str) -> bool {
        src.lines().any(|l| l.trim() == "spawn")
    }
    fn full_run_triggers(&self) -> Vec<String> {
        vec![]
    }
    fn run_commands(&self, _tests: &[String], _all: bool) -> Vec<Command> {
        vec![]
    }
}

/// The representation before issue #125: the marker replaced by an edge to every non-test file but the file itself.
fn expand(graph: &mut BTreeMap<String, CacheEntry>) {
    let non_test: Vec<String> = graph.iter().filter(|(_, e)| !e.ex.is_test).map(|(p, _)| p.clone()).collect();
    for (p, e) in graph.iter_mut() {
        if e.edges.iter().any(|t| t == ANY_SOURCE_SPEC) {
            let mut edges: BTreeSet<String> = e.edges.iter().filter(|t| *t != ANY_SOURCE_SPEC).cloned().collect();
            edges.extend(non_test.iter().filter(|t| *t != p).cloned());
            e.edges = edges.into_iter().collect();
        }
    }
}

fn expanded_scan(sc: &Scan) -> Scan {
    let mut graphs = sc.graphs.clone();
    graphs.iter_mut().for_each(expand);
    Scan {
        root: sc.root.clone(),
        snap: sc.snap.clone(),
        text: sc.text.clone(),
        graphs,
        sources: sc.sources.clone(),
        commit: sc.commit.clone(),
        ignored: sc.ignored.clone(),
        ignored_truncated: sc.ignored_truncated,
    }
}

fn expanded_map(m: &Map) -> Map {
    let mut m = m.clone();
    m.cache.values_mut().for_each(expand);
    m
}

const FILES: &[(&str, &str)] = &[
    ("lib/a.py", "import lib/b.py\n"),
    ("lib/b.py", "\n"),
    ("lib/dyn.py", "any\n"),
    ("lib/c.py", "import lib/dyn.py\n"),
    ("lib/stop.py", "import lib/b.py\n"),
    ("lib/sp.py", "spawn\n"),
    ("lib/lone.py", "x = 1\n"),
    ("lib/test_helper.py", "import lib/b.py\n"),
    ("test_a.py", "import lib/a.py\n"),
    ("test_c.py", "import lib/c.py\n"),
    ("test_any.py", "any\nimport lib/test_helper.py\n"),
    ("test_stop.py", "import lib/stop.py\n"),
    ("test_sp.py", "import lib/sp.py\n"),
    ("test_none.py", "\n"),
    // Two routes from `lib/b.py`, through a computed load (`aa_dyn`) and an import (`stop`): the reason names the one
    // the explicit edges listed first.
    ("lib/aa_dyn.py", "any\n"),
    ("test_two.py", "import lib/stop.py\nimport lib/aa_dyn.py\n"),
];

fn write_tree(root: &Path, files: &[(&str, &str)]) {
    for (p, src) in files {
        let path = root.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, src).unwrap();
    }
}

/// Every edit the comparison tries: per file, content that keeps, gains or loses the computed load; deleting it; and
/// moves (with and without another file appearing, which decides whether a move is provably safe).
type Edit = (String, Box<dyn Fn(&Path)>);

fn edits() -> Vec<Edit> {
    let mut out: Vec<Edit> = Vec::new();
    for (p, src) in FILES {
        let p = p.to_string();
        for (label, new) in [("touch", format!("{src}# edited\n")), ("gains any", "any\n".to_string()), ("emptied", "\n".to_string())] {
            let q = p.clone();
            out.push((format!("{label} {p}"), Box::new(move |root: &Path| std::fs::write(root.join(&q), &new).unwrap())));
        }
        let q = p.clone();
        out.push((format!("delete {p}"), Box::new(move |root: &Path| std::fs::remove_file(root.join(&q)).unwrap())));
    }
    out.push(("move lone".into(), Box::new(|root: &Path| std::fs::rename(root.join("lib/lone.py"), root.join("lib/lone2.py")).unwrap())));
    out.push((
        "move lone and add a file".into(),
        Box::new(|root: &Path| {
            std::fs::rename(root.join("lib/lone.py"), root.join("lib/lone2.py")).unwrap();
            std::fs::write(root.join("lib/extra.py"), "y = 2\n").unwrap();
        }),
    ));
    out.push(("add a non-test file".into(), Box::new(|root: &Path| std::fs::write(root.join("lib/new.py"), "z = 3\n").unwrap())));
    out.push(("add a test".into(), Box::new(|root: &Path| std::fs::write(root.join("test_new.py"), "any\n").unwrap())));
    out
}

fn as_json(sel: &Selection) -> serde_json::Value {
    serde_json::to_value(sel).unwrap()
}

/// Selection with the marker equals selection with the explicit edges, reasons and unobserved files included, for a
/// map baseline (old edges in play) and a git baseline, with and without `stop_at` and the module fallback.
#[test]
fn the_marker_selects_exactly_what_explicit_edges_did() {
    let variants: Vec<(Lines, Config)> = vec![
        (Lines { name: "mock", coarse: false }, Config::default()),
        (Lines { name: "mock", coarse: true }, Config::default()),
        (Lines { name: "playwright", coarse: false }, {
            let mut c = Config::default();
            c.playwright.stop_at = vec!["lib/stop.py".to_string(), "lib/dyn.py".to_string()];
            c
        }),
        (Lines { name: "mock", coarse: false }, Config { tests: vec!["lib/lone.py".to_string()], ..Default::default() }),
    ];
    let mut compared = 0;
    for (adapter, cfg) in variants {
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(adapter)];
        for (label, edit) in edits() {
            let d = tempfile::tempdir().unwrap();
            write_tree(d.path(), FILES);
            let map = scan(d.path(), &adapters, &cfg, None).unwrap().to_map(&adapters);
            let old_expanded = expanded_map(&map);
            assert_ne!(map.cache, old_expanded.cache, "the fixture must use the marker");
            edit(d.path());
            let sc = scan(d.path(), &adapters, &cfg, Some(&map)).unwrap();
            let sc_expanded = expanded_scan(&sc);
            let by_map = select(&sc, &adapters, &cfg, &Baseline::Map(&map), &[], None, Tier::Static).unwrap();
            let by_map_expanded = select(&sc_expanded, &adapters, &cfg, &Baseline::Map(&old_expanded), &[], None, Tier::Static).unwrap();
            assert_eq!(as_json(&by_map), as_json(&by_map_expanded), "{label} ({}), map baseline", adapters[0].name());
            // An old map that still holds explicit edges keeps selecting the same.
            let by_old_format = select(&sc, &adapters, &cfg, &Baseline::Map(&old_expanded), &[], None, Tier::Static).unwrap();
            assert_eq!(as_json(&by_old_format), as_json(&by_map_expanded), "{label} ({}), old map format", adapters[0].name());
            let changed: Vec<String> = sc.snap.iter().filter(|(p, fp)| map.snap.get(*p) != Some(*fp)).map(|(p, _)| p.clone()).collect();
            let deleted: Vec<String> = map.snap.keys().filter(|p| !sc.snap.contains_key(*p)).cloned().collect();
            let git = Baseline::Git { changed, deleted, ancestors: vec![], label: "git x".into(), merge_base: "x".into() };
            let by_git = select(&sc, &adapters, &cfg, &git, &[], None, Tier::Static).unwrap();
            let by_git_expanded = select(&sc_expanded, &adapters, &cfg, &git, &[], None, Tier::Static).unwrap();
            assert_eq!(as_json(&by_git), as_json(&by_git_expanded), "{label} ({}), git baseline", adapters[0].name());
            compared += 1;
        }
    }
    assert!(compared > 50);
}

/// The result cache key of a unit whose closure meets the marker covers the same files as with explicit edges.
#[test]
fn the_marker_keys_results_as_explicit_edges_did() {
    let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Lines { name: "mock", coarse: false })];
    let d = tempfile::tempdir().unwrap();
    write_tree(d.path(), FILES);
    let cfg = Config::default();
    let sc = scan(d.path(), &adapters, &cfg, None).unwrap();
    let expanded = expanded_scan(&sc);
    for test in ["test_c.py", "test_any.py", "test_a.py"] {
        let rec = crate::map::RecEntry {
            fp: sc.graphs[0][test].fp.clone(),
            files: vec!["lib/b.py".into()],
            exec: BTreeMap::new(),
            spawn_checked: true,
            bundles_checked: true,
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
            dur: None,
        };
        let key = crate::result_cache::unit_key(&sc.snap, &sc.text, &sc.graphs[0], test, &rec, "", "env");
        let explicit = crate::result_cache::unit_key(&expanded.snap, &expanded.text, &expanded.graphs[0], test, &rec, "", "env");
        assert!(key.is_some(), "{test}");
        assert_eq!(key, explicit, "{test}");
    }
}

/// Issue #125: a computed load in every file must not store an edge from each file to each other file.
#[test]
fn a_computed_load_in_every_file_keeps_the_graph_linear() {
    const N: usize = 400;
    let d = tempfile::tempdir().unwrap();
    let mut files: Vec<(String, String)> = Vec::new();
    for i in 0..N {
        let import = if i > 0 { format!("import src/f{}.py\n", i - 1) } else { String::new() };
        files.push((format!("src/f{i}.py"), format!("{import}any\n")));
    }
    for i in 0..N / 10 {
        files.push((format!("tests/test_{i}.py"), format!("import src/f{}.py\nany\n", i * 10)));
    }
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    write_tree(d.path(), &refs);
    let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Lines { name: "mock", coarse: false })];
    let cfg = Config::default();
    let sc = scan(d.path(), &adapters, &cfg, None).unwrap();
    let edges: usize = sc.graphs[0].values().map(|e| e.edges.len()).sum();
    assert!(edges <= 3 * files.len(), "{edges} edges for {} files", files.len());
    // Still every test for a change to any source file, and only the changed test for a test edit.
    let base = |changed: &str| Baseline::Git { changed: vec![changed.to_string()], deleted: vec![], ancestors: vec![], label: "git x".into(), merge_base: "x".into() };
    let sel = select(&sc, &adapters, &cfg, &base("src/f399.py"), &[], None, Tier::Static).unwrap();
    assert_eq!(sel.adapters[0].selected.len(), N / 10);
    assert!(sel.unobserved.is_empty());
    let sel = select(&sc, &adapters, &cfg, &base("tests/test_3.py"), &[], None, Tier::Static).unwrap();
    assert_eq!(sel.adapters[0].selected.iter().map(|t| t.test.as_str()).collect::<Vec<_>>(), vec!["tests/test_3.py"]);
}
