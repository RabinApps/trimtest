//! Python's unittest, nose2 and behave through their real runners.
//!
//! unittest ships with Python, so its tests always run (static tier). The recorded tier and the other
//! two runners skip unless an environment variable names a virtualenv that has the tool plus
//! `coverage`:
//!   TRIMTEST_NOSE2_DIR=/path/to/venv   (nose2, coverage)
//!   TRIMTEST_BEHAVE_DIR=/path/to/venv  (behave, coverage)
mod common;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    d
}

/// The `bin`/`Scripts` directory of the virtualenv named by `var`, or None to skip.
fn venv_bin(var: &str) -> Option<PathBuf> {
    let tool = if var.contains("NOSE2") { "nose2" } else { "behave" };
    let Some(root) = std::env::var_os(var) else {
        common::skip_or_fail(tool, &format!("{var} is not set"));
        return None;
    };
    let dir = PathBuf::from(root).join(if cfg!(windows) { "Scripts" } else { "bin" });
    let py = dir.join(if cfg!(windows) { "python.exe" } else { "python3" });
    if py.exists() {
        Some(dir)
    } else {
        common::skip_or_fail(tool, &format!("{var} does not name a virtualenv"));
        None
    }
}

struct Tm {
    root: PathBuf,
    path: Option<std::ffi::OsString>,
}

