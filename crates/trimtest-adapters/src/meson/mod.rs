//! C and C++ projects built with Meson. Static tier: the tests, their sources and the libraries they link come from
//! the `meson.build` files (`eval`), what those sources include from the files themselves (`cfamily`).
//!
//! A test unit is a file: the source of a test program that belongs to that program alone, or the script a test runs.
//! Everything a test program is linked from is an edge from its unit, so no build has to exist to select tests.
mod eval;
pub(crate) mod parse;

use crate::cfamily;
use crate::util::*;
use eval::{Model, Program, Test};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use trimtest_core::adapter::{join, parent, strip_root, under_root, ANY_SPEC};
use trimtest_core::{hash_str, Adapter, Command, Extracted, Index};

/// The import of everything a test unit is linked from.
const LINKED: &str = "meson:linked";

/// One test unit.
#[derive(Clone, Debug, Default, PartialEq)]
struct Unit {
    /// Names of its Meson tests. `None`: one of them is computed, so they cannot be named.
    names: Option<BTreeSet<String>>,
    /// C-family files it is built from or handed.
    sources: BTreeSet<String>,
    /// Globs of the other files it is built from or reads.
    reads: BTreeSet<String>,
    /// It may depend on any file: it runs a script or another program, or its sources are computed.
    any: bool,
}

pub struct Meson {
    root: String,
    abs: PathBuf,
    /// Command that starts Meson.
    launcher: Vec<String>,
    /// Name in `project()`, which qualifies test names on the command line.
    project: Option<String>,
    units: BTreeMap<String, Unit>,
    include_dirs: Vec<String>,
    triggers: Vec<String>,
    notes: Vec<String>,
    unreadable: Option<String>,
}

/// Does this build file start a project, rather than belong to one above it?
pub fn is_project(text: &str) -> bool {
    text.lines().any(|l| l.trim_start().strip_prefix("project").is_some_and(|r| r.trim_start().starts_with('(')))
}

/// The file that stands for each test program: a source with `main` that no other test program has, if there is one.
fn unit_files(model: &Model, repo: &Path) -> BTreeMap<usize, String> {
    let mut own: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for t in &model.tests {
        let Program::Built(n) = t.program else { continue };
        own.entry(n).or_insert_with(|| {
            let direct: Vec<String> = model.nodes[n].own.iter().filter(|f| cfamily::owns_ext(f)).cloned().collect();
            // All of it may come from libraries and objects.
            if direct.is_empty() {
                model.closure(n).0.into_iter().filter(|f| cfamily::owns_ext(f)).collect()
            } else {
                direct
            }
        });
    }
    let mut users: BTreeMap<&str, usize> = BTreeMap::new();
    for f in own.values().flat_map(|fs| fs.iter().collect::<BTreeSet<_>>()) {
        *users.entry(f).or_default() += 1;
    }
    let test_like = |f: &str| {
        let f = f.to_ascii_lowercase();
        f.contains("test") || f.contains("check") || f.contains("spec")
    };
    own.iter()
        .filter_map(|(n, files)| {
            let header = |f: &String| ext(f).to_ascii_lowercase().starts_with('h');
            // The first of the best: sources come in the order the author gave.
            let rank = |f: &&String| {
                let main = files.len() > 1 && cfamily::defines_main(&std::fs::read_to_string(repo.join(f)).unwrap_or_default());
                (header(f), users[f.as_str()] > 1, !main, !test_like(f))
            };
            files.iter().min_by_key(rank).map(|f| (*n, f.clone()))
        })
        .collect()
}

