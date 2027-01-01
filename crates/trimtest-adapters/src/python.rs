use crate::pathdeps;
use crate::util::*;
use std::collections::BTreeSet;
use std::path::Path;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use trimtest_core::{hash_str, Adapter, Command, CoverageRun, Covered, Extracted, Index, Unit};
use trimtest_graph::{python_imports, python_units, token_stream, Lang};

/// Which Python test runner a project uses. pytest is the default; the others are chosen by
/// `detect_runner` (unittest/nose2) and by the behave markers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PyRunner {
    #[default]
    Pytest,
    Unittest,
    Nose2,
    Behave,
}

impl PyRunner {
    /// `[runner]` config keys that set the command prefix, most specific first.
    pub fn kinds(self) -> &'static [&'static str] {
        match self {
            PyRunner::Pytest => &["python", "pytest"],
            PyRunner::Unittest => &["python", "unittest"],
            PyRunner::Nose2 => &["python", "nose2"],
            PyRunner::Behave => &["python", "behave"],
        }
    }
}

use std::ops::Bound::{Excluded, Included, Unbounded};

type Markers = std::collections::BTreeMap<String, Vec<String>>;

/// Marker directories at or below `dir`.
fn dirs_under<'a>(markers: &'a Markers, dir: &'a str) -> impl Iterator<Item = (&'a String, &'a Vec<String>)> {
    // The map is sorted, so what is below `dir` lies between `dir/` and `dir0`.
    let below = if dir.is_empty() { (Unbounded, Unbounded) } else { (Included(format!("{dir}/")), Excluded(format!("{dir}0"))) };
    let own = markers.get_key_value(dir).filter(|_| !dir.is_empty());
    own.into_iter().chain(markers.range::<String, _>(below))
}

/// Is this a file that loose Python projects are found by, or that decides how they run?
pub(crate) fn is_marker(name: &str) -> bool {
    [".py", ".txt", ".in", ".cfg", ".ini", ".toml"].iter().any(|e| name.ends_with(e)) || matches!(name, "Pipfile" | "BUILD" | "BUILD.bazel" | "WORKSPACE" | "WORKSPACE.bazel" | "MODULE.bazel")
}

/// Pick the runner of the (non-behave) Python project at `dir`. pytest is the default and wins
/// whenever anything mentions it (config, requirements, a conftest.py or a test importing it);
/// unittest needs positive evidence (a `TestCase` in a test module), nose2 its config or dependency.
/// Running unittest over a pytest suite would collect nothing and pass, so doubt means pytest.
/// `nested` are projects of their own below it, which decide nothing here.
pub(crate) fn detect_runner(root: &Path, dir: &str, markers: &Markers, nested: &[String]) -> PyRunner {
    let own = || dirs_under(markers, dir).filter(|(d, _)| !nested.iter().any(|n| under_root(n, d)));
    let pytest_files = ["pytest.ini", ".pytest.ini", "pytest.toml", ".pytest.toml", "conftest.py"];
    let mut nose2 = false;
    let mut text = String::new();
    for (d, names) in own() {
        for n in names {
            if pytest_files.contains(&n.as_str()) {
                return PyRunner::Pytest;
            }
            if n == "unittest.cfg" || n == "nose2.cfg" {
                nose2 = true;
            }
            let config = d == dir && matches!(n.as_str(), "pyproject.toml" | "setup.cfg" | "tox.ini" | "setup.py" | "Pipfile" | "noxfile.py");
            let reqs = (n.ends_with(".txt") || n.ends_with(".in")) && n.contains("requirements");
            if config || reqs {
                text.push_str(&crate::read(root, d, n));
                text.push('\n');
            }
        }
    }
    let text = text.to_lowercase();
    if text.contains("pytest") {
        return PyRunner::Pytest;
    }
    static PYTEST_IMPORT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pytest_import = PYTEST_IMPORT.get_or_init(|| regex::Regex::new(r"(?m)^\s*(?:import|from)\s+pytest\b").unwrap());
    let mut testcase = false;
    for (d, names) in own() {
        for n in names.iter().filter(|n| n.ends_with(".py") && (n.starts_with("test") || n.ends_with("_test.py"))) {
            let src = crate::read(root, d, n);
            if pytest_import.is_match(&src) {
                return PyRunner::Pytest;
            }
            testcase |= src.contains("unittest") && src.contains("TestCase");
        }
    }
    if nose2 || text.contains("nose2") {
        PyRunner::Nose2
    } else if testcase {
        PyRunner::Unittest
    } else {
        PyRunner::Pytest
    }
}

/// Directory names whose Python files are data or somebody else's code, not this repository's tests.
const NOT_OWN_TESTS: &[&str] = &["fixtures", "__fixtures__", "testdata", "test_data", "test-data", "vendor", "third_party", "site-packages"];

/// The text of the BUILD file that covers a directory of a Bazel workspace: its own, or the nearest above.
struct Bazel {
    build: String,
    /// The directory, seen from that file.
    below: String,
}

