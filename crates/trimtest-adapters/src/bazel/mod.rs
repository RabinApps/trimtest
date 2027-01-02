//! Tests that Bazel builds and runs: `cc_test`, `py_test`, `go_test` and every other rule or macro that is named as a test.
//!
//! A test unit is the source file of a test rule. Its edges come from the BUILD files alone (see [`graph`]): Bazel builds
//! in a sandbox that holds only what those declare, so a file no rule leads to cannot change a test.
mod graph;
mod others;
mod starlark;

use crate::cfamily;
use crate::util::*;
use graph::{Graph, Target, BUILD_FILES, WORKSPACE_FILES};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use trimtest_core::adapter::{strip_root, under_root};
use trimtest_core::{glob, hash_str, Adapter, Command, Extracted, Index};

/// Marks an import that names a file.
const FILE: &str = "bazel:";
/// Marks an edge to files that would count if they were there (see `Target::reads`).
const WOULD_READ: &str = "?";
/// Workspaces with more targets than this keep the edges that others cover, since finding those takes a bit for each pair.
const MAX_REDUCED: usize = 60_000;

pub struct Bazel {
    root: String,
    launcher: Vec<String>,
    /// Test file -> what runs it, as `//package:name`.
    tests: BTreeMap<String, BTreeSet<String>>,
    /// Test files among them that an `sh_test` runs.
    scripts: BTreeSet<String>,
    /// Every file of the repository at the time, to tell one that is gone.
    files: BTreeSet<String>,
    /// Code that is only compiled, so that comments do not matter.
    compiled: BTreeSet<String>,
    /// Workspaces below this one that it ignores.
    apart: Vec<String>,
    /// Repositories outside this workspace that it uses.
    around: Vec<String>,
    /// Repositories inside this one that hold tests, by the name this one has for them.
    inner: BTreeSet<String>,
    /// Every file a target is made of, and the files it leads to.
    edges: BTreeMap<String, BTreeSet<String>>,
    workspace: BTreeSet<String>,
    /// Test rules whose source file could not be told.
    without_file: usize,
    repo: PathBuf,
    /// By the name of another project.
    others: Mutex<BTreeMap<String, Arc<others::Mentions>>>,
}

/// `glob` calls: what each includes and excludes.
pub type Globs = Vec<(Vec<String>, Vec<String>)>;

/// The `glob` calls in the test rules of a BUILD file.
pub fn test_globs(build: &str) -> Globs {
    let file = starlark::read(build);
    let tests = file.calls.iter().filter(|c| c.function.split('_').any(|w| matches!(w, "test" | "tests")));
    tests.flat_map(|c| &c.args).flat_map(|(_, v)| v.globs.iter().chain(v.names.iter().filter_map(|n| file.defined.get(n)).flat_map(|d| &d.globs))).cloned().collect()
}

/// Directories whose tests are input or someone else's.
fn is_vendored(dir: &str) -> bool {
    dir.split('/').any(|c| matches!(c, "third_party" | "vendor" | "vendored" | "external" | "node_modules" | "testdata" | "fixtures"))
}

/// The topmost directories that hold a workspace.
pub fn roots(markers: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (dir, names) in markers {
        if names.iter().any(|n| n != "REPO.bazel" && WORKSPACE_FILES.contains(&n.as_str())) && !is_vendored(dir) && !out.iter().any(|r| under_root(r, dir)) {
            out.push(dir.clone());
        }
    }
    out
}

fn is_build_file(rel: &str) -> bool {
    BUILD_FILES.contains(&file_name(rel)) || matches!(ext(rel), "bzl" | "proto")
}

/// Is it written for Bazel, if Bazel reads it at all?
fn reads_as_build_file(rel: &str) -> bool {
    BUILD_FILES.contains(&file_name(rel)) || WORKSPACE_FILES.contains(&file_name(rel)) || ext(rel) == "bzl"
}

fn named_as_test(file: &str) -> bool {
    let s = stem(file).to_ascii_lowercase();
    s.split(['_', '-', '.']).any(|w| matches!(w, "test" | "tests" | "unittest" | "unittests" | "spec")) || stem(file).ends_with("Test") || stem(file).ends_with("Tests")
}