impl Tm {
    fn new(d: &Path, venv: Option<PathBuf>) -> Tm {
        let path = venv.map(|b| {
            let mut parts = vec![b];
            parts.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
            std::env::join_paths(parts).unwrap()
        });
        Tm { root: d.to_path_buf(), path }
    }
    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_trimtest"));
        // Edits that keep a file's size inside one second would be served from a stale `.pyc`.
        c.arg("--root").arg(&self.root).args(args).env("PYTHONDONTWRITEBYTECODE", "1");
        if let Some(p) = &self.path {
            c.env("PATH", p);
        }
        c.output().unwrap()
    }
    fn ok(&self, args: &[&str]) {
        let o = self.run(args);
        assert!(o.status.success(), "{args:?}\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    }
    fn selected(&self) -> BTreeSet<String> {
        String::from_utf8_lossy(&self.run(&["select", "--paths"]).stdout).lines().map(String::from).collect()
    }
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const UNITTEST_REPO: &[(&str, &str)] = &[
    ("pyproject.toml", "[project]\nname = \"calc\"\nversion = \"0\"\n"),
    ("app/__init__.py", ""),
    ("app/math.py", "def add(a, b):\n    return a + b\n"),
    ("app/text.py", "def shout(s):\n    return s.upper()\n"),
    ("tests/test_math.py", "import unittest\nfrom app.math import add\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(1, 2), 3)\n"),
    ("tests/test-text.py", "import unittest\nfrom app.text import shout\n\n\nclass T(unittest.TestCase):\n    def test_shout(self):\n        self.assertEqual(shout('a'), 'A')\n"),
    ("tests/test_other.py", "import unittest\n\n\nclass T(unittest.TestCase):\n    def test_one(self):\n        self.assertEqual(1, 1)\n"),
];

#[test]
fn unittest_runs_dotted_modules_and_falls_back_to_discover_for_hyphenated_files() {
    let d = repo(UNITTEST_REPO);
    let tm = Tm::new(d.path(), None);
    tm.ok(&["record"]);
    let listing = String::from_utf8_lossy(&tm.run(&["detect"]).stdout).to_string();
    assert!(listing.contains("unittest"), "{listing}");

    // A dotted-module test: selected by the static graph, and the real runner reports its failure.
    write(d.path(), "app/math.py", "def add(a, b):\n    return a - b\n");
    assert_eq!(tm.selected(), set(&["tests/test_math.py"]));
    assert_eq!(tm.run(&["run"]).status.code(), Some(1), "the broken add must fail the selected unittest");
    write(d.path(), "app/math.py", "def add(a, b):\n    return a + b\n");
    assert_eq!(tm.run(&["run"]).status.code(), Some(0));

    // A hyphenated file is not importable as a module: `discover -s tests -p test-text.py` must reach it.
    write(d.path(), "app/text.py", "def shout(s):\n    return s.lower()\n");
    assert_eq!(tm.selected(), set(&["tests/test-text.py"]));
    assert_eq!(tm.run(&["run"]).status.code(), Some(1), "the hyphenated test really ran through discover and failed");
}

#[test]
fn a_package_init_change_runs_every_unittest_below_it() {
    let mut files = UNITTEST_REPO.to_vec();
    files.push(("tests/__init__.py", ""));
    let d = repo(&files);
    let tm = Tm::new(d.path(), None);
    tm.ok(&["record"]);
    write(d.path(), "tests/__init__.py", "import os\nos.environ['X'] = '1'\n");
    assert_eq!(tm.selected(), set(&["tests/test-text.py", "tests/test_math.py", "tests/test_other.py"]));
}

#[test]
fn unittest_recording_follows_what_the_test_executed() {
    // `coverage` is not part of Python: borrow it from the nose2 or behave virtualenv.
    let Some(bin) = (if std::env::var_os("TRIMTEST_NOSE2_DIR").is_some() { venv_bin("TRIMTEST_NOSE2_DIR") } else { venv_bin("TRIMTEST_BEHAVE_DIR") }) else { return };
    let d = repo(&[
        ("pyproject.toml", "[project]\nname = \"calc\"\nversion = \"0\"\n"),
        ("app/__init__.py", ""),
        ("app/math.py", "def add(a, b):\n    return a + b\n\n\ndef mul(a, b):\n    return a * b\n"),
        ("tests/test_add.py", "import unittest\nfrom app.math import add\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(1, 2), 3)\n"),
        ("tests/test_mul.py", "import unittest\nfrom app.math import mul\n\n\nclass T(unittest.TestCase):\n    def test_mul(self):\n        self.assertEqual(mul(2, 3), 6)\n"),
    ]);
    let tm = Tm::new(d.path(), Some(bin));
    tm.ok(&["record", "--coverage"]);
    write(d.path(), "app/math.py", "def add(a, b):\n    return a - b\n\n\ndef mul(a, b):\n    return a * b\n");
    assert_eq!(tm.selected(), set(&["tests/test_add.py"]), "only the test that executed `add` is selected");
    assert_eq!(tm.run(&["run"]).status.code(), Some(1));
}

#[test]
fn nose2_runs_dotted_modules_and_records_coverage() {
    let Some(bin) = venv_bin("TRIMTEST_NOSE2_DIR") else { return };
    let mut files = UNITTEST_REPO.to_vec();
    files.push(("unittest.cfg", "[unittest]\nstart-dir = tests\n"));
    let d = repo(&files);
    let tm = Tm::new(d.path(), Some(bin));
    tm.ok(&["record", "--coverage"]);
    let listing = String::from_utf8_lossy(&tm.run(&["detect"]).stdout).to_string();
    assert!(listing.contains("nose2"), "{listing}");
    write(d.path(), "app/math.py", "def add(a, b):\n    return a - b\n");
    // nose2 cannot name `tests/test-text.py` as a module, so its measured run is the whole `tests/`
    // directory: its recording also covers `app/math.py`, and it is selected too (more, never fewer).
    assert_eq!(tm.selected(), set(&["tests/test-text.py", "tests/test_math.py"]));
    assert_eq!(tm.run(&["run"]).status.code(), Some(1), "nose2 ran the broken test");
    // The hyphenated file runs through its directory under nose2.
    write(d.path(), "app/math.py", "def add(a, b):\n    return a + b\n");
    write(d.path(), "app/text.py", "def shout(s):\n    return s.lower()\n");
    // (`test_math.py` is only here because it failed in the previous run.)
    assert!(tm.selected().contains("tests/test-text.py"));
    assert_eq!(tm.run(&["run"]).status.code(), Some(1));
    // unittest.cfg is a full-run trigger.
    write(d.path(), "app/text.py", "def shout(s):\n    return s.upper()\n");
    write(d.path(), "unittest.cfg", "[unittest]\nstart-dir = tests\n# changed\n");
    assert_eq!(tm.selected().len(), 3, "a runner config change runs everything");
}

const BEHAVE_REPO: &[(&str, &str)] = &[
    ("pyproject.toml", "[project]\nname = \"bdd\"\nversion = \"0\"\n"),
    ("app/__init__.py", ""),
    ("app/a.py", "def fa():\n    return 1\n"),
    ("app/b.py", "def fb():\n    return 2\n"),
    ("features/a.feature", "Feature: a\n  Scenario: a\n    Given step a\n"),
    ("features/b.feature", "Feature: b\n  Scenario: b\n    Given step b\n"),
    ("features/steps/a_steps.py", "from behave import given\nfrom app.a import fa\n\n\n@given('step a')\ndef step_a(context):\n    assert fa() == 1\n"),
    ("features/steps/b_steps.py", "from behave import given\nfrom app.b import fb\n\n\n@given('step b')\ndef step_b(context):\n    assert fb() == 2\n"),
];

#[test]
fn behave_features_depend_on_every_step_module() {
    let Some(bin) = venv_bin("TRIMTEST_BEHAVE_DIR") else { return };
    let d = repo(BEHAVE_REPO);
    let tm = Tm::new(d.path(), Some(bin));
    tm.ok(&["record"]);
    let listing = String::from_utf8_lossy(&tm.run(&["detect"]).stdout).to_string();
    assert!(listing.contains("behave"), "{listing}");

    // Static tier: behave loads all steps for every feature, so a change below any step runs both.
    write(d.path(), "app/b.py", "def fb():\n    return 3\n");
    assert_eq!(tm.selected(), set(&["features/a.feature", "features/b.feature"]));
    let o = tm.run(&["run"]);
    assert_eq!(o.status.code(), Some(1), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    write(d.path(), "app/b.py", "def fb():\n    return 2\n");
    assert_eq!(tm.run(&["run"]).status.code(), Some(0));

    // A changed feature runs alone.
    write(d.path(), "features/a.feature", "Feature: a\n  Scenario: a again\n    Given step a\n");
    assert_eq!(tm.selected(), set(&["features/a.feature"]));
    // behave.ini is a full-run trigger.
    write(d.path(), "behave.ini", "[behave]\n");
    assert_eq!(tm.selected().len(), 2);
}

#[test]
fn behave_recording_follows_the_step_functions_each_feature_executed() {
    let Some(bin) = venv_bin("TRIMTEST_BEHAVE_DIR") else { return };
    let d = repo(BEHAVE_REPO);
    let tm = Tm::new(d.path(), Some(bin));
    tm.ok(&["record", "--coverage"]);
    write(d.path(), "app/b.py", "def fb():\n    return 3\n");
    assert_eq!(tm.selected(), set(&["features/b.feature"]), "only the feature whose step called fb");
    assert_eq!(tm.run(&["run"]).status.code(), Some(1));
}

#[test]
fn verify_keeps_python_from_caching_bytecode_across_the_swapped_trees() {
    // A same-size edit inside one second would be served from the mutant's `.pyc` when the original is put
    // back for the clean reference run, so verify must run the project with bytecode caching off. The test
    // itself checks that, and the harness's own workaround is taken out.
    let guard = "import sys, unittest\nfrom app.math import add\n\n\nclass T(unittest.TestCase):\n    def test_no_bytecode_cache(self):\n        self.assertTrue(sys.dont_write_bytecode)\n        self.assertEqual(add(1, 2), 3)\n";
    let d = repo(&[("pyproject.toml", "[project]\nname = \"calc\"\nversion = \"0\"\n"), ("app/__init__.py", ""), ("app/math.py", "def add(a, b):\n    return a + b\n"), ("tests/test_math.py", guard)]);
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("record").env_remove("PYTHONDONTWRITEBYTECODE").output().unwrap();
    assert!(o.status.success());
    write(d.path(), "app/math.py", "def add(a, b):\n    return a + b + 0\n");
    let v = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["verify", "--mutations", "2"]).env_remove("PYTHONDONTWRITEBYTECODE").output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&v.stdout), String::from_utf8_lossy(&v.stderr));
    assert!(!text.contains("do not pass on the unmodified tree"), "the runner was not told to skip bytecode caching:\n{text}");
}

