//! Flaky-test retries, history and quarantine, through the real `node:test` runner (needs only `node` 22+).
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
    let major = Command::new("node")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().trim_start_matches('v').split('.').next()?.parse::<u32>().ok());
    if major.map(|m| m < 22).unwrap_or(true) {
        common::skip_or_fail("node22", "node 22+ not available");
        return false;
    }
    true
}

const PKG: &str = r#"{"name":"n","private":true,"scripts":{"test":"node --test"}}"#;
const MATH: &str = "function add(a, b) { return a + b; }\nmodule.exports = { add };\n";
const MATH2: &str = "function add(a, b) { return a + b + 0; }\nmodule.exports = { add };\n";

/// A test that fails its first `fails` invocations and passes afterwards; the invocation count lives in `state`
/// (outside the repository, so it never counts as a change).
fn flaky_test(state: &Path, fails: u32) -> String {
    format!(
        "const test = require('node:test');\nconst assert = require('node:assert');\nconst fs = require('node:fs');\nconst {{ add }} = require('../src/math');\n\
         const f = {:?};\nlet n = 0;\ntry {{ n = Number(fs.readFileSync(f, 'utf8')); }} catch (e) {{}}\nfs.writeFileSync(f, String(n + 1));\n\
         test('flaky', () => assert.ok(add(1, 2) === 3 && n >= {fails}));\n",
        state.to_string_lossy()
    )
}

fn invocations(state: &Path) -> u32 {
    std::fs::read_to_string(state).map(|s| s.trim().parse().unwrap()).unwrap_or(0)
}

/// A repo with one flaky test (`test/a.test.js`), recorded, then `src/math.js` edited so the test is selected.
fn repo(fails: u32, toml: &str) -> (tempfile::TempDir, tempfile::TempDir) {
    let state = tempfile::tempdir().unwrap();
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "package.json", PKG);
    write(d.path(), "src/math.js", MATH);
    write(d.path(), "test/a.test.js", &flaky_test(&state.path().join("a"), fails));
    if !toml.is_empty() {
        write(d.path(), "trimtest.toml", toml);
    }
    let o = tm(d.path(), &["record"]);
    assert!(o.status.success(), "{}", out(&o));
    write(d.path(), "src/math.js", MATH2);
    (d, state)
}

fn history(d: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(d.join(".trimtest/history.json")).expect("history.json is written")).unwrap()
}

fn entry(h: &serde_json::Value, test: &str) -> serde_json::Value {
    h["tests"][test].clone()
}

#[test]
fn without_retries_a_flaky_failure_still_fails_the_run_and_is_recorded() {
    if !node_ok() {
        return;
    }
    let (d, _s) = repo(1, "");
    let o = tm(d.path(), &["run"]);
    assert_eq!(o.status.code(), Some(1), "{}", out(&o));
    assert!(!out(&o).contains("FLAKY"), "{}", out(&o));
    let e = entry(&history(d.path()), "test/a.test.js");
    assert_eq!((e["runs"].as_u64(), e["fails"].as_u64(), e["flaky_passes"].as_u64()), (Some(1), Some(1), Some(0)));
}

