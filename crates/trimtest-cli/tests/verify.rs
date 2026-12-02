//! `trimtest verify` through the real `node:test` runner (needs only `node` 22+; skipped without it).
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
const ADD_TEST: &str = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/math');\ntest('add', () => assert.strictEqual(add(1, 2), 3));\n";

fn recorded(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let o = tm(d.path(), &["record"]);
    assert!(o.status.success(), "{}", out(&o));
    d
}

fn verdicts(v: &serde_json::Value) -> Vec<String> {
    v["mutations"].as_array().unwrap().iter().map(|m| m["verdict"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_mutation_the_selected_test_covers_is_caught_and_the_tree_is_restored() {
    if !node_ok() {
        return;
    }
    let d = recorded(&[("package.json", PKG), ("src/math.js", MATH), ("test/add.test.js", ADD_TEST)]);
    // A user edit that stays uncommitted: it must survive verification byte for byte.
    let edited = "function add(a, b) { return a + b + 0; }\nmodule.exports = { add };\n";
    write(d.path(), "src/math.js", edited);
    let o = tm(d.path(), &["verify", "--json", "--mutations", "3"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let got = verdicts(&v);
    assert!(!got.is_empty() && got.iter().all(|x| x == "CAUGHT"), "{got:?}");
    assert_eq!(std::fs::read_to_string(d.path().join("src/math.js")).unwrap(), edited, "the user's edit is put back");
    assert!(!d.path().join(".trimtest/lastfailed.json").exists(), "no leftover failed-test record");
}

#[test]
fn a_mutation_only_a_test_trimtest_cannot_trace_catches_is_a_miss() {
    if !node_ok() {
        return;
    }
    // `rate.test.js` imports rate.js but checks nothing the change touches. `legacy/rate.test.js` checks it, but
    // `ignore` hides that directory from trimtest while `node --test` still discovers it, so only the full suite
    // notices the mutation: exactly the gap `verify` exists to expose.
    let rate = "exports.rate = (a, b) => a + b;\n";
    let rate_test = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { rate } = require('../src/rate');\ntest('rate exists', () => assert.strictEqual(typeof rate, 'function'));\n";
    let legacy = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { rate } = require('../src/rate');\ntest('rate adds', () => assert.strictEqual(rate(1, 2), 3));\n";
    let d = recorded(&[("package.json", PKG), ("trimtest.toml", "ignore = [\"legacy/**\"]\n"), ("src/rate.js", rate), ("test/rate.test.js", rate_test), ("legacy/rate.test.js", legacy)]);
    let edited = "exports.rate = (a, b) => a + b + 0;\n";
    write(d.path(), "src/rate.js", edited);
    let o = tm(d.path(), &["verify", "--json", "--mutations", "3"]);
    let text = out(&o);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{text}"));
    assert!(verdicts(&v).contains(&"MISS".to_string()), "{text}");
    assert_eq!(o.status.code(), Some(4), "a miss exits 4: {text}");
    assert_eq!(std::fs::read_to_string(d.path().join("src/rate.js")).unwrap(), edited, "the tree is restored even after a miss");
}

#[test]
fn nothing_changed_means_nothing_to_verify() {
    if !node_ok() {
        return;
    }
    let d = recorded(&[("package.json", PKG), ("src/math.js", MATH), ("test/add.test.js", ADD_TEST)]);
    let o = tm(d.path(), &["verify"]);
    assert_eq!(o.status.code(), Some(0), "{}", out(&o));
    assert!(out(&o).contains("nothing to verify"), "{}", out(&o));
}

#[test]
fn verify_refuses_when_the_selected_tests_already_fail() {
    if !node_ok() {
        return;
    }
    let d = recorded(&[("package.json", PKG), ("src/math.js", MATH), ("test/add.test.js", ADD_TEST)]);
    let broken = "function add(a, b) { return a + b + 1; }\nmodule.exports = { add };\n";
    write(d.path(), "src/math.js", broken);
    let o = tm(d.path(), &["verify"]);
    assert_eq!(o.status.code(), Some(2), "{}", out(&o));
    assert!(out(&o).contains("unmodified tree"), "{}", out(&o));
    assert_eq!(std::fs::read_to_string(d.path().join("src/math.js")).unwrap(), broken);
}

#[cfg(unix)]
#[test]
fn ctrl_c_puts_the_original_file_back() {
    if !node_ok() {
        return;
    }
    // The test hangs when the code is mutated, so verify is busy inside a runner while the file is mutated.
    let hang = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/math');\ntest('add', () => { if (add(1, 2) !== 3) { Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 60000); } assert.strictEqual(add(1, 2), 3); });\n";
    let d = recorded(&[("package.json", PKG), ("src/math.js", MATH), ("test/add.test.js", hang)]);
    let edited = "function add(a, b) { return a + b + 0; }\nmodule.exports = { add };\n";
    write(d.path(), "src/math.js", edited);
    let mut child = Command::new(env!("CARGO_BIN_EXE_trimtest"))
        .arg("--root")
        .arg(d.path())
        .args(["verify", "--mutations", "1"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while std::fs::read_to_string(d.path().join("src/math.js")).unwrap() == edited {
        assert!(start.elapsed().as_secs() < 60, "the mutation never appeared");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Let the runner start, then interrupt like a terminal would.
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert!(Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(130));
    assert_eq!(std::fs::read_to_string(d.path().join("src/math.js")).unwrap(), edited, "the original is back after Ctrl-C");
}