#[test]
fn verify_writes_no_bytecode_even_under_a_pycache_prefix() {
    // With PYTHONPYCACHEPREFIX the caches live outside the tree, where dropping `__pycache__` would miss them.
    // Verify must not create any, for the mutant or the original, or a same-second swap could reuse one.
    let d = repo(&[
        ("pyproject.toml", "[project]\nname = \"calc\"\nversion = \"0\"\n"),
        ("app/__init__.py", ""),
        ("app/math.py", "def add(a, b):\n    return a + b\n"),
        ("tests/test_math.py", "import unittest\nfrom app.math import add\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(1, 2), 3)\n"),
    ]);
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("record").env("PYTHONDONTWRITEBYTECODE", "1").output().unwrap();
    assert!(o.status.success());
    write(d.path(), "app/math.py", "def add(a, b):\n    return a + b + 0\n");
    let prefix = tempfile::tempdir().unwrap();
    let v = Command::new(env!("CARGO_BIN_EXE_trimtest"))
        .arg("--root")
        .arg(d.path())
        .args(["verify", "--mutations", "2"])
        .env_remove("PYTHONDONTWRITEBYTECODE")
        .env("PYTHONPYCACHEPREFIX", prefix.path())
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&v.stdout), String::from_utf8_lossy(&v.stderr));
    assert!(v.status.code().is_some_and(|c| c != 1), "{text}");
    assert_eq!(std::fs::read_dir(prefix.path()).unwrap().count(), 0, "verify left bytecode under the prefix:\n{text}");
}