/// Can a test rule run or compile this file?
fn is_code(file: &str) -> bool {
    const CODE: &[&str] = &[
        "c", "cc", "cpp", "cxx", "c++", "C", "cu", "m", "mm", "py", "sh", "bash", "java", "kt", "scala", "groovy", "go", "swift", "rs", "js", "mjs", "cjs", "jsx", "ts", "tsx", "rb", "pl", "php",
        "lua", "dart", "hs", "ml", "jl", "r", "R", "cs", "zig",
    ];
    CODE.contains(&ext(file))
}

/// The files that stand for a test rule: of its sources those named like it or as tests, else the only one it has.
fn unit_files(t: &Target, targets: &[Target]) -> Vec<String> {
    let like = |files: &mut dyn Iterator<Item = &String>, all: bool| -> Vec<String> {
        let code: Vec<&String> = files.filter(|f| is_code(f)).collect();
        let own: Vec<String> = code.iter().filter(|f| named_as_test(f) || t.name.as_deref() == Some(stem(f))).map(|f| f.to_string()).collect();
        if own.is_empty() && all {
            return code.into_iter().cloned().collect();
        }
        own
    };
    let found = like(&mut t.sources.iter(), true);
    if !found.is_empty() {
        return found;
    }
    let mut found = like(&mut t.files.iter(), false);
    // A macro puts the code of the test and of its library into one target.
    if found.iter().any(|f| t.name.as_deref() == Some(stem(f))) {
        found.retain(|f| t.name.as_deref() == Some(stem(f)));
    }
    if !found.is_empty() {
        return found;
    }
    // The tests may be in a library that the rule only links.
    like(&mut t.deps.iter().map(|d| &targets[*d]).filter(|d| d.package == t.package && !d.test).flat_map(|d| &d.sources), false)
}

/// Edges between files that reach what the targets reach, and nothing else. A file that only one target has stands for it:
/// whoever depends on the target leads to that file, and that file to the others of the target and to what the target
/// depends on. A target without such a file is looked through, since a file of two targets would join what they depend on. So
/// would a BUILD or `.bzl` file, which every target of a package leads to. A test file never stands for a target: whether
/// a test leads on to other tests is not for its adapter to say.
struct Edges<'a> {
    graph: &'a Graph,
    /// The file that stands for each target, if one can.
    stands: Vec<Option<&'a String>>,
    /// Every string that an edge may lead to, and those of each target by their number: many targets share long lists.
    names: Vec<String>,
    own: Vec<Vec<u32>>,
    reach: Reach,
}

/// Which targets each target leads to, as one row of bits per target.
struct Reach {
    words: usize,
    bits: Vec<u64>,
    /// How many targets each leads to.
    sizes: Vec<u32>,
}

impl Reach {
    fn new(targets: &[Target]) -> Reach {
        let words = if targets.len() > MAX_REDUCED { 0 } else { targets.len().div_ceil(64) };
        let mut r = Reach { words, bits: vec![0; words * targets.len()], sizes: vec![0; targets.len()] };
        if words == 0 {
            return r;
        }
        let order = Self::deps_first(targets);
        // One round is enough unless targets depend on each other in a circle, which only a label read wrongly can do.
        loop {
            let mut changed = false;
            for &id in &order {
                let mut row = r.bits[id * words..][..words].to_vec();
                for &d in &targets[id].deps {
                    row[d / 64] |= 1 << (d % 64);
                    row.iter_mut().zip(&r.bits[d * words..][..words]).for_each(|(a, b)| *a |= b);
                }
                let old = &mut r.bits[id * words..][..words];
                changed |= old != row;
                old.copy_from_slice(&row);
            }
            if !changed {
                r.sizes = (0..targets.len()).map(|id| r.row(id).iter().map(|w| w.count_ones()).sum()).collect();
                return r;
            }
        }
    }
    fn deps_first(targets: &[Target]) -> Vec<usize> {
        let (mut seen, mut out) = (vec![false; targets.len()], Vec::new());
        for start in 0..targets.len() {
            let mut todo = vec![(start, false)];
            while let Some((id, done)) = todo.pop() {
                if done {
                    out.push(id);
                } else if !std::mem::replace(&mut seen[id], true) {
                    todo.push((id, true));
                    todo.extend(targets[id].deps.iter().map(|d| (*d, false)));
                }
            }
        }
        out
    }
    fn row(&self, id: usize) -> &[u64] {
        &self.bits[id * self.words..][..self.words]
    }
}