impl Meson {
    /// `root` is the project's directory in the repository at `repo`.
    pub fn load(repo: &Path, root: &str, launcher: Vec<String>) -> Meson {
        let model = eval::evaluate(repo, root);
        let files = unit_files(&model, repo);
        let mut units: BTreeMap<String, Unit> = BTreeMap::new();
        let mut computed: BTreeSet<String> = BTreeSet::new();
        for t in &model.tests {
            let (path, unknown) = Self::unit_of(t, &files);
            let (sources, incomplete) = model.closure(t.node);
            if incomplete && matches!(t.program, Program::Built(_)) {
                computed.insert(path.clone());
            }
            let unit = units.entry(path.clone()).or_insert_with(|| Unit { names: Some(BTreeSet::new()), ..Unit::default() });
            match (&t.name, &mut unit.names) {
                (Some(n), Some(names)) => {
                    names.insert(n.clone());
                }
                _ => unit.names = None,
            }
            unit.any |= unknown || incomplete;
            for f in sources.into_iter().filter(|f| *f != path) {
                if cfamily::owns_ext(&f) {
                    unit.sources.insert(f);
                } else {
                    unit.reads.insert(cfamily::escape_glob(&f));
                }
            }
            // A script reads what lies beside it: helpers, expected output.
            if unknown {
                let dir = parent(&path);
                if dir != root {
                    unit.reads.insert(format!("{}/**", cfamily::escape_glob(dir)));
                }
            }
        }
        // Such a unit imports every file that is not a test, so only the test files among its sources need naming.
        let tests: BTreeSet<String> = units.keys().cloned().collect();
        units.values_mut().filter(|u| u.any).for_each(|u| u.sources.retain(|s| tests.contains(s)));
        let mut notes = Vec::new();
        if !computed.is_empty() {
            let few: Vec<&str> = computed.iter().take(3).map(|s| strip_root(root, s)).collect();
            notes.push(format!("any C or C++ change selects {} test file(s) whose sources `meson.build` computes, e.g. {}", computed.len(), few.join(", ")));
        }
        let mut triggers: Vec<String> = ["meson.build", "meson_options.txt", "meson.options", "*.wrap"].iter().map(|s| s.to_string()).collect();
        // A file in one of its directories, not the lock file `meson setup` leaves in it.
        triggers.push(join(&cfamily::escape_glob(root), "subprojects/*/**"));
        triggers.extend(model.configure_inputs.iter().map(|f| cfamily::escape_glob(f)));
        Meson {
            abs: repo.join(root),
            root: root.to_string(),
            launcher,
            project: model.project.clone(),
            units,
            include_dirs: if model.unknown_includes { Vec::new() } else { model.include_dirs.into_iter().collect() },
            triggers,
            notes,
            unreadable: model.unreadable,
        }
    }

    /// Is there a test, or a build file that could not be read and may declare one?
    pub fn has_tests(&self) -> bool {
        !self.units.is_empty() || self.unreadable.is_some()
    }

    /// The file a test belongs to, and whether what it runs is beyond the build files.
    fn unit_of(t: &Test, files: &BTreeMap<usize, String>) -> (String, bool) {
        match &t.program {
            Program::Built(n) => match files.get(n) {
                Some(f) => (f.clone(), false),
                None => (t.declared_in.clone(), true),
            },
            Program::Script(f) => (f.clone(), true),
            Program::Other => (t.args.first().unwrap_or(&t.declared_in).clone(), true),
        }
    }

    /// The build directory, relative to the project: `TRIMTEST_MESON_BUILD_DIR`, or one that is set up already.
    /// The flag says whether it exists.
    fn build_dir(&self) -> (String, bool) {
        let ready = |d: &str| self.abs.join(d).join("meson-private/coredata.dat").is_file();
        if let Some(d) = std::env::var("TRIMTEST_MESON_BUILD_DIR").ok().filter(|d| !d.trim().is_empty()) {
            let set = ready(&d);
            return (d, set);
        }
        let below = |dir: &str| -> Vec<String> {
            let mut out: Vec<String> = std::fs::read_dir(self.abs.join(dir))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|e| e.file_name().into_string().ok())
                .map(|n| join(dir, &n))
                .collect();
            out.sort();
            out
        };
        let found = ["build", "builddir", "_build"].iter().map(|s| s.to_string()).chain(below("")).find(|d| ready(d));
        // `build/debug`, `out/x64`
        let found = found.or_else(|| ["build", "builddir", "_build", "out"].iter().flat_map(|d| below(d)).find(|d| ready(d)));
        found.map_or_else(|| (self.new_build_dir(), false), |d| (d, true))
    }

    /// Where to set up a build. `build` is left to CMake in a project that has both: one directory cannot hold two builds.
    fn new_build_dir(&self) -> String {
        let cmake = self.abs.join("CMakeLists.txt").is_file();
        let free = |d: &&str| !(cmake && *d == "build") && !self.abs.join(d).join("CMakeCache.txt").exists();
        ["build", "builddir"].into_iter().find(free).unwrap_or("build-meson").to_string()
    }

    /// Names of the tests an existing build has, and of those that its last run (since `started`) ran.
    fn last_run(&self, started: std::time::SystemTime) -> Option<(BTreeSet<String>, BTreeSet<String>)> {
        let build = self.abs.join(self.build_dir().0);
        let known: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(build.join("meson-info/intro-tests.json")).ok()?).ok()?;
        let known = known.as_array()?.iter().filter_map(|t| t["name"].as_str().map(String::from)).collect();
        let log = build.join("meson-logs/testlog.json");
        // File times may be coarser than the clock.
        let fresh = std::fs::metadata(&log).and_then(|m| m.modified()).is_ok_and(|m| m + std::time::Duration::from_secs(2) >= started);
        let text = if fresh { std::fs::read_to_string(&log).unwrap_or_default() } else { String::new() };
        let ran = text.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).filter_map(|t| t["name"].as_str().map(String::from)).collect();
        Some((known, ran))
    }
}