#[test]
fn verify_is_not_fooled_by_an_existing_cache_made_in_the_same_second() {
    // The user's own run left a `.pyc` (under a prefix, where verify does not drop it) for the original. The
    // equal-size mutant is written within that second, so a cache keyed on mtime and size would pass for it
    // and the broken code would never run.
    let d = repo(&[
        ("pyproject.toml", "[project]\nname = \"calc\"\nversion = \"0\"\n"),
        ("app/__init__.py", ""),
        ("app/math.py", "def add(a, b):\n    return a + b\n"),
        ("tests/test_math.py", "import unittest\nfrom app.math import add\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(1, 2), 3)\n"),
    ]);
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("record").env("PYTHONDONTWRITEBYTECODE", "1").output().unwrap();
    assert!(o.status.success());
    write(d.path(), "app/math.py", "def add(a, b):\n    return a + b + 0\n");
    let prefix = tempfile::tempdir().unwrap();
    let src = std::fs::File::options().write(true).open(d.path().join("app/math.py")).unwrap();
    src.set_modified(std::time::SystemTime::now()).unwrap();
    let made = Command::new("python3").current_dir(d.path()).args(["-c", "import app.math"]).env("PYTHONPYCACHEPREFIX", prefix.path()).env_remove("PYTHONDONTWRITEBYTECODE").output().unwrap();
    assert!(made.status.success());
    assert!(std::fs::read_dir(prefix.path()).unwrap().count() > 0, "the prefixed cache exists before verify");
    let v = Command::new(env!("CARGO_BIN_EXE_trimtest"))
        .arg("--root")
        .arg(d.path())
        .args(["verify", "--json", "--mutations", "1"])
        .env_remove("PYTHONDONTWRITEBYTECODE")
        .env("PYTHONPYCACHEPREFIX", prefix.path())
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&v.stdout), String::from_utf8_lossy(&v.stderr));
    let j: serde_json::Value = serde_json::from_slice(&v.stdout).unwrap_or_else(|_| panic!("{text}"));
    assert_eq!(j["mutations"][0]["verdict"], "CAUGHT", "the mutant must really run and fail:\n{text}");
}

