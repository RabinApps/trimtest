//! Result reuse cache (`[cache] reuse_results` / `run --reuse-results`), through the real `node:test` runner
//! (needs only `node` 22+). A unit whose recorded closure is unchanged and that already passed under the same
//! inputs is not run again; everything else runs.
mod common;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

fn out(o: &std::process::Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn node_ok() -> bool {
    let major = Command::new("node").arg("--version").output().ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().trim_start_matches('v').split('.').next()?.parse::<u32>().ok());
    if major.map(|m| m < 22).unwrap_or(true) {
        common::skip_or_fail("node22", "node 22+ not available");
        return false;
    }
    true
}

const PKG: &str = r#"{"name":"n","private":true,"scripts":{"test":"node --test"}}"#;
const MATH: &str = "function add(a, b) { return a + b; }\nmodule.exports = { add };\n";
const MATH2: &str = "function add(a, b) { return a + b + 0; }\nmodule.exports = { add };\n";
const MATH3: &str = "function add(a, b) { return a + b + 0 + 0; }\nmodule.exports = { add };\n";

/// Counts its own runs in `state/a` (outside the repository, so it never counts as a change) and fails while
/// `state/fail` exists.
fn counting_test(state: &Path) -> String {
    format!(
        "const test = require('node:test');\nconst assert = require('node:assert');\nconst fs = require('node:fs');\nconst {{ add }} = require('../src/math');\n\
         const f = {:?};\nlet n = 0;\ntry {{ n = Number(fs.readFileSync(f, 'utf8')); }} catch (e) {{}}\nfs.writeFileSync(f, String(n + 1));\n\
         test('counted', () => assert.ok(add(1, 2) === 3 && !fs.existsSync({:?})));\n",
        state.join("a").to_string_lossy(),
        state.join("fail").to_string_lossy()
    )
}

fn runs(state: &Path) -> u32 {
    std::fs::read_to_string(state.join("a")).map(|s| s.trim().parse().unwrap()).unwrap_or(0)
}

/// A recorded repo (`record --coverage` unless `coverage` is false), then `src/math.js` edited so the test is
/// selected by the change. The state directory holds the run counter.
fn repo(coverage: bool, toml: &str) -> (tempfile::TempDir, tempfile::TempDir) {
    let state = tempfile::tempdir().unwrap();
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "package.json", PKG);
    write(d.path(), "src/math.js", MATH);
    write(d.path(), "test/a.test.js", &counting_test(state.path()));
    if !toml.is_empty() {
        write(d.path(), "trimtest.toml", toml);
    }
    let args: &[&str] = if coverage { &["record", "--coverage"] } else { &["record"] };
    let o = tm(d.path(), args);
    assert!(o.status.success(), "{}", out(&o));
    // Recording runs the test too: start counting from the next run.
    let _ = std::fs::remove_file(state.path().join("a"));
    write(d.path(), "src/math.js", MATH2);
    (d, state)
}

fn results_text(d: &Path) -> String {
    std::fs::read_to_string(d.join(".trimtest/results.json")).unwrap_or_default()
}

#[test]
fn unchanged_closure_is_skipped_on_second_run() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(true, "");
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert_eq!(runs(s.path()), 1);
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert_eq!(runs(s.path()), 1, "same inputs passed before: not run again\n{}", out(&o));
    assert!(out(&o).contains("test/a.test.js"), "skipped units still appear in the selection\n{}", out(&o));
    assert!(out(&o).contains("cached (same inputs passed at"), "{}", out(&o));
}

#[test]
fn changing_a_leaf_file_in_the_closure_runs_the_unit_again() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(true, "");
    assert_eq!(tm(d.path(), &["run", "--reuse-results"]).status.code(), Some(0));
    assert_eq!(runs(s.path()), 1);
    write(d.path(), "src/math.js", MATH3);
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert_eq!(runs(s.path()), 2, "{}", out(&o));
    assert!(!out(&o).contains("cached (same inputs"), "{}", out(&o));
}

#[test]
fn a_unit_with_no_recording_is_never_skipped() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(false, "");
    assert_eq!(tm(d.path(), &["run", "--reuse-results"]).status.code(), Some(0));
    assert_eq!(tm(d.path(), &["run", "--reuse-results"]).status.code(), Some(0));
    assert_eq!(runs(s.path()), 2, "no recording: every run executes the unit");
}