impl<'a> Edges<'a> {
    fn new(graph: &'a Graph, tests: &BTreeMap<String, BTreeSet<String>>) -> Edges<'a> {
        let mut uses: BTreeMap<&String, usize> = BTreeMap::new();
        for f in graph.targets.iter().flat_map(|t| &t.files) {
            *uses.entry(f).or_default() += 1;
        }
        let stands = graph.targets.iter().map(|t| t.files.iter().find(|f| uses[f] == 1 && !graph.loads.contains_key(*f) && !tests.contains_key(*f))).collect();
        let (mut names, mut numbers, mut own) = (Vec::new(), BTreeMap::new(), Vec::new());
        for t in &graph.targets {
            let all = t.files.iter().cloned().chain(graph.packages.get(&t.package).cloned()).chain(t.reads.iter().map(|r| format!("{WOULD_READ}{r}")));
            let number = |name: String| {
                *numbers.entry(name).or_insert_with_key(|name| {
                    names.push(name.clone());
                    names.len() as u32 - 1
                })
            };
            own.push(all.map(number).collect());
        }
        Edges { graph, stands, names, own, reach: Reach::new(&graph.targets) }
    }

    /// What target `id` is made of and depends on. What one of these leads to anyway is left out: TensorFlow has millions of
    /// such edges.
    fn all(&self, id: usize) -> BTreeSet<String> {
        let targets = &self.graph.targets;
        let (mut stood_for, mut open) = (Vec::new(), vec![id]);
        let (mut seen, mut todo) = (BTreeSet::from([id]), vec![id]);
        while let Some(at) = todo.pop() {
            for &d in targets[at].deps.iter().filter(|d| seen.insert(**d)) {
                if self.stands[d].is_some() {
                    stood_for.push(d);
                } else {
                    open.push(d);
                    todo.push(d);
                }
            }
        }
        stood_for.sort_by_key(|d| std::cmp::Reverse(self.reach.sizes[*d]));
        let mut kept: Vec<usize> = Vec::new();
        let mut covered = vec![0u64; self.reach.words];
        let has = |covered: &[u64], t: usize| covered.get(t / 64).is_some_and(|w| w >> (t % 64) & 1 == 1);
        for d in stood_for {
            if has(&covered, d) {
                continue;
            }
            kept.push(d);
            // One that leads back to `id` covers nothing: it may count on `id` for the same file.
            let row = self.reach.row(d);
            if !has(row, id) {
                covered.iter_mut().zip(row).for_each(|(a, b)| *a |= b);
            }
        }
        let mut out: BTreeSet<String> = kept.iter().filter_map(|d| self.stands[*d]).cloned().collect();
        let mut taken = vec![false; self.names.len()];
        for t in open.into_iter().filter(|t| *t == id || !has(&covered, *t)) {
            out.extend(self.own[t].iter().filter(|n| !std::mem::replace(&mut taken[**n as usize], true)).map(|n| self.names[*n as usize].clone()));
        }
        out
    }
}

impl Bazel {
    /// The scripts that an `sh_test` runs, as paths in the repository.
    pub fn scripts(&self) -> &BTreeSet<String> {
        &self.scripts
    }

    /// The workspace at `root`, and those below it that it does not use. `taken` says whether another runner already has a file as a test.
    pub fn load(repo: &Path, root: &str, launcher: Vec<String>, taken: &dyn Fn(&str) -> bool) -> Vec<Bazel> {
        let walker = ignore::WalkBuilder::new(repo.join(root)).hidden(false).require_git(false).filter_entry(|e| !trimtest_core::select::skip_entry(e)).build();
        let files: BTreeSet<String> = walker
            .flatten()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .filter_map(|e| Some(trimtest_core::adapter::norm_slashes(&e.path().strip_prefix(repo).ok()?.to_string_lossy())))
            .collect();
        let (mut out, mut todo) = (Vec::new(), vec![root.to_string()]);
        while let Some(root) = todo.pop() {
            let graph = Graph::load(repo, &root, &files);
            todo.extend(graph.apart.iter().filter(|d| !is_vendored(d)).cloned());
            out.extend(Self::from_graph(repo, graph, &root, launcher.clone(), &files, taken));
        }
        out
    }

