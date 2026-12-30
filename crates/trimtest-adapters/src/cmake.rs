//! C and C++ projects built with CMake and tested with CTest (GoogleTest, Catch2, doctest, plain programs, scripts).
//!
//! A test unit is a test program: the source file named like it stands for it. A program depends on every source linked
//! into it, so what is known comes from a configured build directory (see [`model`]); headers are found by reading
//! `#include` lines, which also works for a tree that was not built. Without a build directory every test runs.
mod model;
mod rules;
mod testfile;

use crate::cfamily;
use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use trimtest_core::adapter::{join, parent, strip_root, under_root, ANY_SPEC};
use trimtest_core::{glob, hash_str, Adapter, Command, Extracted, Index};

use model::{Model, Unit};

/// Marks an import spec that names a file a test program is built from.
const LINK: &str = "link:";
/// Longest test filter in one command: Windows allows about 32,000 characters.
const MAX_FILTER: usize = 24_000;

pub struct Cmake {
    pub root: String,
    /// The repository.
    pub repo: PathBuf,
    /// What the build says, or why nothing could be learned from one.
    model: Result<Model, String>,
    /// The named build directory (`[cmake] build_dir`), as written.
    named: Option<String>,
}

/// Directories whose CMake projects are somebody else's.
fn is_vendored(dir: &str) -> bool {
    dir.split('/').any(|c| {
        matches!(
            c.to_ascii_lowercase().as_str(),
            "third_party" | "third-party" | "thirdparty" | "3rdparty" | "vendor" | "vendored" | "external" | "extern" | "externals" | "deps" | "_deps" | "submodules"
        )
    })
}

/// Does this CMake text register tests with CTest?
fn registers_tests(text: &str) -> bool {
    testfile::commands(text).iter().any(|(name, args)| match name.to_ascii_lowercase().as_str() {
        "enable_testing" | "add_test" => true,
        "include" => args.first().is_some_and(|a| matches!(a.as_str(), "CTest" | "GoogleTest" | "Catch" | "doctest")),
        n => n.ends_with("_discover_tests"),
    })
}

/// The CMake projects of a repository: the topmost directories with a `CMakeLists.txt`, when they have tests.
pub fn roots(root: &Path, markers: &std::collections::BTreeMap<String, Vec<String>>, forced: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for dir in markers.iter().filter(|(_, n)| n.iter().any(|n| n == "CMakeLists.txt")).map(|(d, _)| d) {
        if forced(dir) {
            out.push(dir.clone());
        } else if !is_vendored(dir) && !out.iter().any(|r| under_root(r, dir)) {
            let below = markers.iter().filter(|(d, _)| under_root(dir, d) && (d == &dir || !is_vendored(strip_root(dir, d))));
            let mut files = below.flat_map(|(d, names)| names.iter().filter(|n| *n == "CMakeLists.txt" || n.ends_with(".cmake")).map(move |n| join(d, n)));
            if files.any(|f| std::fs::read(root.join(&f)).is_ok_and(|b| registers_tests(&String::from_utf8_lossy(&b)))) {
                out.push(dir.clone());
            }
        }
    }
    out
}

impl Cmake {
    pub fn load(repo: &Path, root: &str, named: Option<&str>) -> Cmake {
        let source = repo.join(root);
        let model = match model::find_build(&source, named.map(|n| repo.join(n)).as_deref()) {
            Some(build) => Model::load(repo, &source, &build).and_then(|m| if m.units.is_empty() { Err(format!("the CMake build in {} registers no tests", m.build.display())) } else { Ok(m) }),
            None => Err(match named {
                Some(n) => format!("`{n}` ([cmake] build_dir) is not a configured build of this project"),
                None => "no configured CMake build directory was found, so what each test is built from is unknown".to_string(),
            }),
        };
        Cmake { root: root.to_string(), repo: repo.to_path_buf(), model, named: named.map(String::from) }
    }

    fn unit(&self, rel: &str) -> Option<&Unit> {
        self.model.as_ref().ok()?.units.get(rel)
    }

    /// The build directory as an argument for commands that run in the project's directory.
    fn build_arg(&self) -> String {
        let shown = |p: &Path| {
            let source = self.repo.join(&self.root);
            trimtest_core::adapter::norm_slashes(&p.strip_prefix(&source).unwrap_or(p).to_string_lossy())
        };
        match (&self.model, &self.named) {
            (Ok(m), _) => shown(&m.build),
            (_, Some(n)) => shown(&self.repo.join(n)),
            // The first configured build is used even when it taught nothing.
            _ => model::find_build(&self.repo.join(&self.root), None).map_or("build".into(), |b| shown(&b)),
        }
    }

    fn command(&self, argv: Vec<String>) -> Command {
        Command { cwd: self.root.clone(), argv }
    }