impl Bazel {
    fn read(root: &Path, markers: &Markers, dir: &str) -> Bazel {
        let find = |d: &str, files: &[&str]| markers.get(d).and_then(|n| n.iter().find(|n| files.contains(&n.as_str())));
        if find("", &["MODULE.bazel", "WORKSPACE", "WORKSPACE.bazel"]).is_none() {
            return Bazel { build: String::new(), below: String::new() };
        }
        let mut at = dir;
        loop {
            if let Some(n) = find(at, &["BUILD.bazel", "BUILD"]) {
                return Bazel { build: crate::read(root, at, n), below: strip_root(at, dir).to_string() };
            }
            if at.is_empty() {
                return Bazel { build: String::new(), below: String::new() };
            }
            at = parent(at);
        }
    }
    /// Does Bazel run this unittest file? Those seldom find their imports otherwise. A rule names it, or collects Python
    /// files with `glob`. A file that no rule names runs without Bazel, and so does one that uses pytest.
    fn runs(&self, name: &str, src: &str) -> bool {
        static GLOB: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        static STRING: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        if self.build.is_empty() || src.contains("pytest") {
            return false;
        }
        let file = join(&self.below, name);
        let whole = regex::escape(file.trim_end_matches(".py"));
        if regex::Regex::new(&format!(r#"["':]{whole}(?:\.py)?["']"#)).is_ok_and(|n| n.is_match(&self.build)) {
            return true;
        }
        let string = crate::util::re(&STRING, r#"["']([^"'\n]+)["']"#);
        let any = |text: &str| string.captures_iter(text).any(|c| trimtest_core::glob::matches_segments(&c[1], &file));
        let globs = crate::util::re(&GLOB, r"glob\(([^)]*)\)").captures_iter(&self.build);
        self.build.contains("py_test")
            && globs
                .map(|c| c.get(1).map_or("", |m| m.as_str()).split_once("exclude").map_or_else(|| (c[1].to_string(), String::new()), |(a, b)| (a.to_string(), b.to_string())))
                .any(|(takes, leaves)| any(&takes) && !any(&leaves))
    }
}

/// Projects without any Python config file: the directories to run their tests from. `projects` are the directories
/// that do have a config; what is below one of them is that project's.
///
/// Only a file that uses unittest or imports pytest counts, since a name like `test_gpu.py` alone may be a script, and
/// a repository that never ran it as a test must not get a new, failing suite. Imports decide where the tests run from:
/// the directory that holds `tests` or `test`, or else the file's own, and above the package when that is one.
pub(crate) fn loose_projects(root: &Path, markers: &Markers, projects: &[String]) -> BTreeSet<String> {
    static USES: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let uses = crate::util::re(&USES, r"(?m)^\s*(?:import|from)\s+pytest\b|TestCase\b");
    let mut found = BTreeSet::new();
    for (dir, names) in markers {
        if projects.iter().any(|p| under_root(p, dir)) || dir.split('/').any(|c| NOT_OWN_TESTS.contains(&c)) {
            continue;
        }
        let bazel = Bazel::read(root, markers, dir);
        let is_test = |n: &String| {
            let named = n.ends_with(".py") && (n.starts_with("test_") || n.ends_with("_test.py"));
            named && {
                let src = crate::read(root, dir, n);
                uses.is_match(&src) && (src.contains("pytest") || src.contains("unittest") && !bazel.runs(n, &src))
            }
        };
        if !names.iter().any(is_test) {
            continue;
        }
        let parts: Vec<&str> = dir.split('/').collect();
        let mut from = match parts.iter().position(|c| matches!(*c, "tests" | "test")) {
            Some(at) => parts[..at].join("/"),
            None => dir.clone(),
        };
        while !from.is_empty() && markers.get(&from).is_some_and(|n| n.iter().any(|n| n == "__init__.py")) {
            from = parent(&from).to_string();
        }
        found.insert(from);
    }
    found
}

/// How the unittest files of a project without a config run: each by name, since `discover` leaves out files called
/// `a_test.py` and directories without an `__init__.py`.
#[derive(Clone, Debug, Default)]
pub struct Named {
    pub files: Vec<String>,
    /// Those of them that import the files beside them, and so run from their directory: it is not the project's own and
    /// has no `__init__.py`.
    pub from_their_directory: BTreeSet<String>,
}

/// The test files of a project without a config.
#[derive(Default)]
pub(crate) struct LooseFiles {
    pub named: Named,
    /// A file has test functions (`def test_a():`). unittest would load it and skip those, while pytest runs both.
    pub functions: bool,
    /// unittest files that pytest does not look for (`testfoo.py`).
    pub unusual: Vec<String>,
    /// Files whose tests, if they have any, come from somewhere else.
    pub unsure: BTreeSet<String>,
    /// Files that only run with Bazel.
    pub bazel: Vec<String>,
}

pub(crate) fn loose_files(root: &Path, dir: &str, markers: &Markers, nested: &[String]) -> LooseFiles {
    static FUNCTION: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static PLAIN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static METHOD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static INHERITS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static MAKES: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RELATIVE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let function = crate::util::re(&FUNCTION, r"(?m)^(?:async\s+)?def test_\w*\(");
    let plain = crate::util::re(&PLAIN, r"(?m)^(?:async\s+)?def test_\w*\(\s*\)");
    let method = crate::util::re(&METHOD, r"(?m)^\s+(?:async\s+)?def test\w*\(\s*self");
    // The tests may be in a base class from another file, or be made by `load_tests`.
    let inherits = crate::util::re(&INHERITS, r"(?m)^\s*class\s+\w+\s*\(\s*\w");
    let makes = crate::util::re(&MAKES, r"(?m)^def load_tests\b|\bload_tests\s*=|\bimport\b.*\bload_tests\b");
    let relative = crate::util::re(&RELATIVE, r"(?m)^\s*from\s+\.");
    let mut found = LooseFiles::default();
    for (d, names) in dirs_under(markers, dir) {
        if nested.iter().any(|n| under_root(n, d)) || d.split('/').any(|c| NOT_OWN_TESTS.contains(&c)) {
            continue;
        }
        let bazel = Bazel::read(root, markers, d);
        for n in names.iter().filter(|n| n.ends_with(".py") && (n.starts_with("test") || n.ends_with("_test.py"))) {
            let (src, rel) = (crate::read(root, d, n), join(d, n));
            if bazel.runs(n, &src) {
                found.bazel.push(rel);
                continue;
            }
            // A script that passes its own functions arguments is a test for neither.
            found.functions |= plain.is_match(&src) || (function.is_match(&src) && !src.contains("__main__"));
            let cases = src.contains("TestCase") || method.is_match(&src);
            // `discover` loads every `test*.py`. Others, such as `speed_test.py`, may be scripts with any class.
            let unsure = !cases && (makes.is_match(&src) || (n.starts_with("test") && inherits.is_match(&src)));
            if unsure {
                found.unsure.insert(rel.clone());
            }
            if cases || unsure {
                if !is_test_name(&rel, &[]) {
                    found.unusual.push(rel.clone());
                }
                // `discover` takes no name that is no identifier, and a relative import needs the package.
                let by_name = relative.is_match(&src) || !is_identifier(&n[..n.len() - 3]);
                if d != dir && !by_name && !names.iter().any(|n| n == "__init__.py") {
                    found.named.from_their_directory.insert(rel.clone());
                }
                found.named.files.push(rel);
            }
        }
    }
    found.named.files.sort();
    found.unusual.sort();
    found
}

/// Directories of projects that run Gherkin features with behave: those with `behave.ini`/`.behaverc`
/// or a `[behave]` section, and the parent of every `features/steps/` directory of Python files.
pub(crate) fn behave_dirs(root: &Path, markers: &Markers) -> Vec<String> {
    let mut out = Vec::new();
    for (dir, names) in markers {
        let sectioned = || {
            ["setup.cfg", "tox.ini", "pyproject.toml"].iter().filter(|n| names.iter().any(|x| x == *n)).any(|n| {
                let t = crate::read(root, dir, n);
                t.contains("[behave") || t.contains("[tool.behave")
            })
        };
        if names.iter().any(|n| n == "behave.ini" || n == ".behaverc") || sectioned() {
            out.push(dir.clone());
        }
        if names.iter().any(|f| f.ends_with(".py")) {
            if let Some(project) = (dir == "features/steps").then_some("").or_else(|| dir.strip_suffix("/features/steps")) {
                out.push(project.to_string());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Can `seg` be a segment of a dotted module name `python -m unittest` can import?
fn is_identifier(seg: &str) -> bool {
    let mut c = seg.chars();
    c.next().is_some_and(|f| f == '_' || f.is_alphabetic()) && c.all(|x| x == '_' || x.is_alphanumeric())
}

/// `tests/test_a.py` -> `tests.test_a`, or None when a segment is not an identifier (`test-a.py`).
fn dotted_module(rel: &str) -> Option<String> {
    let segs: Vec<&str> = rel.strip_suffix(".py")?.split('/').collect();
    segs.iter().all(|s| is_identifier(s)).then(|| segs.join("."))
}

/// A module name for a file whose path is not a valid identifier (`tests/test-b.py`, `3d/test_d.py`).
/// `unittest discover` silently skips such files (it only loads `[_a-z]\w*\.py`), but
/// `python -m unittest tests.test-b` imports the name as a string and runs it. A dot inside a directory
/// name would split into the wrong package, so those have no name.
fn loose_module(rel: &str) -> Option<String> {
    let segs: Vec<&str> = rel.strip_suffix(".py")?.split('/').collect();
    segs.iter().all(|s| !s.is_empty() && !s.contains('.') && !s.chars().any(char::is_whitespace)).then(|| segs.join("."))
}

/// `fnmatch` pattern that matches exactly this file name.
fn glob_escape(name: &str) -> String {
    name.chars().fold(String::new(), |mut a, c| {
        match c {
            '[' => a.push_str("[[]"),
            '*' => a.push_str("[*]"),
            '?' => a.push_str("[?]"),
            c => a.push(c),
        }
        a
    })
}

pub struct Python {
    pub runner: PyRunner,
    pub root: String,
    /// Runner prefix (`uv run`, `poetry run`); empty = system `python3 -m pytest`.
    pub prefix: Vec<String>,
    /// Extra repo-relative directories searched for imports (`import_roots` in trimtest.toml and
    /// `pythonpath` in the pytest config).
    pub extra_roots: Vec<String>,
    /// pytest runs doctests (`--doctest-modules`): modules containing `>>>` are test files.
    pub doctest: bool,
    /// The `python_files` pytest reads from its config (see `pytest_test_files`).
    pub test_files: PyTestFiles,
    /// Projects below this one that run their own tests, and files that only Bazel runs. Only set for a project without a
    /// config file.
    pub nested: Vec<String>,
    /// Test files that pytest only runs when it gets their names. Only set for a project without a config file.
    pub unusual: Vec<String>,
    /// Files that may turn out to have no tests (see [`LooseFiles`]).
    pub unsure: BTreeSet<String>,
    /// The unittest files of a project without a config file.
    pub named: Option<Named>,
}

/// What the pytest config says about which files are test modules (`python_files`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PyTestFiles {
    /// Globs from `python_files`; empty = pytest's default (`test_*.py`, `*_test.py`).
    pub globs: Vec<String>,
    /// Set when the config exists but `python_files` cannot be read: the suite then runs whole.
    pub unreadable: Option<String>,
}

/// pytest's `python_files` decides which files are tests. The globs are read as added to the defaults
/// (`test_*.py`, `*_test.py`), never instead of them: pytest collects a file named on its command line
/// whatever the patterns say, so a default-named file stays a test. Extra names only over-select.
fn is_test_name(rel: &str, globs: &[String]) -> bool {
    let n = file_name(rel);
    if !n.ends_with(".py") {
        return false;
    }
    if n.starts_with("test_") || n.ends_with("_test.py") {
        return true;
    }
    globs.iter().any(|g| trimtest_core::glob::matches(g, rel))
}

/// Read `python_files` from the pytest config that pytest would use for `dir`: the nearest directory
/// (`dir`, then each ancestor up to `root`) holding one of its config files, checked in pytest's order.
/// A config that cannot be read (computed, quoted, malformed, or a file this does not parse) is
/// `unreadable`, so the suite runs whole rather than missing a test file.
///
/// pytest picks its config from the common ancestor of the test arguments, so a test under `dir` can also
/// be run with a config in a directory below `dir` (`tests/pytest.ini` for `tests/check_a.py`). Any such
/// config that sets `python_files` (or cannot be read) makes the result unreadable: the suite then runs
/// whole rather than narrowing to the defaults.
pub(crate) fn pytest_test_files(root: &Path, dir: &str, markers: &Markers) -> PyTestFiles {
    let mut at = dir.to_string();
    let chosen = loop {
        if let Some(found) = pytest_config_in(root, &at) {
            break Some((at, found));
        }
        if at.is_empty() {
            break None;
        }
        at = parent(&at).to_string();
    };
    let used = chosen.as_ref().map(|(d, _)| d.clone());
    for (d, names) in markers.iter().filter(|(d, _)| under_root(dir, d) && Some(*d) != used.as_ref()) {
        if !names.iter().any(|n| PYTEST_CONFIG_NAMES.contains(&n.as_str())) {
            continue;
        }
        if let Some(other) = pytest_config_in(root, d) {
            if other.unreadable.is_some() || !other.globs.is_empty() {
                return unreadable(&format!("{d}/"), "a pytest config below the test directory may set python_files");
            }
        }
    }
    chosen.map(|(_, found)| found).unwrap_or_default()
}

/// The files `pytest_config_in` reads.
const PYTEST_CONFIG_NAMES: &[&str] = &["pytest.toml", ".pytest.toml", "pytest.ini", ".pytest.ini", "pyproject.toml", "tox.ini", "setup.cfg"];

fn file_at(root: &Path, dir: &str, name: &str) -> Option<String> {
    std::fs::read_to_string(root.join(join(dir, name))).ok()
}

fn unreadable(config: &str, why: &str) -> PyTestFiles {
    PyTestFiles { globs: vec![], unreadable: Some(format!("cannot read python_files in {config}: {why}")) }
}

/// The config pytest would use in `dir`, if there is one there.
fn pytest_config_in(root: &Path, dir: &str) -> Option<PyTestFiles> {
    // Not parsed here: a config that may set python_files, so the suite widens.
    for n in ["pytest.toml", ".pytest.toml"] {
        if file_at(root, dir, n).is_some() {
            return Some(unreadable(n, "this file is not read"));
        }
    }
    for n in ["pytest.ini", ".pytest.ini"] {
        if let Some(text) = file_at(root, dir, n) {
            return Some(from_ini(&text, "pytest", n));
        }
    }
    if let Some(text) = file_at(root, dir, "pyproject.toml") {
        if let Some(found) = from_pyproject(&text) {
            return Some(found);
        }
    }
    if let Some(text) = file_at(root, dir, "tox.ini").filter(|t| ini_has_section(t, "pytest")) {
        return Some(from_ini(&text, "pytest", "tox.ini"));
    }
    if let Some(text) = file_at(root, dir, "setup.cfg").filter(|t| ini_has_section(t, "tool:pytest")) {
        return Some(from_ini(&text, "tool:pytest", "setup.cfg"));
    }
    None
}

/// `[section]` header names of an ini-style file.
fn ini_has_section(text: &str, section: &str) -> bool {
    text.lines().any(|l| !l.starts_with(char::is_whitespace) && l.trim().strip_prefix('[').and_then(|x| x.strip_suffix(']')).map(str::trim) == Some(section))
}

/// The value of `key` in `[section]`, with its indented continuation lines joined. Err when it is set twice.
fn ini_value(text: &str, section: &str, key: &str) -> Result<Option<String>, &'static str> {
    let lines: Vec<&str> = text.lines().collect();
    let mut in_section = false;
    let mut found = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        let t = line.trim();
        if !line.starts_with(char::is_whitespace) && t.starts_with('[') {
            in_section = t.strip_prefix('[').and_then(|x| x.strip_suffix(']')).map(str::trim) == Some(section);
            continue;
        }
        if !in_section || line.starts_with(char::is_whitespace) || t.is_empty() || t.starts_with(['#', ';']) {
            continue;
        }
        let Some((k, v)) = t.split_once(['=', ':']) else { continue };
        if k.trim() != key {
            continue;
        }
        if found.is_some() {
            return Err("set twice");
        }
        let mut value = v.trim().to_string();
        while i < lines.len() && lines[i].starts_with(char::is_whitespace) && !lines[i].trim().is_empty() {
            value.push(' ');
            value.push_str(lines[i].trim());
            i += 1;
        }
        found = Some(value);
    }
    Ok(found)
}

fn from_ini(text: &str, section: &str, config: &str) -> PyTestFiles {
    match ini_value(text, section, "addopts") {
        Err(_) => return unreadable(config, "addopts is set twice"),
        Ok(Some(a)) if a.contains("python_files") || a.contains("override") => return unreadable(config, "addopts may set python_files"),
        Ok(_) => {}
    }
    match ini_value(text, section, "python_files") {
        Ok(None) => PyTestFiles::default(),
        Ok(Some(v)) => globs(v.split_whitespace().map(String::from).collect(), config),
        Err(why) => unreadable(config, why),
    }
}

/// `[tool.pytest.ini_options]` (or pytest's own `[tool.pytest]` table) in pyproject.toml. None when
/// pytest would not use this file.
fn from_pyproject(text: &str) -> Option<PyTestFiles> {
    let Ok(v) = toml::from_str::<toml::Value>(text) else {
        return text.contains("tool.pytest").then(|| unreadable("pyproject.toml", "it does not parse"));
    };
    let pytest = v.get("tool")?.get("pytest")?;
    let opts = pytest.get("ini_options").unwrap_or(pytest);
    if let Some(a) = opts.get("addopts") {
        if a.to_string().contains("python_files") || a.to_string().contains("override") {
            return Some(unreadable("pyproject.toml", "addopts may set python_files"));
        }
    }
    Some(match opts.get("python_files") {
        None => PyTestFiles::default(),
        Some(toml::Value::String(s)) => globs(s.split_whitespace().map(String::from).collect(), "pyproject.toml"),
        Some(toml::Value::Array(items)) => match items.iter().map(|i| i.as_str().map(String::from)).collect::<Option<Vec<String>>>() {
            Some(list) => globs(list, "pyproject.toml"),
            None => unreadable("pyproject.toml", "python_files is not a list of strings"),
        },
        Some(_) => unreadable("pyproject.toml", "python_files has an unexpected type"),
    })
}

/// Plain patterns only: an empty list, or one with interpolation or quoting, is not read.
fn globs(items: Vec<String>, config: &str) -> PyTestFiles {
    let plain = |g: &String| !g.is_empty() && !g.chars().any(|c| c.is_whitespace() || "%${}\"'".contains(c)) && trimtest_core::glob::validate(g).is_ok();
    if items.is_empty() || !items.iter().all(plain) {
        return unreadable(config, "it is empty, is not a valid glob, or uses interpolation or quoting");
    }
    PyTestFiles { globs: items, unreadable: None }
}

/// Does the source load a module or run code through an argument that is not a plain string literal?
/// `importlib.import_module(name)`, `__import__(f"pkg.{n}")`, `runpy.run_module(m)`, `exec(code)`,
/// `pkgutil.iter_modules()`... A literal argument is already traced by `python_imports`, so it does not count.
fn computed_load(src: &str) -> bool {
    static CALL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static LITERAL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let call = CALL.get_or_init(|| {
        regex::Regex::new(r"(?m)(?:\bimport_module|\b__import__|\brun_module|\brun_path|\bload_module|\bspec_from_file_location|(?:^|[^.\w])exec|\biter_modules|\bwalk_packages)\s*\(").unwrap()
    });
    // A single plain string, as the whole first argument: 'a.b', "a.b", r'a.b' (an f-string has `{`).
    let literal = LITERAL.get_or_init(|| regex::Regex::new(r#"^\s*[rbRB]?(?:'[^'\n{}\\]*'|"[^"\n{}\\]*")\s*[,)]"#).unwrap());
    call.find_iter(src).any(|m| {
        let name = m.as_str();
        // Walking packages loads by whatever it finds, with or without arguments.
        if name.contains("iter_modules") || name.contains("walk_packages") {
            return true;
        }
        !literal.is_match(&src[m.end()..])
    })
}

impl Python {
    fn is_test_file(&self, rel: &str) -> bool {
        if self.nested.iter().any(|d| under_root(d, rel)) {
            return false;
        }
        let n = file_name(rel);
        match self.runner {
            PyRunner::Pytest => is_test_name(rel, &self.test_files.globs) || self.unusual.iter().any(|f| f == rel),
            PyRunner::Unittest if self.named.is_some() => self.named.iter().any(|named| named.files.iter().any(|f| f == rel)),
            // `discover`'s default pattern.
            PyRunner::Unittest | PyRunner::Nose2 => n.ends_with(".py") && n.starts_with("test"),
            PyRunner::Behave => n.ends_with(".feature"),
        }
    }

    /// Does this source load modules by a name only known at run time (`discover`, `loadTestsFromName`,
    /// `import_module(var)`)? Its dependencies are then unknowable: it counts as depending on every file.
    fn loads_dynamically(&self, src: &str) -> bool {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| regex::Regex::new(r"\.discover\(|\bloadTestsFromNames?\(|\bimport_module\(|\b__import__\(").unwrap()).is_match(src)
    }

    /// Program words in front of `-m <module>`: the project's runner wrapper when there is one.
    fn python_m(&self) -> Vec<String> {
        if self.prefix.is_empty() {
            vec!["python3".into()]
        } else {
            self.prefix.iter().cloned().chain(["python".to_string()]).collect()
        }
    }

    /// The `-m <module> ...` argument lists that run `tests` (everything when `all` or empty) for the
    /// module-style runners; one entry per command. A test that cannot be named by a dotted module
    /// (`test-a.py`) runs through `discover` (unittest) or its whole directory (nose2): more, never fewer.
    fn module_invocations(&self, tests: &[String], all: bool) -> Vec<Vec<String>> {
        let s = |x: &[&str]| x.iter().map(|v| v.to_string()).collect::<Vec<String>>();
        let module = match self.runner {
            PyRunner::Unittest => "unittest",
            PyRunner::Nose2 => "nose2",
            PyRunner::Behave => "behave",
            PyRunner::Pytest => return Vec::new(),
        };
        if let Some(named) = self.named.as_ref().filter(|n| (all || tests.is_empty()) && !n.files.is_empty()) {
            return self.module_invocations(&named.files, false);
        }
        if all || tests.is_empty() {
            return vec![if self.runner == PyRunner::Unittest { s(&["-m", "unittest", "discover"]) } else { s(&["-m", module]) }];
        }
        let rels: Vec<&str> = tests.iter().map(|t| strip_root(&self.root, t)).collect();
        if self.runner == PyRunner::Behave {
            let mut a = s(&["-m", "behave"]);
            a.extend(rels.iter().map(|r| safe_arg(r)));
            return vec![a];
        }
        let mut dotted = s(&["-m", module]);
        let mut rest: Vec<Vec<String>> = Vec::new();
        for r in rels {
            let from_its_directory = self.named.as_ref().is_some_and(|n| n.from_their_directory.contains(&join(&self.root, r)));
            let named = match dotted_module(r) {
                _ if from_its_directory => None,
                None if self.runner == PyRunner::Unittest => loose_module(r),
                module => module,
            };
            // A module name that starts with a dash (`-x.py`) would be read as an option: discover it instead.
            if let Some(m) = named.filter(|m| !m.starts_with('-')) {
                dotted.push(m);
                continue;
            }
            let dir = match parent(r) {
                "" => ".",
                d => d,
            };
            let a = if self.runner == PyRunner::Unittest {
                vec!["-m".into(), "unittest".into(), "discover".into(), "-s".into(), safe_arg(dir), "-p".into(), safe_glob_arg(glob_escape(file_name(r)))]
            } else {
                s(&["-m", "nose2", "-s", &safe_arg(dir)])
            };
            if !rest.contains(&a) {
                rest.push(a);
            }
        }
        let mut out = Vec::new();
        if dotted.len() > 2 {
            out.push(dotted);
        }
        out.extend(rest);
        out
    }

    /// Directories searched for absolute imports: the project root, `src/`, `lib/`, configured extra
    /// roots, and every ancestor directory of the importer with its `src/` and `lib/` (pytest's
    /// rootdir and conftest conventions put test directories on `sys.path`).
    fn search_roots(&self, from: &str) -> Vec<String> {
        let mut roots = vec![self.root.clone(), join(&self.root, "src"), join(&self.root, "lib")];
        roots.extend(self.extra_roots.iter().cloned());
        let mut dir = parent(from).to_string();
        loop {
            if under_root(&self.root, &dir) {
                roots.push(dir.clone());
                roots.push(join(&dir, "src"));
                roots.push(join(&dir, "lib"));
            }
            if dir.is_empty() || dir == self.root {
                break;
            }
            dir = parent(&dir).to_string();
        }
        roots.sort();
        roots.dedup();
        roots
    }

    /// Files a dotted module name (or a string that may name one) resolves to: the longest prefix
    /// that is a file, since a dotted string may name a module or an attribute of one.
    fn string_module(&self, from: &str, m: &str, idx: &Index) -> Vec<String> {
        let segs: Vec<&str> = m.split('.').collect();
        let roots = self.search_roots(from);
        for k in (1..=segs.len()).rev() {
            let prefix = segs[..k].join(".");
            let mut found = Vec::new();
            for r in &roots {
                Self::module_candidates(r, &prefix, idx, &mut found);
            }
            if !found.is_empty() {
                return found;
            }
        }
        Vec::new()
    }

    /// The program that starts the runner (`uv` in `C:\tools\uv.exe run`).
    fn runner_stem(&self) -> Option<&str> {
        Path::new(self.prefix.first()?).file_stem().and_then(|s| s.to_str())
    }

    /// Does the runner prefix start a project environment manager (`uv run`, `poetry run`, ...)?
    /// Only those put the environment in the project rather than somewhere global.
    fn uses_project_runner(&self) -> bool {
        matches!((self.runner_stem(), self.prefix.last().map(String::as_str)), (Some("uv" | "poetry"), Some("run")))
    }

    /// The interpreter of the project's environment, when it can be named. `uv run` and an
    /// in-project `poetry run` use `<project>/.venv`, so this is the same interpreter without the
    /// wrapper: `select` checks the coverage version through it, and skipping the `uv run` spawn
    /// keeps that check cheap. It also avoids a `uv run` re-sync, which drops packages the runner
    /// does not know about (coverage among them).
    fn venv_python(&self, abs_root: &Path) -> Option<String> {
        self.venv_python_with(abs_root, &|key| std::env::var(key).ok())
    }

    /// `venv_python` with the environment passed in, so the uv-only rule can be tested without
    /// mutating the process environment that the parallel tests share.
    fn venv_python_with(&self, abs_root: &Path, var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        if !self.uses_project_runner() {
            return None;
        }
        // `UV_PROJECT_ENVIRONMENT` is uv's override, so only uv answers to it; poetry has its own
        // location (and without `virtualenvs.in-project` it is not in the project at all).
        let project_env = if self.runner_stem() == Some("uv") { var(UV_PROJECT_ENVIRONMENT) } else { None };
        project_env_interpreter(&abs_root.join(&self.root), project_env.as_deref())
    }

    /// The interpreter that owns the project's environment: the project venv when there is one,
    /// else the runner prefix plus `python` for `uv run`/`poetry run`, and a bare `python3`
    /// otherwise. The recorded tier has to measure with the same interpreter the runner uses. On
    /// Windows a venv has `python.exe` but no `python3.exe`, so the `python3` fallback resolved
    /// *outside* the environment: coverage was not installed there, every measurement failed, and
    /// the recording came out empty.
    fn interpreter(&self, abs_root: &Path) -> Vec<String> {
        if let Some(py) = self.venv_python(abs_root) {
            return vec![py];
        }
        if self.prefix.is_empty() {
            vec!["python3".to_string()]
        } else {
            self.prefix.iter().cloned().chain(std::iter::once("python".to_string())).collect()
        }
    }

    fn module_candidates(base: &str, module: &str, idx: &Index, out: &mut Vec<String>) -> bool {
        let m = module.replace('.', "/");
        let mut found = false;
        for cand in [join(base, &format!("{m}.py")), join(base, &format!("{m}/__init__.py"))] {
            if let Some(c) = normalize(&cand) {
                if idx.has(&c) {
                    out.push(c);
                    found = true;
                }
            }
        }
        if found {
            // Importing a.b.c also executes the __init__.py of every parent package.
            let mut path = String::new();
            for seg in module.split('.').filter(|s| !s.is_empty()) {
                path = if path.is_empty() { seg.to_string() } else { format!("{path}/{seg}") };
                let init = join(base, &format!("{path}/__init__.py"));
                if let Some(c) = normalize(&init) {
                    if idx.has(&c) {
                        out.push(c);
                    }
                }
            }
        }
        found
    }
}

impl Adapter for Python {
    fn name(&self) -> String {
        let kind = match self.runner {
            PyRunner::Pytest => "pytest",
            PyRunner::Unittest => "unittest",
            PyRunner::Nose2 => "nose2",
            PyRunner::Behave => "behave",
        };
        if self.root.is_empty() {
            kind.into()
        } else {
            format!("{kind}@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        (ext(rel) == "py" || (self.runner == PyRunner::Behave && ext(rel) == "feature")) && under_root(&self.root, rel)
    }
    fn discovery_key(&self) -> String {
        // The pytest config decides which files are tests, so it decides every extraction.
        if self.named.is_some() || !self.unusual.is_empty() || !self.nested.is_empty() {
            format!("{:?}{:?}{:?}{:?}", self.named, self.unusual, self.unsure, self.nested)
        } else if self.test_files.globs.is_empty() && self.test_files.unreadable.is_none() {
            String::new()
        } else {
            format!("{:?}", self.test_files)
        }
    }
    fn run_all_reason(&self, _total_tests: usize) -> Option<String> {
        if matches!(self.runner, PyRunner::Pytest) {
            self.test_files.unreadable.clone()
        } else {
            None
        }
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        // A feature file is the test itself: every character of it can change what runs.
        if ext(rel) == "feature" {
            return hash_str(src);
        }
        match token_stream(Lang::Python, src) {
            Some(t) => hash_str(&t),
            None => hash_str(src),
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        if ext(rel) == "feature" {
            // behave loads `<features dir>/environment.py` and every module in `<features dir>/steps/` for
            // each feature: depend on those for every ancestor directory that could be the features dir.
            let mut imports = Vec::new();
            let mut dir = parent(rel).to_string();
            while under_root(&self.root, &dir) {
                imports.push(format!("feat:{dir}"));
                if dir.is_empty() || dir == self.root {
                    break;
                }
                dir = parent(&dir).to_string();
            }
            return Extracted { imports, provides: vec![], is_test: true, reads: vec![] };
        }
        let is_test = self.is_test_file(rel) || (self.doctest && src.contains(">>>"));
        let mut imports = python_imports(src);
        if matches!(self.runner, PyRunner::Unittest | PyRunner::Nose2) && self.loads_dynamically(src) {
            imports.push("all:".to_string());
        }
        // A test that imports by a name only known at run time may use any project file. The extractor also emits
        // ANY_SPEC once it passes its literal-string cap, which is just as unresolvable, so that counts too.
        let wildcard = imports.iter().any(|s| s == trimtest_core::adapter::ANY_SPEC);
        // A wildcard from any file adds `all:`; a computed load only marks a test file (the test-only rule).
        if wildcard || (is_test && computed_load(src)) {
            if !wildcard {
                imports.push(trimtest_core::adapter::ANY_SPEC.to_string());
            }
            // `ANY_SPEC` skips test-classified files; `all:` keeps Python files that configuration marks as tests.
            if !imports.iter().any(|s| s == "all:") {
                imports.push("all:".to_string());
            }
        }
        Extracted { imports, provides: vec![], is_test, reads: vec![] }
    }
    fn units(&self, rel: &str, src: &str) -> Option<Vec<Unit>> {
        if ext(rel) != "py" {
            return None;
        }
        Some(python_units(src)?.into_iter().map(crate::util::raw_unit).collect())
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
        if spec == "all:" {
            out.extend(idx.files.iter().filter(|f| ext(f) == "py").cloned());
        } else if let Some(dir) = spec.strip_prefix("feat:") {
            out.extend(idx.under(&join(dir, "steps")).into_iter().filter(|f| ext(f) == "py"));
            let env = join(dir, "environment.py");
            if idx.has(&env) {
                out.push(env);
            }
        } else if let Some(m) = spec.strip_prefix("abs:") {
            if m.is_empty() {
                return out;
            }
            for r in self.search_roots(from) {
                Self::module_candidates(&r, m, idx, &mut out);
            }
        } else if let Some(m) = spec.strip_prefix("str:") {
            out.extend(self.string_module(from, m, idx));
        } else if let Some(m) = spec.strip_prefix("load:") {
            // A module named by a literal in `import_module` / `__import__`. When no project file
            // matches, the name may still reach one by a path the graph cannot see: every Python file
            // is a dependency then (the same widening as `all:`).
            let found = self.string_module(from, m, idx);
            if found.is_empty() {
                out.extend(idx.files.iter().filter(|f| ext(f) == "py").cloned());
            } else {
                out.extend(found);
            }
        } else if let Some(rest) = spec.strip_prefix("rel:") {
            let (dots, m) = rest.split_once(':').unwrap_or(("1", ""));
            let n: usize = dots.parse().unwrap_or(1);
            let mut base = parent(from).to_string();
            for _ in 1..n {
                base = parent(&base).to_string();
            }
            if m.is_empty() {
                let init = join(&base, "__init__.py");
                if idx.has(&init) {
                    out.push(init);
                }
            } else {
                Self::module_candidates(&base, m, idx, &mut out);
            }
        }
        out.sort();
        out.dedup();
        out
    }
    fn path_dependencies(&self, repo: &Path) -> Vec<String> {
        pathdeps::closure([self.root.clone()], |d| pathdeps::python(repo, d))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let extra: &[&str] = match self.runner {
            PyRunner::Behave => &["behave.ini", ".behaverc"],
            PyRunner::Nose2 => &["unittest.cfg", "nose2.cfg"],
            _ => &[],
        };
        [
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "tox.ini",
            "pytest.ini",
            ".pytest.ini",
            "pytest.toml",
            ".pytest.toml",
            "noxfile.py",
            "requirements*.txt",
            "*.lock",
            "Pipfile",
            ".python-version",
            "constraints*.txt",
            "poetry.lock",
            "uv.lock",
        ]
        .iter()
        .chain(extra)
        .map(|s| s.to_string())
        .collect()
    }
    fn scope_dir(&self, rel: &str) -> Option<String> {
        // Every runner imports a test through its packages, so a package `__init__.py` runs for every test below
        // it. pytest's package mode does too, but its recordings may not show it (`--import-mode=importlib`
        // skips the package import), so the package's tests widen rather than trust the recordings.
        let init = file_name(rel) == "__init__.py";
        (file_name(rel) == "conftest.py" || init).then(|| parent(rel).to_string())
    }
    /// A helper that looks like a test file may be run alone. pytest exits with 5 when it finds no test there, and so does
    /// unittest from Python 3.12 on. Only for files of which that can be true: others lost their tests.
    fn tolerates_exit(&self, argv: &[String], code: i32, _output_tail: &str) -> bool {
        if code != 5 || self.unsure.is_empty() {
            return false;
        }
        let one = |f: &String| self.run_commands(std::slice::from_ref(f), false).remove(0).argv;
        let allowed: Vec<Vec<String>> = self.unsure.iter().map(one).collect();
        let front = self.run_commands(&[], false).first().map_or(0, |c| c.argv.iter().position(|a| a == "unittest" || a == "pytest").map_or(0, |i| i + 1));
        allowed.iter().any(|a| a == argv) || argv.len() > front && argv.iter().skip(front).all(|name| allowed.iter().any(|a| a.len() == front + 1 && a.last() == Some(name)))
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        if self.runner != PyRunner::Pytest {
            return self.module_invocations(tests, all).into_iter().map(|inv| Command { cwd: self.root.clone(), argv: self.python_m().into_iter().chain(inv).collect() }).collect();
        }
        let mut argv: Vec<String> = if self.prefix.is_empty() {
            ["python3", "-m", "pytest"].iter().map(|s| s.to_string()).collect()
        } else {
            self.prefix.iter().cloned().chain(std::iter::once("pytest".to_string())).collect()
        };
        if !all {
            argv.extend(tests.iter().map(|t| safe_arg(strip_root(&self.root, t))));
        } else {
            argv.extend(self.nested.iter().map(|d| format!("--ignore={}", strip_root(&self.root, d))));
            if !self.unusual.is_empty() {
                // Named beside the directory that holds them, they would replace it or run twice, by the version of pytest.
                let own = self.unusual.iter().map(|f| glob_escape(strip_root(&self.root, f))).map(|f| if f.contains([' ', '\'']) { format!("\"{f}\"") } else { f });
                let names: Vec<String> = ["test_*.py", "*_test.py"].iter().map(|s| s.to_string()).chain(own).collect();
                argv.extend(["-o".to_string(), format!("python_files={}", names.join(" "))]);
            }
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn runnable_source(&self, src: &str) -> String {
        trimtest_graph::python_without_prose(src)
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        crate::util::re(&RE, r"\bsubprocess\b|\bos\.(?:system|popen|exec\w*|spawn\w*|fork|forkpty)\(|\bmultiprocessing\b|\bpexpect\b|\basyncio\.create_subprocess_\w+|\bcreate_subprocess_(?:exec|shell)\b|\bProcessPoolExecutor\b|\bimport\s+pty\b|\bpty\.(?:spawn|fork)\b|\bconcurrent\.futures\b.*Process").is_match(src)
    }
    fn records_test_file(&self) -> bool {
        // coverage.py measures Python only: a feature file is never in the data.
        self.runner != PyRunner::Behave
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        let mut cov = self.interpreter(abs_root);
        cov.extend(["-m", "coverage", "--version"].map(String::from));
        let mut py = self.interpreter(abs_root);
        py.push("--version".into());
        let cov_args: Vec<&str> = cov.iter().map(String::as_str).collect();
        let py_args: Vec<&str> = py.iter().map(String::as_str).collect();
        format!("{}; {}", crate::util::tool_output(&cov_args, &abs_root.join(&self.root)), crate::util::tool_output(&py_args, abs_root))
    }
    fn measures_side_by_side(&self) -> bool {
        self.runner == PyRunner::Pytest
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let proj = abs_root.join(&self.root);
        let data = scratch.join("cov.data");
        let json = scratch.join("cov.json");
        let cmd = |argv: Vec<String>| Command { cwd: self.root.clone(), argv };
        let s = |x: &str| x.to_string();
        // coverage.py ignores --include when the project's config sets `source`, which would limit the
        // recording to that package. Measure with a minimal config of our own in that case.
        let rcfile = coverage_rcfile(&proj, scratch);
        let mut argv = self.interpreter(abs_root);
        argv.extend([s("-m"), s("coverage"), s("run")]);
        if let Some(rc) = &rcfile {
            argv.push(format!("--rcfile={}", rc.display()));
        }
        argv.extend([format!("--data-file={}", data.display()), format!("--include={}/*", proj.display()), s("--omit=*/site-packages/*,*/.venv/*,*/venv/*")]);
        if self.runner == PyRunner::Pytest {
            // `-p no:xdist` would make a project's own `-n auto` (in addopts) an unrecognised argument, so a project
            // that sets workers overrides the count with `-n 0` instead.
            let workers = if addopts_set_workers(&proj) { [s("-n"), s("0")] } else { [s("-p"), s("no:xdist")] };
            argv.extend([s("-m"), s("pytest")]);
            argv.extend(workers);
            argv.push(safe_arg(strip_root(&self.root, test)));
        } else {
            // `coverage run -m unittest tests.test_a` (or nose2 / behave): the same invocation the runner uses.
            argv.extend(self.module_invocations(&[test.to_string()], false).remove(0));
        }
        let run = cmd(argv);
        let mut rep = self.interpreter(abs_root);
        rep.extend([s("-m"), s("coverage"), s("json")]);
        if let Some(rc) = &rcfile {
            rep.push(format!("--rcfile={}", rc.display()));
        }
        rep.extend([format!("--data-file={}", data.display()), s("-o"), json.display().to_string()]);
        let report = cmd(rep);
        let root = abs_root.to_path_buf();
        Some(CoverageRun {
            before: Box::new(|| {}),
            steps: vec![(run, vec![]), (report, vec![])],
            parse: Box::new(move || {
                let text = std::fs::read_to_string(&json)?;
                let mut cov = Covered::default();
                for (f, lines) in crate::cov::coveragepy_lines(&text)? {
                    if let Some(rel) = crate::cov::to_repo_rel(&root, &proj, &f) {
                        cov.files.insert(rel.clone());
                        cov.lines.insert(rel, lines);
                    }
                }
                Ok(cov)
            }),
        })
    }
}

/// uv's override for where the project environment lives (relative to the project root or
/// absolute). It outranks `.venv`, so the recorded tier has to read it before assuming `.venv`: a
/// project carrying a stale `.venv` next to a configured environment would otherwise be measured in
/// the wrong interpreter.
const UV_PROJECT_ENVIRONMENT: &str = "UV_PROJECT_ENVIRONMENT";

/// Interpreter of a virtualenv directory, by the layout of this platform.
fn interpreter_in(env: &Path) -> Option<String> {
    let dir = if cfg!(windows) { "Scripts" } else { "bin" };
    let names: &[&str] = if cfg!(windows) { &["python.exe"] } else { &["python", "python3"] };
    names.iter().map(|n| env.join(dir).join(n)).find(|p| p.is_file()).map(|p| p.display().to_string())
}

/// The project's interpreter: the configured `UV_PROJECT_ENVIRONMENT` when there is one, else
/// `<project>/.venv`. A configured environment that has no interpreter yields `None` — the runner
/// decides then, and a stale `.venv` is never used in its place.
fn project_env_interpreter(proj: &Path, project_env: Option<&str>) -> Option<String> {
    let env = match project_env.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => {
            let p = Path::new(v);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                // Join by component: the variable may be written either way on either platform
                // (`envs/ci`), and the interpreter path must come out in the native form.
                v.split(['/', '\\']).filter(|s| !s.is_empty() && *s != ".").fold(proj.to_path_buf(), |acc, s| acc.join(s))
            }
        }
        None => proj.join(".venv"),
    };
    interpreter_in(&env)
}

/// When the project's coverage config sets `source`/`source_pkgs`, return a minimal replacement
/// config (keeping only `concurrency`) written under `scratch`; `--include` is ignored otherwise.
/// Does the project's pytest config put worker processes in `addopts` (`-n auto`, `--numprocesses`)?
fn addopts_set_workers(proj: &Path) -> bool {
    // The `addopts` value: its line plus any indented continuation lines.
    static ADDOPTS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static WORKERS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let addopts = ADDOPTS.get_or_init(|| regex::Regex::new(r"(?m)^\s*addopts\s*=([^\n]*(?:\n[ \t]+[^\n]*)*)").unwrap());
    let workers = WORKERS.get_or_init(|| regex::Regex::new(r#"(?:^|[\s"'])(?:-n|--numprocesses)(?:[\s="']|$)"#).unwrap());
    ["pytest.ini", ".pytest.ini", "pytest.toml", ".pytest.toml", "pyproject.toml", "tox.ini", "setup.cfg"]
        .iter()
        .filter_map(|n| std::fs::read_to_string(proj.join(n)).ok())
        .any(|text| addopts.captures_iter(&text).any(|c| workers.is_match(&c[1])))
}

fn coverage_rcfile(proj: &Path, scratch: &Path) -> Option<std::path::PathBuf> {
    let source = regex::Regex::new(r"(?m)^\s*source(?:_pkgs|_dirs)?\s*=").unwrap();
    let conc = regex::Regex::new(r"(?m)^\s*concurrency\s*=\s*(.+)$").unwrap();
    let mut found = false;
    let mut concurrency = None;
    for name in [".coveragerc", "setup.cfg", "tox.ini", "pyproject.toml"] {
        let Ok(t) = std::fs::read_to_string(proj.join(name)) else { continue };
        if name == "pyproject.toml" && !t.contains("tool.coverage") {
            continue;
        }
        if source.is_match(&t) {
            found = true;
        }
        if concurrency.is_none() {
            concurrency = conc.captures(&t).map(|c| c[1].trim().trim_matches(|x| x == '[' || x == ']' || x == '"' || x == '\'').replace(['"', '\''], ""));
        }
    }
    if !found {
        return None;
    }
    let rc = scratch.join("coveragerc");
    let mut body = String::from("[run]\n");
    if let Some(c) = concurrency {
        body.push_str(&format!("concurrency = {c}\n"));
    }
    std::fs::write(&rc, body).ok()?;
    Some(rc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps_in(prefix: &[&str], repo: &Path) -> Vec<Vec<String>> {
        let scratch = tempfile::tempdir().unwrap();
        let py = Python {
            runner: PyRunner::Pytest,
            root: String::new(),
            prefix: prefix.iter().map(|s| s.to_string()).collect(),
            extra_roots: vec![],
            doctest: false,
            test_files: Default::default(),
            nested: vec![],
            unusual: vec![],
            unsure: Default::default(),
            named: None,
        };
        let run = py.coverage("tests/test_a.py", repo, scratch.path()).expect("a coverage run");
        run.steps.into_iter().map(|(c, _)| c.argv).collect()
    }

    fn steps(prefix: &[&str]) -> Vec<Vec<String>> {
        let repo = tempfile::tempdir().unwrap();
        steps_in(prefix, repo.path())
    }

    #[test]
    fn the_recorded_tier_measures_in_the_projects_environment() {
        let st = steps(&["uv", "run"]);
        assert_eq!(st[0][..5], ["uv", "run", "python", "-m", "coverage"], "{:?}", st[0]);
        assert_eq!(st[1][..5], ["uv", "run", "python", "-m", "coverage"], "{:?}", st[1]);

        let st = steps(&[]);
        assert_eq!(st[0][..3], ["python3", "-m", "coverage"], "{:?}", st[0]);
    }

    #[test]
    fn a_project_venv_is_called_directly_instead_of_through_the_runner() {
        let repo = tempfile::tempdir().unwrap();
        let venv = repo.path().join(".venv");
        let exe = if cfg!(windows) { venv.join("Scripts").join("python.exe") } else { venv.join("bin").join("python") };
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        let py = exe.display().to_string();

        // Two fewer interpreter spawns per selection: neither step goes through `uv run`.
        let st = steps_in(&["uv", "run"], repo.path());
        assert_eq!(st[0][..3], [py.as_str(), "-m", "coverage"], "{:?}", st[0]);
        assert_eq!(st[1][..3], [py.as_str(), "-m", "coverage"], "{:?}", st[1]);

        // A prefix that is not a project runner still needs its wrapper: `.venv` is not ours.
        let st = steps_in(&["poetry", "run"], repo.path());
        assert_eq!(st[0][..3], [py.as_str(), "-m", "coverage"], "{:?}", st[0]);
        let st = steps_in(&["sandbox", "run"], repo.path());
        assert_eq!(st[0][..3], ["sandbox", "run", "python"], "{:?}", st[0]);
    }

    /// Create `<env>/bin/python` (or `Scripts/python.exe`) and return it.
    fn venv_at(env: &Path) -> std::path::PathBuf {
        let exe = if cfg!(windows) { env.join("Scripts").join("python.exe") } else { env.join("bin").join("python") };
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        exe
    }

    #[test]
    fn uv_project_environment_outranks_a_stale_dot_venv() {
        let repo = tempfile::tempdir().unwrap();
        let stale = venv_at(&repo.path().join(".venv"));
        let ci = repo.path().join("envs").join("ci");
        let configured = venv_at(&ci);

        // Relative, as uv resolves it against the project root.
        let got = project_env_interpreter(repo.path(), Some("envs/ci")).expect("the configured env");
        assert_eq!(got, configured.display().to_string());
        assert_ne!(got, stale.display().to_string());

        // Absolute, as a CI job usually sets it.
        let got = project_env_interpreter(repo.path(), Some(&ci.display().to_string())).expect("the configured env");
        assert_eq!(got, configured.display().to_string());

        // Unset (or blank) falls back to the project's own environment.
        assert_eq!(project_env_interpreter(repo.path(), None), Some(stale.display().to_string()));
        assert_eq!(project_env_interpreter(repo.path(), Some("  ")), Some(stale.display().to_string()));
    }

    #[test]
    fn a_configured_environment_without_an_interpreter_is_not_replaced_by_dot_venv() {
        let repo = tempfile::tempdir().unwrap();
        venv_at(&repo.path().join(".venv"));
        std::fs::create_dir_all(repo.path().join("empty")).unwrap();
        assert_eq!(project_env_interpreter(repo.path(), Some("empty")), None);
        assert_eq!(project_env_interpreter(repo.path(), Some("does-not-exist")), None);
    }

    #[test]
    fn poetry_run_ignores_uv_project_environment() {
        let repo = tempfile::tempdir().unwrap();
        let stale = venv_at(&repo.path().join(".venv"));
        let configured = venv_at(&repo.path().join("envs").join("ci"));
        let var = |k: &str| (k == UV_PROJECT_ENVIRONMENT).then(|| "envs/ci".to_string());
        let py = |prefix: &[&str]| Python {
            runner: PyRunner::Pytest,
            root: String::new(),
            prefix: prefix.iter().map(|s| s.to_string()).collect(),
            extra_roots: vec![],
            doctest: false,
            test_files: Default::default(),
            nested: vec![],
            unusual: vec![],
            unsure: Default::default(),
            named: None,
        };

        // uv answers to the variable ...
        assert_eq!(py(&["uv", "run"]).venv_python_with(repo.path(), &var), Some(configured.display().to_string()));
        // ... poetry does not: `poetry run` uses the project's `.venv`, so that is the environment
        // the recorded tier has to measure in.
        assert_eq!(py(&["poetry", "run"]).venv_python_with(repo.path(), &var), Some(stale.display().to_string()));

        // With no `.venv` the poetry branch names no interpreter at all and leaves it to the
        // runner; the uv variable is not a location poetry would ever use.
        let bare = tempfile::tempdir().unwrap();
        venv_at(&bare.path().join("envs").join("ci"));
        assert_eq!(py(&["poetry", "run"]).venv_python_with(bare.path(), &var), None);
    }

    #[test]
    fn the_runner_program_is_recognised_by_its_name() {
        let py = |prefix: &[&str]| Python {
            runner: PyRunner::Pytest,
            root: String::new(),
            prefix: prefix.iter().map(|s| s.to_string()).collect(),
            extra_roots: vec![],
            doctest: false,
            test_files: Default::default(),
            nested: vec![],
            unusual: vec![],
            unsure: Default::default(),
            named: None,
        };
        assert_eq!(py(&["uv", "run"]).runner_stem(), Some("uv"));
        assert_eq!(py(&["poetry", "run"]).runner_stem(), Some("poetry"));
        assert_eq!(py(&["sandbox", "run"]).runner_stem(), Some("sandbox"));
        assert_eq!(py(&[]).runner_stem(), None);
        // `uv` behind a full path is still uv, so it still answers to its environment override.
        #[cfg(windows)]
        assert_eq!(py(&[r"C:\tools\uv.exe", "run"]).runner_stem(), Some("uv"));
    }

    // ---- unittest / nose2 / behave ----------------------------------------------------------

    fn write_all(dir: &Path, files: &[(&str, &str)]) {
        for (rel, text) in files {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
    }

    /// Names of the adapters `detect` builds for a repo made of `files`.
    fn detected(files: &[(&str, &str)]) -> Vec<String> {
        let repo = tempfile::tempdir().unwrap();
        write_all(repo.path(), files);
        crate::detect(repo.path(), &trimtest_core::config::Config::default()).iter().map(|a| a.name()).collect()
    }

    const RULE: &str = "py_test(name = \"a_test\", srcs = [\"a_test.py\"])";
    const UNITTEST_FILE: &str = "import unittest\n\nclass T(unittest.TestCase):\n    def test_a(self):\n        self.assertTrue(True)\n";

    fn with_runner(runner: PyRunner) -> Python {
        Python {
            runner,
            root: String::new(),
            prefix: vec![],
            extra_roots: vec![],
            doctest: false,
            test_files: Default::default(),
            nested: vec![],
            unusual: vec![],
            unsure: Default::default(),
            named: None,
        }
    }

    fn argvs(py: &Python, tests: &[&str]) -> Vec<Vec<String>> {
        let tests: Vec<String> = tests.iter().map(|t| t.to_string()).collect();
        py.run_commands(&tests, false).into_iter().map(|c| c.argv).collect()
    }

    fn strs(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn unittest_detected_when_nothing_says_pytest() {
        let names = detected(&[("pyproject.toml", "[project]\nname = \"x\"\n"), ("tests/test_a.py", UNITTEST_FILE)]);
        assert_eq!(names, ["unittest"]);
    }

    #[test]
    fn tests_without_any_config_file_are_found() {
        let pytest = "import pytest\n\ndef test_a():\n    assert True\n";
        assert_eq!(detected(&[("scripts/tests/test_a.py", UNITTEST_FILE), ("scripts/validate/links.py", "")]), ["unittest@scripts"]);
        assert_eq!(detected(&[(".github/workflows/check/tests/test_a.py", pytest), (".github/workflows/check/check.py", "")]), ["pytest@.github/workflows/check"]);
        assert_eq!(detected(&[("tests/unit/tests/test_a.py", pytest)]), ["pytest"], "the outermost tests directory counts");
        assert_eq!(detected(&[("lessons/code/test_a.py", UNITTEST_FILE)]), ["unittest@lessons/code"]);
        // Inside a package the imports start above it.
        assert_eq!(detected(&[("app/pkg/__init__.py", ""), ("app/pkg/test_a.py", pytest)]), ["pytest@app"]);
        // Same-named files in two directories cannot be collected together, so each directory is its own project.
        assert_eq!(detected(&[("a/test_x.py", pytest), ("b/test_x.py", UNITTEST_FILE)]), ["pytest@a", "unittest@b"]);
    }

    #[test]
    fn a_loose_project_leaves_the_tests_of_projects_below_it_alone() {
        let pytest = "import pytest\n\ndef test_a():\n    assert True\n";
        let repo = tempfile::tempdir().unwrap();
        write_all(repo.path(), &[("tests/test_a.py", pytest), ("sub/tests/test_b.py", pytest), ("svc/pyproject.toml", "[project]\nname = \"svc\"\n"), ("svc/tests/test_c.py", pytest)]);
        let all = crate::detect(repo.path(), &trimtest_core::config::Config::default());
        assert_eq!(all.iter().map(|a| a.name()).collect::<Vec<_>>(), ["pytest", "pytest@sub", "pytest@svc"]);
        let outer = &all[0];
        assert!(outer.extract("tests/test_a.py", pytest).is_test);
        assert!(!outer.extract("sub/tests/test_b.py", pytest).is_test && !outer.extract("svc/tests/test_c.py", pytest).is_test);
        assert!(outer.owns("sub/helper.py"), "still a file that a test here can import");
        assert_eq!(outer.run_commands(&[], true)[0].argv, strs(&["python3", "-m", "pytest", "--ignore=sub", "--ignore=svc"]));
    }

    #[test]
    fn unittest_files_that_discover_does_not_look_for_run_by_name() {
        let case = "import unittest\n\nclass T(unittest.IsolatedAsyncioTestCase):\n    pass\n";
        let run = |files: &[(&str, &str)]| {
            let repo = tempfile::tempdir().unwrap();
            write_all(repo.path(), files);
            let all = crate::detect(repo.path(), &trimtest_core::config::Config::default());
            assert_eq!(all.len(), 1);
            let tests: Vec<String> = files.iter().filter(|(f, t)| all[0].extract(f, t).is_test).map(|(f, _)| f.to_string()).collect();
            (tests, all[0].run_commands(&[], true).into_iter().map(|c| c.argv[3..].join(" ")).collect::<Vec<_>>())
        };
        let only = run(&[("native/bus_test.py", case), ("native/key_test.py", case), ("native/speed_test.py", "print(1)\n")]);
        assert_eq!(only, (strs(&["native/bus_test.py", "native/key_test.py"]), strs(&["bus_test key_test"])), "`discover` finds nothing here, and would fail");
        let both = run(&[("native/bus_test.py", case), ("native/test_key.py", case)]);
        assert_eq!(both, (strs(&["native/bus_test.py", "native/test_key.py"]), strs(&["bus_test test_key"])));
    }

    #[test]
    fn a_loose_project_with_test_functions_runs_them_with_pytest() {
        let functions = "import sys\n\ndef test_a():\n    assert sys\n";
        assert_eq!(detected(&[("logo/tests/test_a.py", UNITTEST_FILE), ("logo/tests/test_b.py", functions)]), ["pytest@logo"]);
        assert_eq!(detected(&[("logo/tests/test_a.py", &format!("{UNITTEST_FILE}\n{functions}"))]), ["pytest@logo"], "both in one file");
        let script = "import sys\n\ndef test_zip(path):\n    assert path\n\nif __name__ == '__main__':\n    test_zip(sys.argv[1])\n";
        assert_eq!(detected(&[("logo/tests/test_a.py", UNITTEST_FILE), ("logo/tests/test_b.py", script)]), ["unittest@logo"], "pytest has no `path` to give it");
    }

    #[test]
    fn tests_of_a_bazel_package_are_not_a_loose_project() {
        assert!(detected(&[("WORKSPACE", ""), ("pkg/BUILD", RULE), ("pkg/a_test.py", UNITTEST_FILE)]).iter().all(|n| n == "bazel"));
        assert!(detected(&[("WORKSPACE", ""), ("pkg/BUILD", "py_test(srcs = glob([\"*.py\"]))"), ("pkg/a_test.py", UNITTEST_FILE)]).iter().all(|n| n == "bazel"));
        assert_eq!(detected(&[("MODULE.bazel", ""), ("pkg/BUILD.bazel", "exports_files([\"lint.bzl\"])"), ("pkg/a_test.py", UNITTEST_FILE)]), ["unittest@pkg"], "no rule names it");
        assert_eq!(detected(&[("WORKSPACE", ""), ("pkg/BUILD", "py_test(srcs = [\"test_a.py\"])"), ("pkg/tools/test_a.py", UNITTEST_FILE)]), ["unittest@pkg/tools"], "another file of that name");
        assert_eq!(detected(&[("WORKSPACE", ""), ("BUILD", "py_test(srcs = glob([\"*.py\"]))"), ("scripts/ci/test_a.py", UNITTEST_FILE)]), ["unittest@scripts/ci"], "`*` stays in its directory");
        assert!(detected(&[("WORKSPACE", ""), ("BUILD", "py_test(srcs = glob([\"**/*.py\"]))"), ("scripts/ci/test_a.py", UNITTEST_FILE)]).is_empty());
        assert_eq!(detected(&[("WORKSPACE", ""), ("pkg/BUILD", ""), ("tools/a_test.py", UNITTEST_FILE)]), ["unittest@tools"]);
        assert_eq!(detected(&[("WORKSPACE", ""), ("pkg/BUILD", ""), ("pkg/test_a.py", "import pytest\n")]), ["pytest@pkg"], "pytest runs without Bazel");
        let d = tempfile::tempdir().unwrap();
        write_all(d.path(), &[("WORKSPACE", ""), ("tools/a_test.py", UNITTEST_FILE), ("tools/sub/BUILD", "py_test(name = \"b_test\")"), ("tools/sub/b_test.py", UNITTEST_FILE)]);
        let all = crate::detect(d.path(), &Default::default());
        assert!(all[0].name() == "unittest@tools" && all[0].extract("tools/a_test.py", UNITTEST_FILE).is_test && !all[0].extract("tools/sub/b_test.py", UNITTEST_FILE).is_test);
        assert_eq!(detected(&[("pkg/BUILD", ""), ("pkg/a_test.py", UNITTEST_FILE)]), ["unittest@pkg"]);
        assert!(detected(&[("WORKSPACE", ""), ("pkg/BUILD", "py_test(name = \"a\", srcs = [\"tests/a_test.py\"])"), ("pkg/tests/a_test.py", UNITTEST_FILE)]).is_empty(), "the package above");
        for build in ["py_test(name = \"test_ab\", srcs = [\"test_ab.py\"])", "py_test(srcs = [\"zz_test.py\"])\nfilegroup(srcs = glob([\"*.txt\"]))"] {
            assert_eq!(detected(&[("WORKSPACE", ""), ("tools/BUILD", build), ("tools/test_a.py", UNITTEST_FILE)]), ["unittest@tools"], "{build}");
        }
    }

    #[test]
    fn a_file_of_bazel_does_not_turn_the_others_to_pytest_and_pytest_leaves_it_out() {
        let d = tempfile::tempdir().unwrap();
        let theirs = format!("import only_in_bazel\n{UNITTEST_FILE}\ndef test_f():\n    pass\n");
        let files = [("WORKSPACE", ""), ("tools/a_test.py", UNITTEST_FILE), ("tools/sub/BUILD", "py_test(name = \"b_test\")"), ("tools/sub/b_test.py", &theirs)];
        write_all(d.path(), &files);
        assert_eq!(crate::detect(d.path(), &Default::default()).iter().map(|a| a.name()).collect::<Vec<_>>(), ["unittest@tools"]);
        write_all(d.path(), &[("tools/c_test.py", "import pytest\n")]);
        let all = crate::detect(d.path(), &Default::default());
        assert_eq!((all.len(), all[0].run_commands(&[], true)[0].argv[3..].join(" ")), (1, "--ignore=sub/b_test.py".to_string()));
        assert!(!all[0].extract("tools/sub/b_test.py", &theirs).is_test);
    }

    /// The loose project in `x`: its name, its tests and its whole run.
    fn loose(files: &[(&str, &str)]) -> (String, Vec<String>, Vec<String>) {
        let repo = tempfile::tempdir().unwrap();
        write_all(repo.path(), files);
        let all = crate::detect(repo.path(), &trimtest_core::config::Config::default());
        assert_eq!(all.len(), 1, "{:?}", all.iter().map(|a| a.name()).collect::<Vec<_>>());
        let tests = files.iter().filter(|(f, t)| all[0].extract(f, t).is_test).map(|(f, _)| f.to_string()).collect();
        (all[0].name(), tests, all[0].run_commands(&[], true).into_iter().map(|c| c.argv[3..].join(" ")).collect())
    }

    #[test]
    fn inherited_and_generated_unittest_cases_are_kept() {
        let inherited = "from shared import Base\n\nclass Sqlite(Base):\n    url = 'x'\n";
        let made = "import doctest, lib\n\ndef load_tests(loader, tests, ignore):\n    tests.addTests(doctest.DocTestSuite(lib))\n    return tests\n";
        let got = loose(&[("x/test_a.py", UNITTEST_FILE), ("x/test_sqlite.py", inherited), ("x/test_docs.py", made), ("x/testutil.py", "X = 1\n")]);
        assert_eq!(got, ("unittest@x".into(), strs(&["x/test_a.py", "x/test_sqlite.py", "x/test_docs.py"]), strs(&["test_a test_docs test_sqlite"])));
    }

    #[test]
    fn pytest_gets_the_unittest_files_it_does_not_look_for_by_name() {
        let got = loose(&[("x/test_a.py", UNITTEST_FILE), ("x/testfoo.py", UNITTEST_FILE), ("x/test_b.py", "def test_f():\n    pass\n")]);
        assert_eq!(got, ("pytest@x".into(), strs(&["x/test_a.py", "x/testfoo.py", "x/test_b.py"]), strs(&["-o python_files=test_*.py *_test.py testfoo.py"])));
    }

    #[test]
    fn a_nested_project_does_not_decide_how_the_one_above_it_runs() {
        let deep = ("x/a/b/c/d/e/f/test_deep.py", "import pytest\n");
        let d = tempfile::tempdir().unwrap();
        write_all(d.path(), &[("x/test_a.py", UNITTEST_FILE), ("x/testfoo.py", UNITTEST_FILE), deep]);
        let names: Vec<String> = crate::detect(d.path(), &trimtest_core::config::Config::default()).iter().map(|a| a.name()).collect();
        assert_eq!(names, ["unittest@x", "pytest@x/a/b/c/d/e/f"]);
    }

    #[test]
    fn a_class_is_a_sign_of_tests_only_where_discover_looks() {
        let class = "import shared\n\nclass S(shared.Base):\n    pass\n";
        let got = loose(&[("x/test_a.py", UNITTEST_FILE), ("x/testfoo.py", class), ("x/speed_test.py", class)]);
        assert_eq!(got.1, ["x/test_a.py", "x/testfoo.py"]);
        let got = loose(&[("x/test_a.py", "def test_f():\n    pass\n"), ("x/testfoo.py", class), ("x/test_b.py", UNITTEST_FILE)]);
        assert!(got.1.contains(&"x/testfoo.py".to_string()), "{got:?}");
        let got = loose(&[("x/test_a.py", "import pytest\n"), ("x/testutil.py", class), ("x/testfoo.py", UNITTEST_FILE)]);
        assert_eq!(got.1, ["x/test_a.py", "x/testfoo.py"], "pytest never ran a helper");
    }

    #[test]
    fn a_run_without_tests_passes_only_for_files_that_may_have_none() {
        let d = tempfile::tempdir().unwrap();
        let class = "class Fake(dict):\n    pass\n";
        write_all(d.path(), &[("x/test_a.py", UNITTEST_FILE), ("x/test_support.py", class), ("x/lone/test_fake.py", class), ("x/v1.2/test_my-bus.py", UNITTEST_FILE)]);
        let all = crate::detect(d.path(), &trimtest_core::config::Config::default());
        let ok = |files: &[&str]| all[0].run_commands(&strs(files), false).iter().map(|c| all[0].tolerates_exit(&c.argv, 5, "")).collect::<Vec<_>>();
        assert_eq!(ok(&["x/test_support.py"]), [true]);
        assert_eq!(ok(&["x/lone/test_fake.py"]), [true]);
        assert_eq!(ok(&["x/test_support.py", "x/test_a.py"]), [false]);
        assert_eq!(ok(&["x/v1.2/test_my-bus.py"]), [false], "unittest cannot load it, and that must show");
        assert!(!all[0].tolerates_exit(&strs(&["python3", "-m", "unittest"]), 5, "") && !all[0].tolerates_exit(&strs(&["python3", "-m", "unittest", "test_support"]), 1, ""));
    }

    #[test]
    fn a_deep_config_file_takes_no_tests_from_the_loose_project_above_it() {
        let got = loose(&[("x/test_a.py", "import pytest\n"), ("x/a/b/c/d/e/f/setup.cfg", ""), ("x/a/b/c/d/e/f/test_deep.py", "import pytest\n")]);
        assert_eq!(got, ("pytest@x".into(), strs(&["x/test_a.py", "x/a/b/c/d/e/f/test_deep.py"]), strs(&[""])));
    }

    #[test]
    fn a_file_discover_cannot_load_runs_by_its_dotted_name() {
        let relative = format!("from .helper import X\n{UNITTEST_FILE}");
        let got = loose(&[("x/test_a.py", UNITTEST_FILE), ("x/tests/test_my-bus.py", UNITTEST_FILE), ("x/tests/test_r.py", &relative), ("x/tests/test_s.py", UNITTEST_FILE)]);
        assert_eq!(got.2, ["test_a tests.test_my-bus tests.test_r", "discover -s tests -p test_s.py"]);
    }

    #[test]
    fn deep_test_files_do_not_change_how_a_configured_project_runs() {
        let project = ("pyproject.toml", "[project]\nname = \"x\"\n");
        assert_eq!(detected(&[project, ("tests/test_f.py", "def test_f():\n    assert 0\n"), ("a/b/c/d/e/f/test_deep.py", UNITTEST_FILE)]), ["pytest"]);
        assert_eq!(detected(&[project, ("src/a/b/c/d/e/f/foo_test.py", UNITTEST_FILE)]), ["pytest"]);
        assert_eq!(detected(&[project, ("tests/test_a.py", UNITTEST_FILE), ("a/b/c/d/e/f/test_deep.py", "import pytest\n")]), ["unittest"]);
    }

    #[test]
    fn a_deep_project_is_read_with_the_files_that_decide_how_it_runs() {
        let deep = "a/b/c/d/e/f";
        let at = |f: &str| format!("{deep}/{f}");
        assert_eq!(detected(&[(&at("pkg/__init__.py"), ""), (&at("pkg/tests/test_m.py"), UNITTEST_FILE)]), [format!("unittest@{deep}")], "above the package");
        assert_eq!(detected(&[(&at("tests/conftest.py"), ""), (&at("tests/test_m.py"), UNITTEST_FILE)]), [format!("pytest@{deep}")]);
        assert!(detected(&[("WORKSPACE", ""), (&at("BUILD"), "py_test(name = \"x_test\")"), (&at("x_test.py"), UNITTEST_FILE)]).iter().all(|n| n == "bazel"));
        assert!(detected(&[(&at("pyproject.toml"), ""), (&at("tests/test_m.py"), UNITTEST_FILE)]).is_empty(), "a configured project needs `max_depth`");
    }

    #[test]
    fn loose_unittest_files_run_where_their_imports_work() {
        let d = tempfile::tempdir().unwrap();
        write_all(
            d.path(),
            &[
                ("native/bus_test.py", UNITTEST_FILE),
                ("native/testutil.py", "X = 1\n"),
                ("native/tests/key_test.py", UNITTEST_FILE),
                ("native/sub/__init__.py", ""),
                ("native/sub/test_s.py", UNITTEST_FILE),
            ],
        );
        let all = crate::detect(d.path(), &Default::default());
        assert_eq!(all.iter().map(|a| a.name()).collect::<Vec<_>>(), ["unittest@native"]);
        assert!(!all[0].extract("native/testutil.py", "X = 1\n").is_test, "a helper has nothing to run");
        let argv: Vec<String> = all[0].run_commands(&[], true).into_iter().map(|c| c.argv[3..].join(" ")).collect();
        assert_eq!(argv, ["bus_test sub.test_s", "discover -s tests -p key_test.py"]);
    }

    #[test]
    fn a_loose_project_needs_a_real_test_outside_other_projects() {
        assert!(detected(&[("tools/test_gpu.py", "def test_gpu():\n    print('ok')\n\ntest_gpu()\n")]).is_empty(), "a script with a test-like name");
        assert!(detected(&[("tests/fixtures/py/test_a.py", UNITTEST_FILE), ("vendor/x/tests/test_a.py", UNITTEST_FILE)]).is_empty());
        assert_eq!(detected(&[("pyproject.toml", "[tool.pytest.ini_options]\n"), ("sub/tests/test_a.py", UNITTEST_FILE)]), ["pytest"], "the enclosing project owns it");
        assert_eq!(detected(&[("conftest.py", ""), ("sub/tests/test_a.py", UNITTEST_FILE)]), ["pytest"]);
    }

    #[test]
    fn unittest_not_claimed_when_pytest_ini_present() {
        let names = detected(&[("pytest.ini", "[pytest]\n"), ("tests/test_a.py", UNITTEST_FILE)]);
        assert_eq!(names, ["pytest"]);
        // Any pytest marker wins: config text, conftest.py (even nested), a test importing pytest.
        let pyproject_marker = detected(&[("pyproject.toml", "[tool.pytest.ini_options]\n"), ("tests/test_a.py", UNITTEST_FILE)]);
        assert_eq!(pyproject_marker, ["pytest"]);
        let requirements = detected(&[("setup.py", ""), ("requirements-dev.txt", "pytest>=7\n"), ("tests/test_a.py", UNITTEST_FILE)]);
        assert_eq!(requirements, ["pytest"]);
        let nested_conftest = detected(&[("setup.py", ""), ("tests/conftest.py", ""), ("tests/test_a.py", UNITTEST_FILE)]);
        assert_eq!(nested_conftest, ["pytest"]);
        let imports_pytest = detected(&[("setup.py", ""), ("tests/test_a.py", UNITTEST_FILE), ("tests/test_b.py", "import pytest\n\ndef test_b():\n    pass\n")]);
        assert_eq!(imports_pytest, ["pytest"]);
    }

    #[test]
    fn plain_function_tests_without_a_marker_stay_pytest() {
        // No TestCase anywhere: nothing positively says unittest, so the long-standing default holds.
        let names = detected(&[("setup.py", ""), ("tests/test_a.py", "def test_a():\n    assert True\n")]);
        assert_eq!(names, ["pytest"]);
    }

    #[test]
    fn nose2_detected_from_its_config() {
        assert_eq!(detected(&[("unittest.cfg", "[unittest]\n"), ("tests/test_a.py", UNITTEST_FILE)]), ["nose2"]);
        assert_eq!(detected(&[("setup.cfg", "[nose2]\nstart-dir = tests\n"), ("tests/test_a.py", UNITTEST_FILE)]), ["nose2"]);
        assert_eq!(detected(&[("pyproject.toml", "[project]\ndependencies = [\"nose2\"]\n"), ("tests/test_a.py", UNITTEST_FILE)]), ["nose2"]);
        // ... but a pytest marker still outranks it.
        assert_eq!(detected(&[("unittest.cfg", ""), ("pytest.ini", "")]), ["pytest"]);
    }

    #[test]
    fn behave_detected_from_features_steps_or_its_config() {
        let feature = "Feature: f\n  Scenario: s\n    Given a thing\n";
        let step = "from behave import given\n\n@given('a thing')\ndef step(context):\n    pass\n";
        assert_eq!(detected(&[("features/a.feature", feature), ("features/steps/s.py", step)]), ["behave"]);
        assert_eq!(detected(&[("behave.ini", "[behave]\n"), ("features/a.feature", feature)]), ["behave"]);
        assert_eq!(detected(&[(".behaverc", "[behave]\n"), ("features/a.feature", feature)]), ["behave"]);
        // A pytest suite next to the features keeps its own adapter; the features get theirs.
        let both = detected(&[("pytest.ini", ""), ("tests/test_a.py", "def test_a():\n    pass\n"), ("features/a.feature", feature), ("features/steps/s.py", step)]);
        assert_eq!(both, ["pytest", "behave"]);
    }

    #[test]
    fn extract_marks_unittest_test_modules_not_pytest_names() {
        let ut = with_runner(PyRunner::Unittest);
        assert!(ut.extract("tests/test_a.py", UNITTEST_FILE).is_test);
        assert!(ut.extract("tests/tests.py", UNITTEST_FILE).is_test, "unittest discovery's default pattern is test*.py");
        assert!(ut.extract("tests/test-a.py", UNITTEST_FILE).is_test);
        assert!(!ut.extract("tests/helpers.py", UNITTEST_FILE).is_test);
        assert!(!ut.extract("tests/a_test.py", UNITTEST_FILE).is_test, "not matched by `discover`, so not a unit");
        assert!(with_runner(PyRunner::Pytest).extract("tests/a_test.py", "").is_test);
        let bh = with_runner(PyRunner::Behave);
        assert!(bh.owns("features/a.feature") && bh.extract("features/a.feature", "Feature: f\n").is_test);
        assert!(!bh.extract("features/steps/s.py", "").is_test);
        assert!(!bh.extract("tests/test_a.py", "").is_test, "behave runs features, not test_*.py");
        assert!(!with_runner(PyRunner::Pytest).owns("features/a.feature"));
    }

    #[test]
    fn unittest_path_to_dotted_module() {
        let py = with_runner(PyRunner::Unittest);
        assert_eq!(argvs(&py, &["tests/test_a.py", "pkg/sub/test_b.py"]), [strs(&["python3", "-m", "unittest", "tests.test_a", "pkg.sub.test_b"])]);
        let rooted = Python { root: "svc".into(), ..with_runner(PyRunner::Unittest) };
        let cmds = rooted.run_commands(&strs(&["svc/tests/test_a.py"]), false);
        assert_eq!((cmds[0].cwd.as_str(), cmds[0].argv.clone()), ("svc", strs(&["python3", "-m", "unittest", "tests.test_a"])));
        let uv = Python { prefix: strs(&["uv", "run"]), ..with_runner(PyRunner::Unittest) };
        assert_eq!(argvs(&uv, &["test_a.py"]), [strs(&["uv", "run", "python", "-m", "unittest", "test_a"])]);
        assert_eq!(py.run_commands(&[], true)[0].argv, strs(&["python3", "-m", "unittest", "discover"]));
    }

    #[test]
    fn unittest_runs_unimportable_file_names_by_module_name() {
        let py = with_runner(PyRunner::Unittest);
        // `discover` skips `test-b.py`, `test_1[x].py` and `3d/...` without running anything; the module name runs them.
        let got = argvs(&py, &["tests/test_a.py", "tests/test-b.py", "my-pkg/test_c.py", "tests/test_1[x].py", "3d/test_d.py", "v1.2/test_e.py"]);
        assert_eq!(
            got,
            [
                strs(&["python3", "-m", "unittest", "tests.test_a", "tests.test-b", "my-pkg.test_c", "tests.test_1[x]", "3d.test_d"]),
                // A dotted directory has no module name: discover still gets a valid file name there.
                strs(&["python3", "-m", "unittest", "discover", "-s", "v1.2", "-p", "test_e.py"]),
            ]
        );
        assert_eq!(argvs(&py, &["test-top.py"]), [strs(&["python3", "-m", "unittest", "test-top"])]);
    }

    #[test]
    fn nose2_and_behave_commands() {
        let n = with_runner(PyRunner::Nose2);
        assert_eq!(argvs(&n, &["tests/test_a.py"]), [strs(&["python3", "-m", "nose2", "tests.test_a"])]);
        // nose2 has no `discover`: a name it cannot import runs its whole directory (more, never fewer).
        assert_eq!(argvs(&n, &["tests/test-b.py"]), [strs(&["python3", "-m", "nose2", "-s", "tests"])]);
        assert_eq!(n.run_commands(&[], true)[0].argv, strs(&["python3", "-m", "nose2"]));
        let b = Python { root: "app".into(), ..with_runner(PyRunner::Behave) };
        let cmds = b.run_commands(&strs(&["app/features/a.feature", "app/features/x y.feature"]), false);
        assert_eq!(cmds[0].argv, strs(&["python3", "-m", "behave", "features/a.feature", "features/x y.feature"]));
        assert_eq!(b.run_commands(&[], true)[0].argv, strs(&["python3", "-m", "behave"]));
        assert_eq!(b.name(), "behave@app");
        assert_eq!(n.name(), "nose2");
    }

    #[test]
    fn behave_feature_depends_on_all_steps() {
        let b = with_runner(PyRunner::Behave);
        let resolve_all = |from: &str, files: &[&str]| {
            let mut idx = Index::default();
            for f in files {
                idx.files.insert(f.to_string());
            }
            let mut edges: Vec<String> = b.extract(from, "Feature: f\n").imports.iter().flat_map(|s| b.resolve(from, s, &idx)).collect();
            edges.sort();
            edges.dedup();
            edges
        };
        let files = [
            "tests/features/a.feature",
            "tests/features/steps/one.py",
            "tests/features/steps/sub/two.py",
            "tests/features/environment.py",
            "tests/features/steps/notes.txt",
            "tests/other/steps/x.py",
            "src/app.py",
        ];
        assert_eq!(resolve_all("tests/features/a.feature", &files), ["tests/features/environment.py", "tests/features/steps/one.py", "tests/features/steps/sub/two.py"]);
        // `steps/` beside a feature at the project root counts too.
        assert_eq!(resolve_all("a.feature", &["a.feature", "steps/s.py", "environment.py"]), ["environment.py", "steps/s.py"]);
    }

    #[test]
    fn unittest_dynamic_loading_depends_on_every_python_file() {
        // `discover`, `loadTestsFromName(var)` and `import_module(var)` pull in modules the import graph
        // cannot name: the test must run for a change anywhere (more tests, never fewer).
        let py = with_runner(PyRunner::Unittest);
        let mut idx = Index::default();
        for f in ["tests/test_all.py", "tests/test_b.py", "src/app.py", "features/steps/s.py"] {
            idx.files.insert(f.to_string());
        }
        let reach = |src: &str| -> Vec<String> {
            let mut v: Vec<String> = py.extract("tests/test_all.py", src).imports.iter().flat_map(|s| py.resolve("tests/test_all.py", s, &idx)).collect();
            v.sort();
            v
        };
        let everything = ["features/steps/s.py", "src/app.py", "tests/test_all.py", "tests/test_b.py"];
        for src in [
            "import unittest\nsuite = unittest.defaultTestLoader.discover('tests')\n",
            "import unittest\nsuite = unittest.TestLoader().loadTestsFromName(NAME)\n",
            "import importlib\nm = importlib.import_module(name)\n",
        ] {
            assert_eq!(reach(src), everything, "{src}");
        }
        assert_eq!(reach("import unittest\n\nclass T(unittest.TestCase):\n    pass\n"), Vec::<String>::new());
        // pytest does not use the unittest `all:` spec (`discover` is not a pytest idiom)...
        let pt = with_runner(PyRunner::Pytest);
        assert!(pt.extract("tests/test_all.py", "x = loader.discover('t')\n").imports.iter().all(|s| s != "all:"));
        // ...but a computed import in any test is the shared "may use any file" spec.
        let any = trimtest_core::adapter::ANY_SPEC.to_string();
        for src in ["importlib.import_module(name)", "__import__('pkg.' + n)", "mod = __import__(f'pkg.{n}')", "runpy.run_module(m)", "exec(code)", "pkgutil.iter_modules(p)"] {
            assert!(pt.extract("tests/test_all.py", src).imports.contains(&any), "{src}");
        }
        for src in ["importlib.import_module('pkg.a')", "__import__(\"pkg.a\")", "mod = importlib.import_module('pkg.a', package=None)", "cursor.exec(x)"] {
            assert!(!pt.extract("tests/test_all.py", src).imports.contains(&any), "{src}");
        }
        assert!(!pt.extract("pkg/util.py", "importlib.import_module(name)").imports.contains(&any), "only test files carry it");
    }

    #[test]
    fn config_files_of_the_other_runners_are_full_run_triggers() {
        let t = |r| with_runner(r).full_run_triggers();
        assert!(t(PyRunner::Behave).iter().any(|g| g == "behave.ini") && t(PyRunner::Behave).iter().any(|g| g == ".behaverc"));
        assert!(t(PyRunner::Nose2).iter().any(|g| g == "unittest.cfg") && t(PyRunner::Nose2).iter().any(|g| g == "nose2.cfg"));
    }

    #[test]
    fn package_init_applies_to_every_unittest_below_it() {
        assert_eq!(with_runner(PyRunner::Unittest).scope_dir("tests/__init__.py").as_deref(), Some("tests"));
        assert_eq!(with_runner(PyRunner::Nose2).scope_dir("tests/__init__.py").as_deref(), Some("tests"));
        assert_eq!(with_runner(PyRunner::Pytest).scope_dir("tests/__init__.py").as_deref(), Some("tests"));
        assert_eq!(with_runner(PyRunner::Pytest).scope_dir("tests/conftest.py").as_deref(), Some("tests"));
    }

    #[test]
    fn unittest_coverage_argv_uses_m_unittest() {
        let repo = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let argv = |runner, test: &str| with_runner(runner).coverage(test, repo.path(), scratch.path()).expect("a coverage run").steps[0].0.argv.clone();
        let tail = |v: Vec<String>, n: usize| v[v.len() - n..].to_vec();
        assert_eq!(tail(argv(PyRunner::Unittest, "tests/test_a.py"), 3), strs(&["-m", "unittest", "tests.test_a"]));
        assert_eq!(tail(argv(PyRunner::Unittest, "tests/test-a.py"), 3), strs(&["-m", "unittest", "tests.test-a"]));
        assert_eq!(tail(argv(PyRunner::Nose2, "tests/test_a.py"), 3), strs(&["-m", "nose2", "tests.test_a"]));
        assert_eq!(tail(argv(PyRunner::Behave, "features/a.feature"), 3), strs(&["-m", "behave", "features/a.feature"]));
        assert!(argv(PyRunner::Pytest, "tests/test_a.py").windows(2).any(|w| w == ["-m", "pytest"]));
        // The coverage tool wraps the runner module (`coverage run ... -m unittest`).
        let a = argv(PyRunner::Unittest, "tests/test_a.py");
        assert_eq!(a[..3], ["python3", "-m", "coverage"]);
        assert!(!a.iter().any(|x| x == "pytest" || x == "no:xdist"), "{a:?}");
    }

    #[test]
    fn behave_recordings_do_not_need_the_feature_in_the_coverage_data() {
        // coverage.py only measures .py files, so a feature file is never listed.
        assert!(with_runner(PyRunner::Pytest).records_test_file());
        assert!(with_runner(PyRunner::Unittest).records_test_file());
        assert!(with_runner(PyRunner::Nose2).records_test_file());
        assert!(!with_runner(PyRunner::Behave).records_test_file());
    }

    /// The edges `extract` + `resolve` give one file, as core `scan` draws them.
    fn edges_of(py: &Python, from: &str, src: &str, files: &[&str]) -> Vec<String> {
        let mut idx = Index::default();
        for f in files {
            idx.files.insert(f.to_string());
        }
        let mut out: Vec<String> = py.extract(from, src).imports.iter().flat_map(|s| py.resolve(from, s, &idx)).collect();
        out.sort();
        out.dedup();
        out
    }

    #[test]
    fn single_word_literal_load_depends_on_that_module() {
        let py = with_runner(PyRunner::Pytest);
        let files = ["tests/test_a.py", "helpers.py", "utils/__init__.py", "src/app.py"];
        // `import_module("helpers")` names the top-level module: the test depends on helpers.py.
        let src = "import importlib\n\ndef test_a():\n    importlib.import_module(\"helpers\")\n";
        assert!(edges_of(&py, "tests/test_a.py", src, &files).contains(&"helpers.py".to_string()));
        // `__import__("utils")` names a package: its __init__.py is the edge.
        let src = "def test_b():\n    __import__(\"utils\")\n";
        assert!(edges_of(&py, "tests/test_a.py", src, &files).contains(&"utils/__init__.py".to_string()));
    }

    #[test]
    fn unresolved_literal_load_widens_to_every_python_file() {
        // `import_module("nosuch")` names no project file: a project file could still be what the
        // name reaches (sys.path tricks), so every Python file is a dependency (more tests, never fewer).
        let py = with_runner(PyRunner::Pytest);
        let files = ["tests/test_a.py", "helpers.py", "src/app.py", "README.md"];
        let src = "import importlib\n\ndef test_a():\n    importlib.import_module(\"nosuch\")\n";
        assert_eq!(edges_of(&py, "tests/test_a.py", src, &files), ["helpers.py", "src/app.py", "tests/test_a.py"]);
    }

    fn write(d: &Path, rel: &str, text: &str) {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// The directory -> file names map `detect` builds, for the files under `d`.
    fn markers_of(d: &Path) -> Markers {
        fn walk(d: &Path, rel: &str, out: &mut Markers) {
            let mut names = Vec::new();
            for e in std::fs::read_dir(d.join(rel)).unwrap().flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if e.path().is_dir() {
                    walk(d, &join(rel, &n), out);
                } else {
                    names.push(n);
                }
            }
            out.insert(rel.to_string(), names);
        }
        let mut out = Markers::new();
        walk(d, "", &mut out);
        out
    }

    #[test]
    fn pytest_python_files_names_the_test_modules() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "pytest.ini", "[pytest]\npython_files = check_*.py\n");
        let files = pytest_test_files(d.path(), "", &markers_of(d.path()));
        assert_eq!(files.globs, ["check_*.py"]);
        assert_eq!(files.unreadable, None);
        let py = Python { test_files: files, ..with_runner(PyRunner::Pytest) };
        assert!(py.extract("tests/check_x.py", "").is_test, "a changed check_x.py must count as a test");
        assert!(!py.extract("tests/helpers.py", "").is_test, "a name matching no pattern is not a test");
        assert!(!py.discovery_key().is_empty(), "a changed python_files must invalidate cached extractions");
        assert!(py.run_all_reason(0).is_none());
    }

    #[test]
    fn pytest_python_files_from_pyproject_and_setup_cfg() {
        let a = tempfile::tempdir().unwrap();
        write(a.path(), "pyproject.toml", "[tool.pytest.ini_options]\npython_files = [\"check_*.py\", \"spec_*.py\"]\n");
        assert_eq!(pytest_test_files(a.path(), "", &markers_of(a.path())).globs, ["check_*.py", "spec_*.py"]);
        let b = tempfile::tempdir().unwrap();
        write(b.path(), "setup.cfg", "[tool:pytest]\npython_files = check_*.py\n");
        assert_eq!(pytest_test_files(b.path(), "", &markers_of(b.path())).globs, ["check_*.py"]);
        // Only the section pytest reads counts: a `[pytest]` section in setup.cfg is not its config.
        let c = tempfile::tempdir().unwrap();
        write(c.path(), "setup.cfg", "[pytest]\npython_files = check_*.py\n");
        assert_eq!(pytest_test_files(c.path(), "", &markers_of(c.path())).globs, Vec::<String>::new());
    }

    #[test]
    fn pytest_config_is_the_nearest_one_pytest_would_pick() {
        // pytest.ini wins over setup.cfg in the same directory, even without a python_files key.
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "pytest.ini", "[pytest]\naddopts = -q\n");
        write(d.path(), "setup.cfg", "[tool:pytest]\npython_files = check_*.py\n");
        assert_eq!(pytest_test_files(d.path(), "", &markers_of(d.path())).globs, Vec::<String>::new());
        // A project with no config of its own uses the one above it, which pytest also finds.
        let r = tempfile::tempdir().unwrap();
        write(r.path(), "pytest.ini", "[pytest]\npython_files = check_*.py\n");
        assert_eq!(pytest_test_files(r.path(), "svc", &markers_of(r.path())).globs, ["check_*.py"]);
        // A config below the project is not the one pytest picks for `dir`, but it applies to tests under
        // it: python_files there must widen rather than be ignored.
        let s = tempfile::tempdir().unwrap();
        write(s.path(), "tests/pytest.ini", "[pytest]\npython_files = check_*.py\n");
        assert!(pytest_test_files(s.path(), "", &markers_of(s.path())).unreadable.is_some(), "a subdirectory python_files must widen, not be ignored");
        // ... while a subdirectory config that sets no python_files narrows nothing.
        let q = tempfile::tempdir().unwrap();
        write(q.path(), "tests/pytest.ini", "[pytest]\naddopts = -q\n");
        assert!(pytest_test_files(q.path(), "", &markers_of(q.path())).unreadable.is_none());
        // The nearest ancestor config is the one used: a higher python_files is not, so it does not widen.
        let n = tempfile::tempdir().unwrap();
        write(n.path(), "pytest.ini", "[pytest]\npython_files = check_*.py\n");
        write(n.path(), "svc/pytest.ini", "[pytest]\naddopts = -q\n");
        assert_eq!(pytest_test_files(n.path(), "svc", &markers_of(n.path())).globs, Vec::<String>::new());
    }

    #[test]
    fn subdirectory_pytest_config_widens_the_root_suite() {
        // The root is a Python project with no pytest config; the only one is tests/pytest.ini, which pytest
        // uses for test arguments under tests/. A changed check_a.py must run the suite, not select nothing.
        let repo = tempfile::tempdir().unwrap();
        write(repo.path(), "pyproject.toml", "[project]\nname = \"demo\"\n");
        write(repo.path(), "tests/pytest.ini", "[pytest]\npython_files = check_*.py\n");
        write(repo.path(), "tests/check_a.py", "def check_a():\n    pass\n");
        let adapters = crate::detect(repo.path(), &trimtest_core::config::Config::default());
        assert!(adapters.iter().filter(|a| a.name() == "pytest").any(|a| a.run_all_reason(1).is_some()), "a pytest config below the root must widen the root suite");
    }

    #[test]
    fn python_files_keeps_the_default_test_names_too() {
        // pytest still collects a file named on the command line whatever python_files says, so the default
        // names stay tests as well as the configured globs: over-selecting is safe, missing a test is not.
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "pytest.ini", "[pytest]\npython_files = check_*.py\n");
        let py = Python { test_files: pytest_test_files(d.path(), "", &markers_of(d.path())), ..with_runner(PyRunner::Pytest) };
        assert!(py.extract("tests/test_x.py", "").is_test, "a changed test_x.py must still count as a test");
        assert!(py.extract("tests/x_test.py", "").is_test, "a changed x_test.py must still count as a test");
        assert!(py.extract("tests/check_x.py", "").is_test);
    }

    #[test]
    fn detected_pytest_adapter_reads_its_config_from_the_repo() {
        let repo = tempfile::tempdir().unwrap();
        write(repo.path(), "pytest.ini", "[pytest]\npython_files = check_*.py\n");
        write(repo.path(), "tests/check_a.py", "def check_a():\n    pass\n");
        let adapters = crate::detect(repo.path(), &trimtest_core::config::Config::default());
        let py = adapters.iter().find(|a| a.name() == "pytest").expect("a pytest adapter");
        assert!(py.extract("tests/check_a.py", "").is_test, "the repo's python_files must reach the detected adapter");
        assert!(py.run_all_reason(1).is_none());
        // Unreadable python_files in the repo's config reaches the adapter as a whole-suite run.
        write(repo.path(), "pytest.ini", "[pytest]\npython_files = %(pat)s\n");
        let adapters = crate::detect(repo.path(), &trimtest_core::config::Config::default());
        let py = adapters.iter().find(|a| a.name() == "pytest").expect("a pytest adapter");
        assert!(py.run_all_reason(1).is_some());
    }

    #[test]
    fn unreadable_python_files_widens_to_the_whole_suite() {
        for body in ["[pytest]\npython_files = %(pat)s\n", "[pytest]\npython_files =\n", "[pytest]\npython_files = \"check_*.py\"\n", "[pytest]\naddopts = -o python_files=check_*.py\n"] {
            let d = tempfile::tempdir().unwrap();
            write(d.path(), "pytest.ini", body);
            let files = pytest_test_files(d.path(), "", &markers_of(d.path()));
            assert!(files.unreadable.is_some(), "{body:?} must not be read as a plain list");
            let py = Python { test_files: files, ..with_runner(PyRunner::Pytest) };
            assert!(py.run_all_reason(0).is_some(), "{body:?} must run the whole suite when a file changes");
        }
        // A config that does not set python_files is read: the defaults apply and nothing widens.
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "pytest.ini", "[pytest]\naddopts = -q\n");
        assert!(pytest_test_files(d.path(), "", &markers_of(d.path())).unreadable.is_none());
    }

    #[test]
    fn computed_load_reaches_a_helper_that_python_files_makes_a_test() {
        // `python_files = *.py` makes helpers.py a test. A computed load emits ANY_SPEC, which skips test
        // files, so the driver must also depend on helpers.py directly (more tests, never fewer).
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "pytest.ini", "[pytest]\npython_files = *.py\n");
        let py = Python { test_files: pytest_test_files(d.path(), "", &markers_of(d.path())), ..with_runner(PyRunner::Pytest) };
        let src = "def test_driver(name):\n    __import__(name)\n";
        assert!(py.extract("test_driver.py", src).is_test);
        let got = edges_of(&py, "test_driver.py", src, &["helpers.py", "test_driver.py"]);
        assert!(got.contains(&"helpers.py".to_string()), "{got:?}");
    }

    /// Past its literal-string cap the extractor emits ANY_SPEC for later references, and ANY_SPEC skips test-classified
    /// files. A test with that marker must also depend on `all:`, or `helpers.py` (a test under `python_files = *.py`)
    /// is dropped and an edit to it selects nothing.
    #[test]
    fn a_capped_string_list_reaches_a_helper_that_python_files_makes_a_test() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "pytest.ini", "[pytest]\npython_files = *.py\n");
        let py = Python { test_files: pytest_test_files(d.path(), "", &markers_of(d.path())), ..with_runner(PyRunner::Pytest) };
        let mut src = String::from("def test_driver():\n    names = [");
        for i in 0..410 {
            src.push_str(&format!("\"m{i}.x\", "));
        }
        src.push_str("]\n    mock.patch(\"helpers.target\")\n");
        let imports = py.extract("test_driver.py", &src).imports;
        assert!(imports.contains(&trimtest_core::adapter::ANY_SPEC.to_string()), "the cap must have been reached: {imports:?}");
        let got = edges_of(&py, "test_driver.py", &src, &["helpers.py", "test_driver.py"]);
        assert!(got.contains(&"helpers.py".to_string()), "{got:?}");
    }

    /// A non-test helper that carries ANY_SPEC (past the string cap) must add `all:` too. Otherwise the test that
    /// imports it loses the helper's wildcard, since core drops test-classified files from ANY_SPEC (CodeRabbit 4831818578).
    #[test]
    fn a_non_test_helper_past_the_string_cap_keeps_the_wildcard() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "pytest.ini", "[pytest]\npython_files = check_*.py\n");
        let py = Python { test_files: pytest_test_files(d.path(), "", &markers_of(d.path())), ..with_runner(PyRunner::Pytest) };
        let mut util = String::from("NAMES = [");
        for i in 0..410 {
            util.push_str(&format!("\"m{i}.x\", "));
        }
        util.push_str("]\n");
        let imports = py.extract("util.py", &util).imports;
        assert!(imports.contains(&trimtest_core::adapter::ANY_SPEC.to_string()), "the cap must have been reached: {imports:?}");
        assert!(imports.contains(&"all:".to_string()), "a non-test helper lost the wildcard: {imports:?}");
    }

    #[test]
    fn every_pytest_config_file_is_a_full_run_trigger() {
        // pytest reads each of PYTEST_CONFIG_NAMES, so an edit to any of them can change collection.
        let triggers = with_runner(PyRunner::Pytest).full_run_triggers();
        for name in PYTEST_CONFIG_NAMES {
            assert!(triggers.iter().any(|g| trimtest_core::glob::matches_trigger(g, name)), "{name} must run the whole suite when edited");
        }
    }

    #[test]
    fn python_files_glob_that_is_not_a_valid_glob_widens_the_suite() {
        // `check[.py` is a literal name to pytest but matches nothing in trimtest: the suite must run whole.
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "pytest.ini", "[pytest]\npython_files = check[.py\n");
        let files = pytest_test_files(d.path(), "", &markers_of(d.path()));
        assert!(files.unreadable.is_some(), "an invalid glob must not be read as a plain pattern");
        let py = Python { test_files: files, ..with_runner(PyRunner::Pytest) };
        assert!(py.run_all_reason(0).is_some());
    }
}

#[cfg(test)]
mod soundness_tests {
    use super::*;