    fn from_graph(repo: &Path, graph: Graph, root: &str, launcher: Vec<String>, files: &BTreeSet<String>, taken: &dyn Fn(&str) -> bool) -> Option<Bazel> {
        let mut tests: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut by_target: Vec<(usize, Vec<String>)> = Vec::new();
        let mut inner = BTreeSet::new();
        let mut without_file = 0;
        let mut scripts = BTreeSet::new();
        let mut known: BTreeMap<String, bool> = BTreeMap::new();
        for (id, t) in graph.targets.iter().enumerate().filter(|(_, t)| t.test && under_root(root, &t.package) && !is_vendored(strip_root(root, &t.package))) {
            let units = unit_files(t, &graph.targets);
            if units.is_empty() {
                without_file += 1;
            }
            // Another runner has this test. What is left of its files are helpers.
            if units.iter().any(|f| *known.entry(f.clone()).or_insert_with(|| taken(f))) {
                continue;
            }
            // `//` means the repository that a package lies in.
            let within = graph.inner.iter().filter(|(d, _)| under_root(root, d) && under_root(d, &t.package)).max_by_key(|(d, _)| d.len());
            let (at, repository) = within.map_or((root, String::new()), |(d, n)| (d.as_str(), format!("@{n}")));
            if !repository.is_empty() && !units.is_empty() {
                inner.insert(repository.clone());
            }
            let label = format!("{repository}//{}:{}", strip_root(at, &t.package), t.name.as_deref().unwrap_or("all"));
            // With more than one source, which of them runs is not known.
            if t.runs_script && t.sources.len() == 1 {
                scripts.extend(units.iter().filter(|u| t.sources.contains(*u)).cloned());
            }
            for u in &units {
                tests.entry(u.clone()).or_default().insert(label.clone());
            }
            by_target.push((id, units));
        }
        if tests.is_empty() && without_file == 0 {
            return None;
        }
        let e = Edges::new(&graph, &tests);
        let mut edges: BTreeMap<String, BTreeSet<String>> = graph.loads.iter().map(|(f, l)| (f.clone(), l.clone())).collect();
        for id in 0..graph.targets.len() {
            if let Some(f) = e.stands[id].cloned() {
                let all = e.all(id);
                edges.entry(f).or_default().extend(all);
            }
            for f in &graph.targets[id].files {
                edges.entry(f.clone()).or_default();
            }
        }
        for (id, units) in by_target {
            for u in units {
                let all = e.all(id);
                edges.entry(u).or_default().extend(all);
            }
        }
        for (f, to) in &mut edges {
            to.remove(f);
        }
        let data: BTreeSet<&String> = graph.targets.iter().flat_map(|t| &t.data).collect();
        let compiled = graph.targets.iter().flat_map(|t| &t.files).filter(|f| cfamily::owns_ext(f) && !data.contains(f)).cloned().collect();
        Some(Bazel {
            files: files.clone(),
            apart: graph.apart.clone(),
            around: graph.around.clone(),
            compiled,
            inner,
            root: root.to_string(),
            launcher,
            tests,
            scripts,
            edges,
            workspace: graph.workspace,
            without_file,
            repo: repo.to_path_buf(),
            others: Mutex::default(),
        })
    }
}

impl Adapter for Bazel {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "bazel".into()
        } else {
            format!("bazel@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    /// A workspace at the top of a repository lies over the projects of the other runners.
    fn holds_projects(&self) -> bool {
        false
    }
    fn notes(&self) -> Vec<String> {
        match self.without_file {
            0 => Vec::new(),
            n => vec![format!("{n} test rules name no source file of their own, so they are not listed and only run with `bazel test //...`")],
        }
    }
    fn owns(&self, rel: &str) -> bool {
        self.edges.contains_key(rel)
    }
    /// The sources belong to the adapters of their languages too.
    fn shares_data(&self, _rel: &str) -> bool {
        true
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        // Anything else may be read as it is, and in BUILD files indentation and numbers count.
        if self.compiled.contains(rel) {
            cfamily::fingerprint(src)
        } else {
            hash_str(src)
        }
    }
    fn extract(&self, rel: &str, _src: &str) -> Extracted {
        let (reads, files): (Vec<&String>, Vec<&String>) = self.edges.get(rel).into_iter().flatten().partition(|f| f.starts_with(WOULD_READ));
        let reads = reads.into_iter().map(|r| r[WOULD_READ.len()..].to_string()).collect();
        Extracted { imports: files.into_iter().map(|f| format!("{FILE}{f}")).collect(), provides: vec![], is_test: self.tests.contains_key(rel), reads }
    }
    /// The edges say which files that are there count.
    fn reads_skip(&self, _glob: &str, changed: &str) -> bool {
        self.files.contains(changed)
    }
    fn resolve(&self, _from: &str, spec: &str, idx: &Index) -> Vec<String> {
        spec.strip_prefix(FILE).filter(|f| idx.has(f)).map(|f| vec![f.to_string()]).unwrap_or_default()
    }
    fn is_trigger_outside(&self, rel: &str) -> bool {
        // Nothing tells who used a BUILD file that is gone.
        let gone = || is_build_file(rel) && !self.files.contains(rel) && self.around.iter().any(|d| under_root(d, rel));
        !under_root(&self.root, rel) && (self.workspace.contains(rel) || gone())
    }
    fn traces(&self, rel: &str) -> bool {
        // What belongs to another workspace is no build file to this one.
        if self.apart.iter().any(|a| under_root(a, rel)) || (!under_root(&self.root, rel) && !self.edges.contains_key(rel) && (is_build_file(rel) || WORKSPACE_FILES.contains(&file_name(rel)))) {
            return true;
        }
        is_build_file(rel) && self.edges.contains_key(rel) && !self.workspace.contains(rel)
    }
    fn keeps_from(&self, rel: &str, other: &dyn Adapter) -> bool {
        // A file that this workspace does not read can belong to another tool: Pants and Buck have files with the same name.
        if !reads_as_build_file(rel) || !(self.edges.contains_key(rel) || self.workspace.contains(rel)) {
            return false;
        }
        let known = self.others.lock().ok().and_then(|o| o.get(&other.name()).cloned());
        let mentions = known.unwrap_or_else(|| {
            let new = Arc::new(others::Mentions::load(&self.repo, &self.files, other));
            if let Ok(mut o) = self.others.lock() {
                o.insert(other.name(), new.clone());
            }
            new
        });
        !mentions.reach(other.root(), rel)
    }
    fn discovery_key(&self) -> String {
        hash_str(&format!("{:?}{:?}{:?}", self.edges, self.tests, self.compiled))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let own = ["MODULE.bazel.lock", ".bazelrc", ".bazelversion", ".bazelignore", "*.bazelrc", "*.MODULE.bazel"].iter().map(|n| n.to_string());
        own.chain(WORKSPACE_FILES.iter().map(|n| n.to_string())).chain(self.workspace.iter().map(|f| if f.contains('/') { glob::escape(f) } else { format!("./{}", glob::escape(f)) })).collect()
    }
    /// One Bazel runs at a time in a workspace, and one command builds what its tests share once.
    fn batch_size(&self) -> Option<usize> {
        Some(2000)
    }
    fn full_selection_is_unfiltered(&self) -> bool {
        true
    }
    fn unrunnable(&self, tests: &[String]) -> Vec<String> {
        tests.iter().filter(|t| !self.tests.contains_key(*t)).cloned().collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv = self.launcher.clone();
        argv.push("test".into());
        if all {
            // Everything that is no test would be built as well.
            argv.extend(["--build_tests_only".to_string(), "//...".into()]);
            argv.extend(self.inner.iter().map(|r| format!("{r}//...")));
        } else {
            let targets: BTreeSet<&String> = tests.iter().filter_map(|t| self.tests.get(t)).flatten().collect();
            if targets.iter().any(|t| t.ends_with(":all")) {
                argv.push("--build_tests_only".into());
            }
            argv.push("--".into());
            argv.extend(targets.into_iter().cloned());
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
}

#[cfg(test)]
mod tests;