    fn build_command(&self, targets: &BTreeSet<&str>) -> Command {
        let mut argv = vec!["cmake".to_string(), "--build".into(), self.build_arg()];
        if let Some(c) = self.model.as_ref().ok().and_then(|m| m.config.clone()) {
            argv.extend(["--config".into(), c]);
        }
        // Without a number, `make` would start every compiler at once.
        if std::env::var_os("CMAKE_BUILD_PARALLEL_LEVEL").is_none() {
            argv.extend(["--parallel".into(), std::thread::available_parallelism().map_or(1, |n| n.get()).to_string()]);
        }
        if !targets.is_empty() {
            argv.push("--target".into());
            argv.extend(targets.iter().map(|t| t.to_string()));
        }
        self.command(argv)
    }

    fn ctest_command(&self, filter: Option<String>) -> Command {
        let mut argv = vec!["ctest".to_string(), "--test-dir".into(), self.build_arg(), "--output-on-failure".into()];
        if let Some(c) = self.model.as_ref().ok().and_then(|m| m.config.clone()) {
            argv.extend(["-C".into(), c]);
        }
        if let Some(f) = filter {
            argv.extend(["-R".into(), f]);
        }
        self.command(argv)
    }

    /// The tests registered now that belong to `tests`, and those of `tests` whose programs list theirs only once built.
    fn registered(&self, tests: &[String]) -> (BTreeSet<String>, BTreeSet<String>) {
        let (mut names, mut waiting) = (BTreeSet::new(), BTreeSet::new());
        let Ok(m) = &self.model else { return (names, waiting) };
        let units: Vec<(&String, &Unit)> = tests.iter().filter_map(|t| m.units.get_key_value(t)).collect();
        let reg = testfile::read(&m.build);
        for (key, u) in &units {
            for t in &reg.tests {
                match t.stands_in_for() {
                    Some(n) if u.runs.contains(n) => drop(waiting.insert(key.to_string())),
                    Some(_) => {}
                    None if m.program_of(&t.argv).is_some_and(|p| u.runs.contains(p)) || u.scripts.contains(&t.name) => drop(names.insert(t.name.clone())),
                    None => {}
                }
            }
            // Tests that CTest itself discovers have no name before it runs.
            let deferred = |p: &(&String, &String)| u.runs.contains(p.1) && reg.deferred.iter().any(|t| t.contains("PRE_TEST") && t.contains(p.0.as_str()));
            if m.programs.iter().any(|p| deferred(&p)) {
                waiting.insert(key.to_string());
            }
        }
        (names, waiting)
    }
}

/// `-R` filters that match exactly these names, as few as the command line allows.
fn filters(names: &BTreeSet<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for n in names {
        let n: String = n.chars().flat_map(|c| if "\\^$.|?*+()[]".contains(c) { vec!['\\', c] } else { vec![c] }).collect();
        if !cur.is_empty() && cur.len() + n.len() > MAX_FILTER {
            out.push(format!("^({cur})$"));
            cur.clear();
        }
        if !cur.is_empty() {
            cur.push('|');
        }
        cur.push_str(&n);
    }
    if !cur.is_empty() {
        out.push(format!("^({cur})$"));
    }
    out
}

/// Files that look like tests, for a project whose build is not known. Only their number matters: everything runs.
fn looks_like_test(rel: &str, src: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let compiled = matches!(ext(rel).to_ascii_lowercase().as_str(), "c" | "cc" | "cpp" | "cxx" | "c++" | "cu" | "m" | "mm");
    let s = stem(rel).to_ascii_lowercase().replace('-', "_");
    let named = s.starts_with("test_") || ["_test", "_tests", "_unittest", "_spec"].iter().any(|e| s.ends_with(e)) || s == "test" || s == "tests";
    compiled && (named || re(&R, r"(?m)^\s*(?:TEST|TEST_F|TEST_P|TYPED_TEST|TEST_CASE|SCENARIO|BOOST_AUTO_TEST_CASE|BOOST_FIXTURE_TEST_CASE)\s*\(").is_match(src))
}