    fn with_runner(runner: PyRunner) -> Python {
        Python {
            runner,
            root: String::new(),
            prefix: vec![],
            extra_roots: vec![],
            doctest: false,
            test_files: Default::default(),
            nested: vec![],
            unusual: vec![],
            unsure: Default::default(),
            named: None,
        }
    }

    fn edges_of(py: &Python, from: &str, src: &str, files: &[&str]) -> Vec<String> {
        let mut idx = Index::default();
        for f in files {
            idx.files.insert(f.to_string());
        }
        let mut out: Vec<String> = py.extract(from, src).imports.iter().flat_map(|s| py.resolve(from, s, &idx)).collect();
        out.sort();
        out.dedup();
        out
    }

    #[test]
    fn relative_literal_import_module_reaches_the_sibling() {
        let py = with_runner(PyRunner::Pytest);
        let files = ["tests/test_a.py", "tests/sibling.py", "src/app.py"];
        let src = "import importlib\n\ndef test_a():\n    importlib.import_module('.sibling', package=__package__)\n";
        let edges = edges_of(&py, "tests/test_a.py", src, &files);
        assert!(edges.contains(&"tests/sibling.py".to_string()), "{edges:?}");
    }

    #[test]
    fn relative_import_module_with_another_package_widens() {
        let py = with_runner(PyRunner::Pytest);
        let files = ["tests/test_a.py", "src/app.py", "src/other/helper.py"];
        let src = "import importlib\n\ndef test_a():\n    importlib.import_module('.helper', package='other')\n";
        let edges = edges_of(&py, "tests/test_a.py", src, &files);
        assert!(edges.contains(&"src/other/helper.py".to_string()), "{edges:?}");
    }