#[test]
fn verify_ignores_a_prefixed_cache_that_matches_the_wrong_version_of_the_source() {
    // The prefixed cache was compiled from the equal-size mutant, with the same mtime the original now has.
    // Python would accept it for the original, so the unmodified tree would fail its own selection and every
    // mutation would be judged against bytecode of the wrong version. Verify must not read any cache.
    let orig = "def add(a, b):\n    return (a + b)\n";
    let mutant = "def add(a, b):\n    return (a - b)\n";
    let d = repo(&[
        ("pyproject.toml", "[project]\nname = \"calc\"\nversion = \"0\"\n"),
        ("app/__init__.py", ""),
        ("app/math.py", "def add(a, b):\n    return a + b\n"),
        ("tests/test_math.py", "import unittest\nfrom app.math import add\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(1, 2), 3)\n"),
    ]);
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("record").env("PYTHONDONTWRITEBYTECODE", "1").output().unwrap();
    assert!(o.status.success());
    let prefix = tempfile::tempdir().unwrap();
    let math = d.path().join("app/math.py");
    let at = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    let stamp = |text: &str| {
        std::fs::write(&math, text).unwrap();
        std::fs::File::options().write(true).open(&math).unwrap().set_modified(at).unwrap();
    };
    stamp(mutant);
    let made = Command::new("python3").current_dir(d.path()).args(["-c", "import app.math"]).env("PYTHONPYCACHEPREFIX", prefix.path()).env_remove("PYTHONDONTWRITEBYTECODE").output().unwrap();
    assert!(made.status.success());
    stamp(orig);
    let v = Command::new(env!("CARGO_BIN_EXE_trimtest"))
        .arg("--root")
        .arg(d.path())
        .args(["verify", "--json", "--mutations", "1"])
        .env_remove("PYTHONDONTWRITEBYTECODE")
        .env("PYTHONPYCACHEPREFIX", prefix.path())
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&v.stdout), String::from_utf8_lossy(&v.stderr));
    let j: serde_json::Value = serde_json::from_slice(&v.stdout).unwrap_or_else(|_| panic!("verify did not run:\n{text}"));
    assert_eq!(j["mutations"][0]["verdict"], "CAUGHT", "{text}");
}

#[test]
fn verify_discards_a_cache_left_in_its_own_prefix() {
    // A previous verify, or anything that compiled explicitly (`py_compile` writes despite
    // PYTHONDONTWRITEBYTECODE), may have left a cache under `.trimtest/verify-pycache`: it must not be read.
    let orig = "def add(a, b):\n    return (a + b)\n";
    let mutant = "def add(a, b):\n    return (a - b)\n";
    let d = repo(&[
        ("pyproject.toml", "[project]\nname = \"calc\"\nversion = \"0\"\n"),
        ("app/__init__.py", ""),
        ("app/math.py", "def add(a, b):\n    return a + b\n"),
        ("tests/test_math.py", "import unittest\nfrom app.math import add\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(1, 2), 3)\n"),
    ]);
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("record").env("PYTHONDONTWRITEBYTECODE", "1").output().unwrap();
    assert!(o.status.success());
    let prefix = d.path().join(".trimtest/verify-pycache");
    let math = d.path().join("app/math.py");
    let at = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    let stamp = |text: &str| {
        std::fs::write(&math, text).unwrap();
        std::fs::File::options().write(true).open(&math).unwrap().set_modified(at).unwrap();
    };
    stamp(mutant);
    let made = Command::new("python3")
        .current_dir(d.path())
        .args(["-c", "import py_compile; py_compile.compile('app/math.py')"])
        .env("PYTHONPYCACHEPREFIX", &prefix)
        .env_remove("PYTHONDONTWRITEBYTECODE")
        .output()
        .unwrap();
    assert!(made.status.success());
    assert!(prefix.exists(), "the stale cache is in place");
    stamp(orig);
    let v = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["verify", "--json", "--mutations", "1"]).env_remove("PYTHONDONTWRITEBYTECODE").output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&v.stdout), String::from_utf8_lossy(&v.stderr));
    let j: serde_json::Value = serde_json::from_slice(&v.stdout).unwrap_or_else(|_| panic!("verify did not run:\n{text}"));
    assert_eq!(j["mutations"][0]["verdict"], "CAUGHT", "{text}");
}