#[test]
fn a_corrupt_cache_file_means_nothing_is_skipped() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(true, "");
    assert_eq!(tm(d.path(), &["run", "--reuse-results"]).status.code(), Some(0));
    write(d.path(), ".trimtest/results.json", "{ not json");
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert_eq!(o.status.code(), Some(0), "a corrupt cache is not an error\n{}", out(&o));
    assert_eq!(runs(s.path()), 2, "{}", out(&o));
    assert!(!out(&o).contains("cached (same inputs"), "{}", out(&o));
}

#[test]
fn a_failed_unit_is_never_cached() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(true, "");
    std::fs::write(s.path().join("fail"), "").unwrap();
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert_eq!(o.status.code(), Some(1), "{}", out(&o));
    assert!(!results_text(d.path()).contains("test/a.test.js"), "a failure must not be stored: {}", results_text(d.path()));
    // Failing again with the same inputs is still a run, not a skip.
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert_eq!(o.status.code(), Some(1), "{}", out(&o));
    assert_eq!(runs(s.path()), 2);
    std::fs::remove_file(s.path().join("fail")).unwrap();
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert_eq!(runs(s.path()), 3);
    assert!(results_text(d.path()).contains("test/a.test.js"), "the pass is stored");
}

#[test]
fn off_by_default_and_on_with_the_config_table() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(true, "");
    assert_eq!(tm(d.path(), &["run"]).status.code(), Some(0));
    assert_eq!(tm(d.path(), &["run"]).status.code(), Some(0));
    assert_eq!(runs(s.path()), 2, "without the opt-in nothing is skipped");
    assert!(!results_text(d.path()).contains("test/a.test.js"), "and nothing is stored");

    let (d, s) = repo(true, "[cache]\nreuse_results = true\n");
    assert_eq!(tm(d.path(), &["run"]).status.code(), Some(0));
    let o = tm(d.path(), &["run"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert_eq!(runs(s.path()), 1, "trimtest.toml [cache] reuse_results enables it");
}

/// A test selected through a `[map]` rule does not execute the mapped file, so its recorded closure says nothing
/// about it. Reuse must not skip it: the key of the test's own closure is the same before and after the mapped
/// file changes, and a skip there would hide a selection that is correct.
#[test]
fn a_unit_selected_by_a_map_rule_is_never_skipped() {
    if !node_ok() {
        return;
    }
    let state = tempfile::tempdir().unwrap();
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "package.json", PKG);
    write(d.path(), "src/math.js", MATH);
    write(d.path(), "lib/other.js", "module.exports = 1;\n");
    write(d.path(), "test/a.test.js", &counting_test(state.path()));
    write(d.path(), "trimtest.toml", "[map]\n\"lib/**\" = [\"test/a.test.js\"]\n");
    let o = tm(d.path(), &["record", "--coverage"]);
    assert!(o.status.success(), "{}", out(&o));
    let _ = std::fs::remove_file(state.path().join("a"));

    write(d.path(), "lib/other.js", "module.exports = 2;\n");
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert_eq!(runs(state.path()), 1, "the map rule selects the test on the first change\n{}", out(&o));

    write(d.path(), "lib/other.js", "module.exports = 3;\n");
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert_eq!(runs(state.path()), 2, "the mapped file changed again: the test must run\n{}", out(&o));
    assert!(!out(&o).contains("cached (same inputs"), "{}", out(&o));
}

/// A data file the test could read at run time is not in its closure, but it is an input all the same: editing it
/// must run the unit again instead of replaying the old pass.
#[test]
fn editing_an_untracked_data_file_runs_the_unit_again() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(true, "");
    write(d.path(), "data/x.json", "{\"a\":1}\n");
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert!(matches!(o.status.code(), Some(0 | 3)), "{}", out(&o));
    assert_eq!(runs(s.path()), 1);
    write(d.path(), "data/x.json", "{\"a\":2}\n");
    let o = tm(d.path(), &["run", "--reuse-results"]);
    assert!(matches!(o.status.code(), Some(0 | 3)), "{}", out(&o));
    assert_eq!(runs(s.path()), 2, "a changed data file must invalidate the cached pass\n{}", out(&o));
}