    #[test]
    fn literal_import_module_with_an_unparseable_name_widens() {
        // `import_module("my-mod")` can load a file through a loader the graph cannot see: widen.
        let py = with_runner(PyRunner::Pytest);
        let files = ["tests/test_a.py", "src/app.py"];
        let src = "import importlib\n\ndef test_a():\n    importlib.import_module('my-mod')\n";
        let edges = edges_of(&py, "tests/test_a.py", src, &files);
        assert!(edges.contains(&"src/app.py".to_string()), "{edges:?}");
    }

    #[test]
    fn package_init_applies_to_every_pytest_test_below_it() {
        assert_eq!(with_runner(PyRunner::Pytest).scope_dir("tests/__init__.py").as_deref(), Some("tests"));
    }

    #[test]
    fn uv_workspace_members_are_import_roots() {
        let repo = tempfile::tempdir().unwrap();
        let w = |rel: &str, text: &str| {
            let p = repo.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        w("pyproject.toml", "[tool.uv.workspace]\nmembers = [\"packages/*\"]\n");
        w("packages/a/pyproject.toml", "[project]\nname = \"a\"\n");
        w("packages/a/src/a_pkg/__init__.py", "");
        w("packages/a/src/a_pkg/mod.py", "X = 1\n");
        w("packages/b/pyproject.toml", "[project]\nname = \"b\"\n");
        w("packages/b/b_flat/mod.py", "X = 1\n");
        w("tests/test_x.py", "import a_pkg.mod\nimport b_flat.mod\n\ndef test_x():\n    pass\n");
        let adapters = crate::detect(repo.path(), &trimtest_core::config::Config::default());
        let py = adapters.iter().find(|a| a.name() == "pytest").expect("a pytest adapter at the root");
        let mut idx = Index::default();
        for f in ["tests/test_x.py", "packages/a/src/a_pkg/__init__.py", "packages/a/src/a_pkg/mod.py", "packages/b/b_flat/mod.py"] {
            idx.files.insert(f.to_string());
        }
        let mut got: Vec<String> = ["abs:a_pkg.mod", "abs:b_flat.mod"].iter().flat_map(|s| py.resolve("tests/test_x.py", s, &idx)).collect();
        got.sort();
        assert!(got.contains(&"packages/a/src/a_pkg/mod.py".to_string()), "{got:?}");
        assert!(got.contains(&"packages/b/b_flat/mod.py".to_string()), "{got:?}");
    }

    #[test]
    fn recording_with_xdist_in_addopts_runs_in_process() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::write(repo.path().join("pytest.ini"), "[pytest]\naddopts = -n auto -q\n").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let cov = with_runner(PyRunner::Pytest).coverage("tests/test_a.py", repo.path(), scratch.path()).unwrap();
        let argv = &cov.steps[0].0.argv;
        // `-p no:xdist` would make the project's own `-n auto` an unrecognised argument and fail the recording.
        assert!(!argv.join(" ").contains("no:xdist"), "{argv:?}");
        let n = argv.iter().position(|a| a == "-n").expect("-n 0 overrides the configured worker count");
        assert_eq!(argv[n + 1], "0");
    }

    #[test]
    fn recording_without_xdist_keeps_it_disabled() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::write(repo.path().join("pytest.ini"), "[pytest]\naddopts = -q\n").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let cov = with_runner(PyRunner::Pytest).coverage("tests/test_a.py", repo.path(), scratch.path()).unwrap();
        assert!(cov.steps[0].0.argv.join(" ").contains("no:xdist"));
    }
}