impl Adapter for Cmake {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "ctest".into()
        } else {
            format!("ctest@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn notes(&self) -> Vec<String> {
        match &self.model {
            Ok(_) => Vec::new(),
            Err(why) => vec![format!("{why}; every test runs. Configure one with `cmake -S . -B build`, or name it in trimtest.toml: [cmake] build_dir")],
        }
    }
    fn owns(&self, rel: &str) -> bool {
        let listed = self.model.as_ref().is_ok_and(|m| m.sources.contains(rel));
        listed || (under_root(&self.root, rel) && (cfamily::owns_ext(rel) || self.unit(rel).is_some()))
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        if cfamily::owns_ext(rel) {
            cfamily::fingerprint(src)
        } else {
            hash_str(src)
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let code = cfamily::owns_ext(rel);
        let mut e = Extracted { provides: cfamily::provides(rel), ..Extracted::default() };
        if code {
            e.imports = cfamily::includes(src);
            e.reads = cfamily::data_reads(src);
        }
        match &self.model {
            Ok(m) => {
                if let Some(u) = m.units.get(rel) {
                    e.is_test = true;
                    e.imports.extend(u.deps.iter().map(|d| format!("{LINK}{d}")));
                    e.reads.extend(u.reads.iter().cloned());
                    if u.any && !e.imports.iter().any(|i| i == ANY_SPEC) {
                        e.imports.push(ANY_SPEC.to_string());
                    }
                }
            }
            Err(_) => e.is_test = code && looks_like_test(rel, src),
        }
        e
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if let Some(p) = spec.strip_prefix(LINK) {
            return if idx.has(p) { vec![p.to_string()] } else { Vec::new() };
        }
        // The include directories of a compiled source are known; a header is read under those of whoever includes it.
        let dirs: Vec<String> = match &self.model {
            Ok(m) => m.includes.get(from).unwrap_or(&m.all_includes).iter().cloned().collect(),
            Err(_) => Vec::new(),
        };
        cfamily::resolve_include(from, spec, &dirs, idx)
    }
    /// A directory a test is handed (`-DDATA_DIR=.../tests`) holds data for it. Program text there is compiled, not read,
    /// so it does not count unless the test is handed that very file.
    fn reads_skip(&self, pattern: &str, changed: &str) -> bool {
        pattern.ends_with("**") && cfamily::owns_ext(changed) && self.owns(changed)
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let mut t: Vec<String> =
            ["CMakeLists.txt", "*.cmake", "CMakePresets.json", "CMakeUserPresets.json", "vcpkg.json", "vcpkg-configuration.json", "conanfile.txt", "conanfile.py", "CTestCustom.*", "CTestConfig.*"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        t.extend(self.model.iter().flat_map(|m| m.inputs.iter().map(|i| glob::escape(i))));
        t
    }
    fn run_all_reason(&self, _total_tests: usize) -> Option<String> {
        self.model.as_ref().err().cloned()
    }
    fn discovery_key(&self) -> String {
        match &self.model {
            Ok(m) => format!("{:?}{:?}{:?}", m.units, m.includes, m.all_includes),
            Err(_) => "no build".into(),
        }
    }
    /// Nothing in a C or C++ project runs before it is built.
    fn runs_only_when_built(&self, _rel: &str) -> bool {
        true
    }
    fn test_side(&self, rel: &str) -> bool {
        self.unit(rel).is_some() || parent(strip_root(&self.root, rel)).split('/').any(|c| matches!(c.to_ascii_lowercase().as_str(), "test" | "tests" | "testing" | "unittest" | "unittests"))
    }
    /// A test program that starts processes may start any program of the build; library code that does (a terminal
    /// size, a compiler) is no reason to think so.
    fn finds_build_output(&self, _rel: &str, src: &str) -> bool {
        self.spawns_processes(src)
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static R: OnceLock<Regex> = OnceLock::new();
        re(&R, r"\b(?:system|_?popen|_?w?exec[lv][pe]{0,2}|_w?spawn[lv][pe]{0,2}|posix_spawnp?|CreateProcess[AW]?|ShellExecute(?:Ex)?[AW]?|subprocess_create(?:_ex)?|dlopen|LoadLibrary(?:Ex)?[AW]?)\s*\(|\bboost::process\b|\bQProcess\b").is_match(src)
    }
    fn runnable_source(&self, src: &str) -> String {
        crate::swift::blank_c_comments(src)
    }
    fn batch_size(&self) -> Option<usize> {
        // One build and one CTest run for the whole selection.
        Some(usize::MAX)
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let Ok(m) = &self.model else {
            let build = self.build_arg();
            let configure = self.command(vec!["cmake".into(), "-S".into(), ".".into(), "-B".into(), build]);
            return vec![configure, self.build_command(&BTreeSet::new())];
        };
        let units: Vec<&Unit> = if all { m.units.values().collect() } else { tests.iter().filter_map(|t| m.units.get(t)).collect() };
        let targets: BTreeSet<&str> = units.iter().flat_map(|u| u.build.iter().map(String::as_str)).collect();
        let mut out = Vec::new();
        // What a script uses is unknown, so everything is built for it.
        if units.iter().any(|u| u.any) {
            out.push(self.build_command(&BTreeSet::new()));
        }
        // The default build leaves out what is marked EXCLUDE_FROM_ALL.
        if !targets.is_empty() {
            out.push(self.build_command(&targets));
        }
        out
    }
    fn follow_up_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        if all || self.model.is_err() {
            return vec![self.ctest_command(None)];
        }
        let (names, waiting) = self.registered(tests);
        if !waiting.is_empty() {
            // Which tests these programs have is not written down anywhere: run them all rather than miss one.
            return vec![self.build_command(&BTreeSet::new()), self.ctest_command(None)];
        }
        filters(&names).into_iter().map(|f| self.ctest_command(Some(f))).collect()
    }
    fn verify_ran(&self, tests: &[String], _started: std::time::SystemTime) -> Vec<String> {
        if self.model.is_err() {
            return Vec::new();
        }
        tests
            .iter()
            .filter(|t| {
                let (names, waiting) = self.registered(std::slice::from_ref(t));
                names.is_empty() && waiting.is_empty()
            })
            .cloned()
            .collect()
    }
}