/// The files without a config that unittest's own search leaves out or cannot load, each run for real.
#[test]
fn unittest_files_of_a_project_without_a_config_all_run() {
    let case = |imports: &str, mark: &str| format!("import unittest\n{imports}\nclass T(unittest.TestCase):\n    def test_a(self):\n        print('ran-{mark}')\n");
    let files = [
        ("x/test_a.py", case("", "plain")),
        ("x/tests/test_my-bus.py", case("", "hyphen")),
        ("x/tests/test_r.py", case("from .helper import X", "relative")),
        ("x/tests/b_test.py", case("from helper import X", "beside")),
        ("x/tests/2d_test.py", case("", "digit")),
        ("x/tests/helper.py", "X = 1\n".to_string()),
        ("x/shared.py", "import unittest\nclass Base(unittest.TestCase):\n    def test_b(self):\n        print('ran-' + self.mark)\n".to_string()),
        ("x/test_inherits.py", "from shared import Base\nclass Child(Base):\n    mark = 'inherited'\ndel Base\n".to_string()),
        ("x/lone/test_support.py", "class Fake(dict):\n    pass\n".to_string()),
    ];
    let d = repo(&files.iter().map(|(f, t)| (*f, t.as_str())).collect::<Vec<_>>());
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("run").args(args).output().unwrap();
        (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    };
    let (ok, out) = run(&["--full"]);
    for mark in ["plain", "hyphen", "relative", "beside", "digit", "inherited"] {
        assert!(out.contains(&format!("ran-{mark}")), "{mark}: {out}");
    }
    assert!(ok, "a helper without tests is no failure: {out}");
}

/// pytest merges arguments that overlap, differently in each version: no file may be lost or run twice.
#[test]
fn pytest_runs_unittest_files_it_does_not_look_for_once() {
    let d = repo(&[
        ("x/test_a.py", "import unittest\nclass T(unittest.TestCase):\n    def test_a(self):\n        print('ran-a')\n"),
        ("x/testfoo.py", "import unittest\nclass T(unittest.TestCase):\n    def test_a(self):\n        print('ran-foo')\n"),
        ("x/sub/testbar.py", "import unittest\nclass T(unittest.TestCase):\n    def test_a(self):\n        print('ran-bar')\n"),
        ("x/test_b.py", "def test_f():\n    print('ran-b')\n"),
    ]);
    if !Command::new("python3").args(["-m", "pytest", "--version"]).output().is_ok_and(|o| o.status.success()) {
        eprintln!("skipped: no pytest");
        return;
    }
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["run", "--full"]).env("PYTEST_ADDOPTS", "-s").output().unwrap();
    let out = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    for mark in ["ran-a", "ran-foo", "ran-bar", "ran-b"] {
        assert_eq!(out.lines().filter(|l| l.split(' ').any(|w| w.trim_end_matches('.') == mark)).count(), 1, "{mark}: {out}");
    }
    assert!(o.status.success(), "{out}");
}