#[test]
fn a_test_that_passes_on_retry_is_flaky_printed_recorded_and_counts_as_passed() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(1, "");
    let o = tm(d.path(), &["run", "--retries", "2"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert!(out(&o).contains("FLAKY") && out(&o).contains("test/a.test.js") && out(&o).contains("retry 1"), "{}", out(&o));
    assert_eq!(invocations(&s.path().join("a")), 2);
    let e = entry(&history(d.path()), "test/a.test.js");
    assert_eq!(e["flaky_passes"].as_u64(), Some(1), "{e}");
    assert!(e["last_flaky"].as_u64().unwrap() > 0);
    // It passed, so it is not remembered as failed.
    assert!(!std::fs::read_to_string(d.path().join(".trimtest/lastfailed.json")).unwrap().contains("a.test.js"));
}

#[test]
fn retries_from_the_config_behave_like_the_flag() {
    if !node_ok() {
        return;
    }
    let (d, _s) = repo(1, "[flaky]\nretries = 1\n");
    let o = tm(d.path(), &["run"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert!(out(&o).contains("FLAKY"), "{}", out(&o));
}

#[test]
fn a_test_that_fails_every_attempt_is_a_real_failure() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(99, "");
    let o = tm(d.path(), &["run", "--retries", "2"]);
    assert_eq!(o.status.code(), Some(1), "{}", out(&o));
    assert!(!out(&o).contains("FLAKY"), "{}", out(&o));
    assert_eq!(invocations(&s.path().join("a")), 3, "one run plus two retries");
    assert!(std::fs::read_to_string(d.path().join(".trimtest/lastfailed.json")).unwrap().contains("a.test.js"));
}

#[test]
fn a_quarantined_test_still_runs_and_its_failure_does_not_fail_the_run_but_is_loud() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(99, "[flaky]\nquarantine = [\"test/a.*\"]\n");
    let o = tm(d.path(), &["run"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert!(out(&o).contains("QUARANTINED FAILURE") && out(&o).contains("test/a.test.js"), "{}", out(&o));
    assert!(out(&o).contains("1 quarantined failure"), "{}", out(&o));
    assert_eq!(invocations(&s.path().join("a")), 1, "a quarantined test is still selected and run");
}

#[test]
fn quarantine_only_covers_the_matching_tests() {
    if !node_ok() {
        return;
    }
    let (d, s) = repo(99, "[flaky]\nquarantine = [\"test/a.*\"]\n");
    // A second, unquarantined test that really fails.
    write(d.path(), "test/b.test.js", &flaky_test(&s.path().join("b"), 99));
    write(d.path(), "src/math.js", MATH);
    let o = tm(d.path(), &["record"]);
    assert!(o.status.success(), "{}", out(&o));
    write(d.path(), "src/math.js", MATH2);
    let o = tm(d.path(), &["run"]);
    assert_eq!(o.status.code(), Some(1), "an unquarantined failure still fails the run: {}", out(&o));
    assert!(out(&o).contains("QUARANTINED FAILURE"), "{}", out(&o));
}

#[test]
fn a_corrupt_history_never_blocks_a_run() {
    if !node_ok() {
        return;
    }
    let (d, _s) = repo(0, "");
    write(d.path(), ".trimtest/history.json", "{ not json");
    let o = tm(d.path(), &["run"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert_eq!(entry(&history(d.path()), "test/a.test.js")["runs"].as_u64(), Some(1), "rewritten from empty");
}

#[test]
fn a_bad_quarantine_glob_is_a_config_error() {
    if !node_ok() {
        return;
    }
    let (d, _s) = repo(0, "");
    write(d.path(), "trimtest.toml", "[flaky]\nquarantine = [\"a/[b\"]\n");
    let o = tm(d.path(), &["run"]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
}

#[test]
fn quarantine_after_suggests_but_never_edits_the_config() {
    if !node_ok() {
        return;
    }
    let toml = "[flaky]\nretries = 1\nquarantine_after = 1\n";
    let (d, _s) = repo(1, toml);
    let o = tm(d.path(), &["run"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert!(out(&o).contains("consider quarantining") && out(&o).contains("test/a.test.js"), "{}", out(&o));
    assert_eq!(std::fs::read_to_string(d.path().join("trimtest.toml")).unwrap(), toml);
}

#[test]
fn verify_ignores_quarantine_and_retries_so_a_catch_is_never_masked() {
    if !node_ok() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let t = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/math');\ntest('add', () => assert.strictEqual(add(1, 2), 3));\n";
    write(d.path(), "package.json", PKG);
    write(d.path(), "src/math.js", MATH);
    write(d.path(), "test/add.test.js", t);
    write(d.path(), "trimtest.toml", "[flaky]\nretries = 3\nquarantine = [\"test/**\"]\n");
    assert!(tm(d.path(), &["record"]).status.success());
    write(d.path(), "src/math.js", MATH2);
    let o = tm(d.path(), &["verify", "--json", "--mutations", "3"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let got: Vec<String> = v["mutations"].as_array().unwrap().iter().map(|m| m["verdict"].as_str().unwrap().to_string()).collect();
    assert!(!got.is_empty() && got.iter().all(|x| x == "CAUGHT"), "{got:?}");
}
