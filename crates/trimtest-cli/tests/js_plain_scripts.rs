//! JavaScript tests without a runner (`node tests/a.js`) or without a package, selected and run with the real Node.
mod common;
use std::collections::BTreeMap;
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

fn git(d: &Path, args: &[&str]) {
    let o = Command::new("git").current_dir(d).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn commit(d: &Path) {
    git(d, &["init", "-q"]);
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "base"]);
}

fn json(d: &Path, args: &[&str]) -> serde_json::Value {
    let o = tm(d, args);
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&o.stderr)))
}

/// adapter name -> selected tests.
fn adapters(v: &serde_json::Value) -> BTreeMap<String, Vec<String>> {
    v["adapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            let mut t: Vec<String> = a["selected"].as_array().unwrap().iter().map(|s| s["test"].as_str().unwrap().to_string()).collect();
            t.sort();
            (a["adapter"].as_str().unwrap().to_string(), t)
        })
        .collect()
}

fn all_tests(d: &Path) -> BTreeMap<String, Vec<String>> {
    adapters(&json(d, &["select", "--full", "--json"]))
}

fn have_node() -> bool {
    let ok = Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        common::skip_or_fail("node", "no `node` on PATH");
    }
    ok
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_plain_script_is_selected_by_what_it_loads_and_fails_the_run_when_it_fails() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"scripts":{"test":"node tests/a.js && node tests/b.js --strict","bench":"node tests/bench.js"}}"#);
    write(p, "src/x.js", "exports.one = () => 1;\n");
    write(p, "src/y.js", "exports.two = () => 2;\n");
    write(p, "tests/a.js", "const assert = require('assert');\nassert.equal(require('../src/x').one(), 1);\n");
    write(p, "tests/b.js", "const assert = require('assert');\nassert.equal(process.argv[2], '--strict');\nassert.equal(require('../src/y').two(), 2);\n");
    write(p, "tests/bench.js", "require('../src/y').two();\n");
    commit(p);
    assert_eq!(all_tests(p), BTreeMap::from([("node-script".to_string(), names(&["tests/a.js", "tests/b.js"]))]));
    write(p, "src/y.js", "exports.two = () => 1 + 1;\n");
    assert_eq!(adapters(&json(p, &["select", "--base", "HEAD", "--json"]))["node-script"], ["tests/b.js"]);
    if !have_node() {
        return;
    }
    assert!(tm(p, &["run", "--base", "HEAD"]).status.success(), "the flag of the script is passed on");
    write(p, "src/y.js", "exports.two = () => 3;\n");
    assert!(!tm(p, &["run", "--base", "HEAD"]).status.success());
}

#[test]
fn node_test_files_without_a_package_are_selected_and_run() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, ".github/scripts/label.mjs", "export const label = () => 'a';\n");
    write(
        p,
        ".github/scripts/label.test.mjs",
        "import test from 'node:test';\nimport assert from 'node:assert';\nimport { label } from './label.mjs';\ntest('l', () => assert.equal(label(), 'a'));\n",
    );
    write(p, ".github/scripts/other.test.mjs", "import test from 'node:test';\ntest('o', () => {});\n");
    write(p, "web/package.json", "{}");
    commit(p);
    write(p, ".github/scripts/label.mjs", "export const label = () => 'b';\n");
    assert_eq!(adapters(&json(p, &["select", "--base", "HEAD", "--json"])), BTreeMap::from([("node-test@.github".to_string(), names(&[".github/scripts/label.test.mjs"]))]));
    if have_node() {
        assert!(!tm(p, &["run", "--base", "HEAD"]).status.success());
        git(p, &["checkout", "-q", "."]);
        assert!(tm(p, &["run", "--full"]).status.success());
    }
}
