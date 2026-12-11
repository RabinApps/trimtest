//! Regression tests for issue #46: non-code files (fixtures) that tests load by directory, path
//! prefix, or glob must select the tests that read them. A file no test references stays unobserved.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    d
}

/// `select --json` value after the edits were applied.
fn select_json(d: &TempDir) -> serde_json::Value {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--json"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Paths of the selected tests across all adapters.
fn selected(v: &serde_json::Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for a in v["adapters"].as_array().into_iter().flatten() {
        for t in a["selected"].as_array().into_iter().flatten() {
            if let Some(s) = t["test"].as_str() {
                out.insert(s.to_string());
            }
        }
    }
    out
}

fn unobserved(v: &serde_json::Value) -> BTreeSet<String> {
    v["unobserved"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const PYPROJECT: &str = "[project]\nname='x'\n";

/// The shared fixture set: two JSON files under `Tests/RelayContract/transcripts/`.
fn transcripts() -> Vec<(&'static str, &'static str)> {
    vec![("Tests/RelayContract/transcripts/01-run-lifecycle.json", "{\"a\": 1}\n"), ("Tests/RelayContract/transcripts/02-declines.json", "{\"b\": 2}\n")]
}

/// A fixture under `Tests/RelayContract/transcripts/` is read by directory: the test source names
/// the directory, not the file name.
#[test]
fn directory_referenced_fixture_selects_its_test() {
    let mut files = vec![("pyproject.toml", PYPROJECT), ("suites/test_relay.py", "import os\n\ndef test_relay():\n    os.listdir(\"Tests/RelayContract/transcripts/\")\n")];
    files.extend(transcripts());
    let d = repo(&files);
    write(d.path(), "Tests/RelayContract/transcripts/01-run-lifecycle.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("suites/test_relay.py"), "directory mention must select the test: {v}");
    assert!(!unobserved(&v).contains("Tests/RelayContract/transcripts/01-run-lifecycle.json"), "a linked fixture must not be unobserved: {v}");
}

/// A fixture is read by a glob: the test source has `transcripts/*.json`.
#[test]
fn glob_referenced_fixture_selects_its_test() {
    let mut files = vec![("pyproject.toml", PYPROJECT), ("suites/test_glob.py", "import glob\n\ndef test_glob():\n    glob.glob(\"Tests/RelayContract/transcripts/*.json\")\n")];
    files.extend(transcripts());
    let d = repo(&files);
    write(d.path(), "Tests/RelayContract/transcripts/01-run-lifecycle.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("suites/test_glob.py"), "glob mention must select the test: {v}");
    assert!(!unobserved(&v).contains("Tests/RelayContract/transcripts/01-run-lifecycle.json"), "a linked fixture must not be unobserved: {v}");
}

/// A fixture is read through a built path: the test source joins a directory and a name.
#[test]
fn built_path_referenced_fixture_selects_its_test() {
    let mut files = vec![("pyproject.toml", PYPROJECT), ("suites/test_built.py", "def test_built(name):\n    open(\"Tests/RelayContract/transcripts/\" + name)\n")];
    files.extend(transcripts());
    let d = repo(&files);
    write(d.path(), "Tests/RelayContract/transcripts/01-run-lifecycle.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("suites/test_built.py"), "built path must select the test: {v}");
    assert!(!unobserved(&v).contains("Tests/RelayContract/transcripts/01-run-lifecycle.json"), "a linked fixture must not be unobserved: {v}");
}

/// A fixture that no test references still lands in `unobserved`.
#[test]
fn unreferenced_fixture_stays_unobserved() {
    let d = repo(&[("pyproject.toml", PYPROJECT), ("suites/test_x.py", "def test_x():\n    pass\n"), ("misc/unreferenced.json", "{\"c\": 3}\n")]);
    write(d.path(), "misc/unreferenced.json", "{\"c\": 4}\n");
    let v = select_json(&d);
    assert_eq!(unobserved(&v), set(&["misc/unreferenced.json"]), "{v}");
    assert!(selected(&v).is_empty(), "no test may be selected for an unreferenced file: {v}");
}

/// A changed file under a directory that holds test sources selects the tests in that directory.
#[test]
fn file_under_a_test_directory_selects_that_directories_tests() {
    let d = repo(&[("pyproject.toml", PYPROJECT), ("Tests/RelayContract/test_dir.py", "def test_dir():\n    pass\n"), ("Tests/RelayContract/data/notes.json", "{\"n\": 1}\n")]);
    write(d.path(), "Tests/RelayContract/data/notes.json", "{\"n\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("Tests/RelayContract/test_dir.py"), "directory ownership must select the tests in that directory: {v}");
    assert!(!unobserved(&v).contains("Tests/RelayContract/data/notes.json"), "a linked fixture must not be unobserved: {v}");
}

/// One adapter's directory fallback must not hide another adapter's explicit reference.
#[test]
fn another_projects_reference_beats_the_directory_fallback() {
    let d = repo(&[
        ("a/pyproject.toml", PYPROJECT),
        ("a/test_one.py", "def test_one():\n    pass\n"),
        ("a/data/payload.json", "{\"a\": 1}\n"),
        ("b/pyproject.toml", PYPROJECT),
        ("b/test_two.py", "def test_two():\n    open(\"a/data/payload.json\")\n"),
    ]);
    write(d.path(), "a/data/payload.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["b/test_two.py"]), "{v}");
    assert!(unobserved(&v).is_empty(), "{v}");
}

/// Every adapter that names the file is selected, not only the first one.
#[test]
fn every_project_that_names_a_file_is_selected() {
    let d = repo(&[
        ("a/pyproject.toml", PYPROJECT),
        ("a/test_one.py", "def test_one():\n    open(\"a/data/payload.json\")\n"),
        ("a/data/payload.json", "{\"a\": 1}\n"),
        ("b/pyproject.toml", PYPROJECT),
        ("b/test_two.py", "def test_two():\n    open(\"a/data/payload.json\")\n"),
    ]);
    write(d.path(), "a/data/payload.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["a/test_one.py", "b/test_two.py"]), "{v}");
}

/// Multiplication is not a glob: it must not link every file, which would also hide the
/// directory fallback.
#[test]
fn multiplication_is_not_a_glob() {
    let d = repo(&[
        ("pyproject.toml", PYPROJECT),
        ("suites/test_math.py", "def test_math():\n    assert 2 * 3\n"),
        ("fixtures/test_real.py", "def test_real():\n    pass\n"),
        ("fixtures/payload.json", "{\"a\": 1}\n"),
    ]);
    write(d.path(), "fixtures/payload.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["fixtures/test_real.py"]), "{v}");
}

/// A closing block comment is not a glob.
#[test]
fn comment_closer_is_not_a_glob() {
    let d = repo(&[("pyproject.toml", PYPROJECT), ("suites/test_c.py", "def test_c():\n    pass  # */\n"), ("misc/deep/other.json", "{\"c\": 3}\n")]);
    write(d.path(), "misc/deep/other.json", "{\"c\": 4}\n");
    let v = select_json(&d);
    assert!(selected(&v).is_empty(), "{v}");
    assert_eq!(unobserved(&v), set(&["misc/deep/other.json"]), "{v}");
}

/// A glob or a longer name under `t/` is not a reference to all of `t/`.
#[test]
fn a_path_inside_a_directory_does_not_link_the_whole_directory() {
    let d = repo(&[("pyproject.toml", PYPROJECT), ("suites/test_t.py", "def test_t():\n    glob(\"t/run-*.json\")\n    open(\"t/_one.json\")\n"), ("t/two.json", "{\"a\": 1}\n")]);
    write(d.path(), "t/two.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).is_empty(), "{v}");
    assert_eq!(unobserved(&v), set(&["t/two.json"]), "{v}");
}

/// `data/` is not a mention of the directory `a`.
#[test]
fn a_directory_name_inside_a_longer_name_is_not_a_mention() {
    let d = repo(&[("pyproject.toml", PYPROJECT), ("suites/test_d.py", "def test_d():\n    open('data/')\n"), ("a/x.json", "{\"a\": 1}\n")]);
    write(d.path(), "a/x.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert!(selected(&v).is_empty(), "{v}");
    assert_eq!(unobserved(&v), set(&["a/x.json"]), "{v}");
}

/// Globs behind a prefix that cannot be resolved, or in a backtick string, still link.
#[test]
fn prefixed_and_backtick_globs_still_link() {
    for src in ["$ROOT/t/*.json", "x = base + \"/t/*.json\"", "x = f\"{base}/t/*.json\"", "x = `t/*.json`", "cat t/*.json|wc"] {
        let test = format!("def test_g():\n    pass\n# {src}\n");
        let d = repo(&[("pyproject.toml", PYPROJECT), ("suites/test_g.py", &test), ("t/two.json", "{\"a\": 1}\n")]);
        write(d.path(), "t/two.json", "{\"a\": 2}\n");
        let v = select_json(&d);
        assert_eq!(selected(&v), set(&["suites/test_g.py"]), "{src}: {v}");
    }
}

/// A `.sql` file the SQL adapter tracks but none of its tests reaches is not linked by that alone:
/// another project's directory fallback still applies.
#[test]
fn unreached_shared_data_file_still_gets_the_directory_fallback() {
    let d = repo(&[("pyproject.toml", PYPROJECT), ("db/test_load.py", "def test_load():\n    pass\n"), ("db/seed.sql", "select 1;\n"), ("tests/other_test.sql", "select 3;\n")]);
    write(d.path(), "db/seed.sql", "select 2;\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("db/test_load.py"), "{v}");
    assert!(!unobserved(&v).contains("db/seed.sql"), "{v}");
}

/// A character class or brace alternation under `t/` is a glob, not a reference to all of `t/`.
#[test]
fn a_class_or_brace_glob_does_not_link_the_whole_directory() {
    for pattern in ["t/[ab].json", "t/{a,b}.json"] {
        let test = format!("def test_glob():\n    glob(\"{pattern}\")\n");
        let d = repo(&[("pyproject.toml", PYPROJECT), ("suites/test_glob.py", &test), ("t/test_real.py", "def test_real():\n    pass\n"), ("t/c.json", "{\"a\": 1}\n")]);
        write(d.path(), "t/c.json", "{\"a\": 2}\n");
        let v = select_json(&d);
        assert_eq!(selected(&v), set(&["t/test_real.py"]), "{pattern}: {v}");
    }
}

/// A quoted glob is one pattern: its `*.json` tail must not match files elsewhere and so hide the
/// directory fallback.
#[test]
fn a_fragment_of_a_quoted_glob_is_not_a_pattern() {
    let d = repo(&[
        ("pyproject.toml", PYPROJECT),
        ("suites/test_glob.py", "def test_glob():\n    glob(\"t/{a,b}*.json\")\n"),
        ("cases/test_real.py", "def test_real():\n    pass\n"),
        ("cases/foo.json", "{\"a\": 1}\n"),
    ]);
    write(d.path(), "cases/foo.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["cases/test_real.py"]), "{v}");
}

/// A shared `.sql` file that a test selects by naming its directory is traced, not unobserved.
#[test]
fn a_mentioned_shared_data_file_is_not_unobserved() {
    let d = repo(&[("pyproject.toml", PYPROJECT), ("suites/test_seed.py", "def test_seed():\n    load(\"db/\")\n"), ("db/seed.sql", "select 1;\n"), ("tests/other_test.sql", "select 3;\n")]);
    write(d.path(), "db/seed.sql", "select 2;\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("suites/test_seed.py"), "{v}");
    assert!(!unobserved(&v).contains("db/seed.sql"), "{v}");
}

/// A class or brace glob with no `*` or `?`, written without quotes, still links the files it
/// matches and no others.
#[test]
fn a_bare_class_or_brace_glob_links_what_it_matches() {
    for src in ["Dir.glob(%w(t/[ab].json))", "Dir.glob(%w[t/[ab].json])", "ls t/{a,b}.json"] {
        let test = format!("def test_g():\n    pass\n# {src}\n");
        let files =
            [("pyproject.toml", PYPROJECT), ("suites/test_g.py", test.as_str()), ("t/test_real.py", "def test_real():\n    pass\n"), ("t/a.json", "{\"a\": 1}\n"), ("t/c.json", "{\"c\": 1}\n")];
        for (changed, expected) in [("t/a.json", "suites/test_g.py"), ("t/c.json", "t/test_real.py")] {
            let d = repo(&files);
            write(d.path(), changed, "{\"z\": 2}\n");
            let v = select_json(&d);
            assert_eq!(selected(&v), set(&[expected]), "{src}, {changed}: {v}");
        }
    }
}

/// `{a,b}/` is an alternation, not an unresolved prefix: `{a,b}/t/*.json` does not read `t/`.
#[test]
fn a_leading_alternation_is_not_stripped_from_a_glob() {
    let d = repo(&[
        ("pyproject.toml", PYPROJECT),
        ("suites/test_g.py", "def test_g():\n    pass\n# ls {a,b}/t/*.json\n"),
        ("t/test_real.py", "def test_real():\n    pass\n"),
        ("t/payload.json", "{\"a\": 1}\n"),
    ]);
    write(d.path(), "t/payload.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["t/test_real.py"]), "{v}");
}

/// `*` crosses directories in some libraries and not in others. Such a match selects the test, but
/// it is only a maybe, so the directory fallback still applies and the file stays unobserved
/// without one.
#[test]
fn a_glob_match_across_directories_does_not_replace_the_directory_fallback() {
    let files = [("pyproject.toml", PYPROJECT), ("suites/test_g.py", "def test_g():\n    glob(\"t/*.json\")\n"), ("t/sub/payload.json", "{\"a\": 1}\n")];
    let mut with_owner = files.to_vec();
    with_owner.push(("t/sub/test_real.py", "def test_real():\n    pass\n"));
    let d = repo(&with_owner);
    write(d.path(), "t/sub/payload.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["suites/test_g.py", "t/sub/test_real.py"]), "{v}");
    assert!(unobserved(&v).is_empty(), "{v}");

    let d = repo(&files);
    write(d.path(), "t/sub/payload.json", "{\"a\": 2}\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["suites/test_g.py"]), "{v}");
    assert_eq!(unobserved(&v), set(&["t/sub/payload.json"]), "{v}");
}

/// Select after changing `changed`, with a reader test, and with or without a test that shares the
/// file's directory.
fn maybe_link(reader: &str, changed: &str) {
    let src = format!("def test_g():\n    {reader}\n");
    let owner = format!("{}/test_real.py", changed.rsplit_once('/').unwrap().0);
    let files = [("pyproject.toml", PYPROJECT), ("suites/test_g.py", src.as_str()), (changed, "{\"a\": 1}\n")];
    let mut with_owner = files.to_vec();
    with_owner.push((owner.as_str(), "def test_real():\n    pass\n"));
    let d = repo(&with_owner);
    write(d.path(), changed, "{\"a\": 2}\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["suites/test_g.py", owner.as_str()]), "{reader}: {v}");
    let d = repo(&files);
    write(d.path(), changed, "{\"a\": 2}\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["suites/test_g.py"]), "{reader}: {v}");
    assert_eq!(unobserved(&v), set(&[changed]), "{reader}: {v}");
}

/// `*.json` with no directory says nothing about which `.json` files are read.
#[test]
fn a_glob_without_a_directory_does_not_replace_the_directory_fallback() {
    maybe_link("glob(os.path.join(tmp, \"*.json\"))", "fixtures/payload.json");
}

/// `data.json` contains `a.json` but is not a mention of it.
#[test]
fn a_name_inside_a_longer_name_does_not_replace_the_directory_fallback() {
    maybe_link("open(\"data.json\")", "t/a.json");
    maybe_link("open(\"t/a.jsonl\")", "t/a.json");
}

/// A group this scanner does not understand may be a glob, so it does not trace the directory.
#[test]
fn an_unrecognized_group_does_not_replace_the_directory_fallback() {
    for pattern in ["t/{a,{b,c}}.json", "t/[._]x.json"] {
        maybe_link(&format!("glob(\"{pattern}\")"), "t/z.json");
    }
}

/// `{a,b}/t/` names `a/t/` and `b/t/`: it does not trace the root `t/`.
#[test]
fn a_directory_behind_a_glob_prefix_does_not_replace_the_directory_fallback() {
    for prefix in ["{a,b}", "[ab]", "*"] {
        maybe_link(&format!("glob(\"{prefix}/t/\")"), "t/z.json");
    }
}

/// Alternatives that hold paths are a glob too, not a mention of all of `t/`.
#[test]
fn alternatives_with_paths_do_not_trace_the_whole_directory() {
    maybe_link("glob(\"t/{a/sub,b/sub}/*.json\")", "t/c.json");
}

/// `{ROOT}/` may point anywhere: what follows it is not surely the `t/` of this repository.
#[test]
fn a_match_behind_an_unknown_prefix_does_not_replace_the_directory_fallback() {
    for reader in ["glob(f\"{ROOT}/t/*.json\")", "glob(base + \"/t/*.json\")", "run(\"$ROOT/t/\")", "listdir(f\"{ROOT}/t/\")", "listdir(\"../t/\")"] {
        maybe_link(reader, "t/payload.json");
    }
}