/// A test name as an argument of `meson test`, which reads it as `project:pattern`.
fn name_arg(project: Option<&str>, name: &str) -> String {
    let literal = |s: &str| s.chars().map(|c| if "*?[".contains(c) { format!("[{c}]") } else { c.to_string() }).collect::<String>();
    // Everything before the first colon is a project, so one in the project's own name cannot be written.
    let project = project.filter(|p| !p.is_empty() && !p.contains(':') && !p.starts_with('-')).map_or("*".to_string(), literal);
    format!("{project}:{}", literal(name))
}

impl Adapter for Meson {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "meson".into()
        } else {
            format!("meson@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn notes(&self) -> Vec<String> {
        self.notes.clone()
    }
    fn owns(&self, rel: &str) -> bool {
        under_root(&self.root, rel) && (cfamily::owns_ext(rel) || self.units.contains_key(rel)) && !under_root(&join(&self.root, "subprojects"), rel)
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        if cfamily::owns_ext(rel) {
            cfamily::fingerprint(src)
        } else {
            hash_str(src)
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let unit = self.units.get(rel);
        let c = cfamily::owns_ext(rel);
        let mut imports = if c { cfamily::includes(src) } else { Vec::new() };
        let mut reads = if c { cfamily::data_reads(src) } else { Vec::new() };
        if let Some(u) = unit {
            imports.push(LINKED.into());
            if u.any && !imports.iter().any(|i| i == ANY_SPEC) {
                imports.push(ANY_SPEC.into());
            }
            reads.extend(u.reads.iter().cloned());
        }
        Extracted { imports, provides: cfamily::provides(rel), is_test: unit.is_some(), reads }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if spec == LINKED {
            return self.units.get(from).map(|u| u.sources.iter().filter(|s| idx.has(s)).cloned().collect()).unwrap_or_default();
        }
        cfamily::resolve_include(from, spec, &self.include_dirs, idx)
    }
    /// What lies beside a script is its data, but another test there is not: a script that runs it says its name.
    fn reads_skip(&self, glob: &str, changed: &str) -> bool {
        glob.ends_with("/**") && self.units.contains_key(changed)
    }
    /// What a file is depends on the build files.
    fn discovery_key(&self) -> String {
        format!("{:?}", self.units)
    }
    fn full_run_triggers(&self) -> Vec<String> {
        self.triggers.clone()
    }
    fn run_all_reason(&self, _total_tests: usize) -> Option<String> {
        self.unreadable.as_ref().map(|why| format!("cannot read the build files ({why})"))
    }
    fn spawns_processes(&self, src: &str) -> bool {
        cfamily::starts_other_code(src)
    }
    fn full_selection_is_unfiltered(&self) -> bool {
        true
    }
    /// One `meson test`: it builds what the named tests need, and two at once would build in the same directory.
    fn batch_size(&self) -> Option<usize> {
        Some(usize::MAX)
    }
    fn unrunnable(&self, tests: &[String]) -> Vec<String> {
        tests.iter().filter(|t| !self.units.contains_key(*t)).cloned().collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let (build, exists) = self.build_dir();
        let mut out = Vec::new();
        let mut meson = |args: &[&str], names: Vec<String>| {
            let argv = self.launcher.iter().cloned().chain(args.iter().map(|a| a.to_string())).chain(names).collect();
            out.push(Command { cwd: self.root.clone(), argv });
        };
        let names: Option<Vec<&BTreeSet<String>>> = tests.iter().filter_map(|t| self.units.get(t)).map(|u| u.names.as_ref()).collect();
        let names = match names {
            Some(n) if !all => n.into_iter().flatten().map(|n| name_arg(self.project.as_deref(), n)).collect::<BTreeSet<_>>().into_iter().collect(),
            // A test whose name is computed can only be run with all of them.
            _ => Vec::new(),
        };
        if names.is_empty() && !all && !tests.iter().any(|t| self.units.contains_key(t)) {
            return out;
        }
        let dir = safe_arg(&build);
        if !exists {
            meson(&["setup", &dir], Vec::new());
        }
        meson(&["test", "-C", &dir, "--print-errorlogs"], names);
        out
    }
    /// `meson test` passes when no test has the name. A test that this build does not have (another system, an option
    /// that is off) is not reported: running everything would not run it either.
    fn verify_ran(&self, tests: &[String], started: std::time::SystemTime) -> Vec<String> {
        let Some((known, ran)) = self.last_run(started) else { return tests.to_vec() };
        let missing = |t: &&String| {
            let Some(names) = self.units.get(*t).and_then(|u| u.names.as_ref()) else { return ran.is_empty() };
            // The log writes `project:suite / name`, the list only `name`.
            let did = |n: &String| ran.iter().any(|r| r == n || r.ends_with(&format!(" / {n}")) || r.ends_with(&format!(":{n}")));
            names.iter().any(|n| known.contains(n) && !did(n))
        };
        tests.iter().filter(missing).cloned().collect()
    }
}

#[cfg(test)]
mod tests;
