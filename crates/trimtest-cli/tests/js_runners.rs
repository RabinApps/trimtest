//! Mocha, `node:test`, Bun and Deno through their real runners. Each test skips when its tool is missing:
//!   node:test   needs only `node` on PATH (22+; always runs where node exists)
//!   TRIMTEST_MOCHA_DIR=/path/with/node_modules (mocha)
//!   TRIMTEST_BUN_BIN=/dir/containing/bun   (or `bun` on PATH)
//!   TRIMTEST_DENO_BIN=/dir/containing/deno (or `deno` on PATH)
//! Cypress and WebdriverIO need a browser; they are covered by adapter unit tests only.
mod common;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn path_env() -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = ["TRIMTEST_BUN_BIN", "TRIMTEST_DENO_BIN"].into_iter().filter_map(std::env::var_os).map(PathBuf::from).collect();
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(dirs).unwrap()
}

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false)
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).env("PATH", path_env()).arg("--root").arg(d).args(args).output().unwrap()
}

fn out(o: &std::process::Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn selected(d: &Path) -> BTreeSet<String> {
    let o = tm(d, &["select", "--paths"]);
    assert!(o.status.success(), "{}", out(&o));
    String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn node_major() -> Option<u32> {
    let o = Command::new("node").arg("--version").output().ok()?;
    String::from_utf8_lossy(&o.stdout).trim().trim_start_matches('v').split('.').next()?.parse().ok()
}

const MATH: &str = "function add(a, b) { return a + b; }\nfunction mul(a, b) { return a * b; }\nmodule.exports = { add, mul };\n";

#[test]
fn node_test_recording_selects_by_executed_function_and_runs_escaped_paths() {
    // `node --test` takes glob arguments from Node 21; the recorded tier needs nothing else.
    if node_major().map(|m| m < 22).unwrap_or(true) {
        common::skip_or_fail("node22", "node 22+ not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"n","private":true,"scripts":{"test":"node --test"}}"#);
    write(p, "src/math.js", MATH);
    write(
        p,
        "test/add.test.js",
        "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/math');\ntest('add', () => assert.strictEqual(add(1, 2), 3));\n",
    );
    write(
        p,
        "test/[id].test.js",
        "const test = require('node:test');\nconst assert = require('node:assert');\nconst { mul } = require('../src/math');\ntest('mul', () => assert.strictEqual(mul(2, 3), 6));\n",
    );
    write(p, "test/other.test.js", "const test = require('node:test');\ntest('other', () => {});\n");
    let o = tm(p, &["record", "--coverage"]);
    assert!(o.status.success() && out(&o).contains("3 measured"), "{}", out(&o));
    // Only `add` breaks: just the test that executes it is selected, and it fails.
    write(p, "src/math.js", &MATH.replace("a + b", "a - b"));
    assert_eq!(selected(p), set(&["test/add.test.js"]));
    assert_eq!(tm(p, &["run"]).status.code(), Some(1), "a failing selected test fails the run");
    write(p, "src/math.js", MATH);
    assert_eq!(tm(p, &["run"]).status.code(), Some(0), "fixed: the previously failing test passes again");
    // `mul` breaks: the bracketed file name must reach node as a literal path (not a glob) and fail.
    write(p, "src/math.js", &MATH.replace("a * b", "a + b"));
    assert_eq!(selected(p), set(&["test/[id].test.js"]));
    assert_eq!(tm(p, &["run"]).status.code(), Some(1), "the escaped path must reach the real test, which now fails");
    write(p, "src/math.js", MATH);
    assert_eq!(tm(p, &["run"]).status.code(), Some(0));
}

/// What each test executed, without how long it took.
fn recordings(d: &Path) -> serde_json::Value {
    let map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join(".trimtest/map.json")).unwrap()).unwrap();
    let mut rec = map["rec"].clone();
    for tests in rec.as_object_mut().unwrap().values_mut() {
        for e in tests.as_object_mut().unwrap().values_mut() {
            e.as_object_mut().unwrap().remove("dur");
        }
    }
    rec
}

#[test]
fn recording_with_jobs_measures_side_by_side_and_finds_the_same() {
    if node_major().map(|m| m < 22).unwrap_or(true) {
        common::skip_or_fail("node22", "node 22+ not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"n","private":true,"scripts":{"test":"node --test"}}"#);
    write(p, "src/math.js", MATH);
    let uses = |f: &str| format!("const test = require('node:test');\nconst m = require('../src/math');\ntest('{f}', () => {{ console.log('ran {f}'); m.{f}(1, 2); }});\n");
    write(p, "test/add.test.js", &uses("add"));
    write(p, "test/mul.test.js", &uses("mul"));
    write(p, "test/broken.test.js", &uses("missing"));
    assert!(!tm(p, &["record", "--coverage", "--jobs", "3"]).status.success(), "a failing test still fails the recording");
    let one = tm(p, &["record", "--coverage", "--lenient", "--remeasure"]);
    let alone = recordings(p);
    let many = tm(p, &["record", "--coverage", "--lenient", "--remeasure", "--jobs", "3"]);
    for o in [&one, &many] {
        assert!(o.status.success() && out(o).contains("2 measured") && out(o).contains("static graph: test/broken.test.js"), "{}", out(o));
    }
    assert_eq!(recordings(p), alone);
    let said = out(&many);
    let after = said.split("node-test test/mul.test.js").nth(1).unwrap_or_else(|| panic!("{said}"));
    assert!(after.split("] node-test ").next().unwrap().contains("ran mul"), "each test's output follows its own name: {said}");

    // Each of these two passes only while the other one runs too.
    let waits = |me: &str, other: &str| {
        format!(
            "const test = require('node:test');\nconst fs = require('node:fs');\ntest('{me}', async () => {{\n  fs.writeFileSync('{me}.tmp', '');\n  for (let i = 0; i < 200; i++) {{\n    if (fs.existsSync('{other}.tmp')) return;\n    await new Promise((r) => setTimeout(r, 50));\n  }}\n  throw new Error('alone');\n}});\n"
        )
    };
    std::fs::remove_file(p.join("test/broken.test.js")).unwrap();
    write(p, "test/x.test.js", &waits("x", "y"));
    write(p, "test/y.test.js", &waits("y", "x"));
    let o = tm(p, &["record", "--coverage", "--jobs", "2"]);
    assert!(o.status.success() && out(&o).contains("4 measured"), "{}", out(&o));
}

#[test]
fn node_test_runs_a_dash_named_root_file_with_its_absolute_path() {
    // Node 24.14.1: `node --test ./-x.test.js` fails with `bad option: -x.test.js`, but the absolute path runs it
    // (also beside a normal file, also with NODE_V8_COVERAGE recording). `node --test` with no arguments still
    // discovers the file and fails the same way, so a full run stays broken; selective runs must not be.
    if node_major().map(|m| m < 22).unwrap_or(true) {
        common::skip_or_fail("node22", "node 22+ not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"n","private":true,"scripts":{"test":"node --test"}}"#);
    write(p, "src/math.js", MATH);
    write(
        p,
        "-x.test.js",
        "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('./src/math');\ntest('add', () => assert.strictEqual(add(1, 2), 3));\n",
    );
    write(
        p,
        "plain.test.js",
        "const test = require('node:test');\nconst assert = require('node:assert');\nconst { mul } = require('./src/math');\ntest('mul', () => assert.strictEqual(mul(2, 3), 6));\n",
    );
    let mut o = tm(p, &["record", "--coverage"]);
    assert!(o.status.success() && out(&o).contains("2 measured"), "recording the dash-named file: {}", out(&o));
    // The green tree: both files must actually run, so a command that dies on `bad option` fails here.
    o = tm(p, &["run"]);
    assert_eq!(o.status.code(), Some(0), "a green mixed run must pass:\n{}", out(&o));
    assert!(!out(&o).contains("bad option"), "{}", out(&o));
    // Only `add` breaks: the dash-named file alone is selected and its failure fails the run.
    write(p, "src/math.js", &MATH.replace("a + b", "a - b"));
    assert_eq!(selected(p), set(&["-x.test.js"]));
    assert_eq!(tm(p, &["run"]).status.code(), Some(1), "the dash-named file must run and fail");
    write(p, "src/math.js", MATH);
    assert_eq!(tm(p, &["run"]).status.code(), Some(0));
    // `mul` breaks: the normal root file still runs normally beside it.
    write(p, "src/math.js", &MATH.replace("a * b", "a + b"));
    assert_eq!(selected(p), set(&["plain.test.js"]));
    assert_eq!(tm(p, &["run"]).status.code(), Some(1), "the normal file must run and fail");
    write(p, "src/math.js", MATH);
    assert_eq!(tm(p, &["run"]).status.code(), Some(0));
}

#[test]
fn node_test_and_jest_style_files_do_not_collide() {
    // A project with `node --test` and a Mocha config: the import decides who owns `a.test.js`.
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"n","private":true,"scripts":{"test":"node --test"}}"#);
    write(p, ".mocharc.json", "{}");
    write(p, "src/a.js", "module.exports = 1;\n");
    write(p, "test/a.test.js", "const test = require('node:test');\nrequire('../src/a');\ntest('a', () => {});\n");
    write(p, "test/b.test.js", "const a = require('../src/a');\ndescribe('b', () => { it('b', () => {}); });\n");
    let o = tm(p, &["select", "--full", "--json"]);
    let text = out(&o);
    assert!(text.contains("node-test") && text.contains("mocha"), "{text}");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let mut owners = std::collections::BTreeMap::new();
    for a in v["adapters"].as_array().unwrap() {
        for t in a["selected"].as_array().unwrap() {
            owners.insert(t["test"].as_str().unwrap().to_string(), a["adapter"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(owners.get("test/a.test.js").map(String::as_str), Some("node-test"), "{owners:?}");
    assert_eq!(owners.get("test/b.test.js").map(String::as_str), Some("mocha"), "{owners:?}");
}

#[test]
fn mocha_recording_selects_by_executed_function() {
    let Some(dir) = std::env::var_os("TRIMTEST_MOCHA_DIR").map(PathBuf::from).filter(|d| d.join("node_modules").exists()) else {
        common::skip_or_fail("mocha", "TRIMTEST_MOCHA_DIR not set");
        return;
    };
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"m","private":true,"devDependencies":{"mocha":"10"}}"#);
    write(p, "src/math.js", MATH);
    write(p, "test/add.js", "const assert = require('assert');\nconst { add } = require('../src/math');\ndescribe('add', () => it('adds', () => assert.strictEqual(add(1, 2), 3)));\n");
    write(p, "test/[mul].js", "const assert = require('assert');\nconst { mul } = require('../src/math');\ndescribe('mul', () => it('muls', () => assert.strictEqual(mul(2, 3), 6)));\n");
    write(p, "test/other.js", "describe('other', () => it('ok', () => {}));\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("node_modules"), p.join("node_modules")).unwrap();
    #[cfg(not(unix))]
    let _ = &dir;
    let o = tm(p, &["record", "--coverage"]);
    assert!(o.status.success() && out(&o).contains("3 measured"), "{}", out(&o));
    write(p, "src/math.js", &MATH.replace("a + b", "a - b"));
    assert_eq!(selected(p), set(&["test/add.js"]));
    assert_eq!(tm(p, &["run"]).status.code(), Some(1));
    write(p, "src/math.js", MATH);
    assert_eq!(tm(p, &["run"]).status.code(), Some(0), "fixed: the previously failing test passes again");
    write(p, "src/math.js", &MATH.replace("a * b", "a + b"));
    assert_eq!(selected(p), set(&["test/[mul].js"]));
    assert_eq!(tm(p, &["run"]).status.code(), Some(1), "the bracketed spec file must run and fail");
    write(p, "src/math.js", MATH);
    assert_eq!(tm(p, &["run"]).status.code(), Some(0));
    // The Mocha config is a full-run trigger.
    write(p, ".mocharc.json", "{\"timeout\": 1000}");
    assert_eq!(selected(p), set(&["test/[mul].js", "test/add.js", "test/other.js"]));
}

/// How many tests each project counts.
fn totals(d: &Path) -> std::collections::BTreeMap<String, u64> {
    let v: serde_json::Value = serde_json::from_slice(&tm(d, &["select", "--json"]).stdout).unwrap();
    v["adapters"].as_array().unwrap().iter().map(|a| (a["adapter"].as_str().unwrap().to_string(), a["total_tests"].as_u64().unwrap())).collect()
}

/// Shaped after axios: the root only starts the tests of nested packages, which have their own runners.
#[test]
fn a_nested_package_keeps_its_bun_and_node_tests_to_itself() {
    let nested = |script: &str| {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "package.json", &serde_json::json!({ "scripts": { "test:bun": script } }).to_string());
        write(d.path(), "smoke/bun/package.json", r#"{"devDependencies":{"@types/bun":"1"}}"#);
        write(d.path(), "smoke/bun/a.test.ts", "import { test } from 'bun:test';\ntest('a', () => {});\n");
        write(d.path(), "smoke/cjs/package.json", r#"{"devDependencies":{"mocha":"1"}}"#);
        write(d.path(), "smoke/cjs/b.test.cjs", "it('b', () => {});\n");
        write(d.path(), "docs/package.json", "{}");
        write(d.path(), "docs/c.test.js", "import test from 'node:test';\ntest('c', () => {});\n");
        totals(d.path())
    };
    let own = [("bun@smoke/bun", 1), ("mocha@smoke/cjs", 1), ("node-test@docs", 1)].map(|(k, v)| (k.to_string(), v)).into();
    for script in ["bun test --cwd smoke/bun", "bun test --cwd=./smoke/bun/", "cd smoke/bun && bun test"] {
        assert_eq!(nested(script), own, "{script}");
    }
    assert!(nested("bun test").contains_key("bun"), "runs in the root");
    assert!(nested("cd smoke/bun && ls; cd ../.. && bun test").contains_key("bun"), "came back");
}

/// A folder without a `package.json` is no project of its own, so nobody else would run its tests.
#[test]
fn bun_tests_in_a_plain_folder_stay_with_the_root() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "package.json", r#"{"scripts":{"test":"bun test --cwd smoke"}}"#);
    write(d.path(), "smoke/a.test.ts", "test('a', () => {});\n");
    assert_eq!(totals(d.path()), [("bun".to_string(), 1)].into());
}

#[test]
fn bun_static_graph_selects_importers_and_runs_dot_slash_paths() {
    if !have("bun") {
        common::skip_or_fail("bun", "bun not available (set TRIMTEST_BUN_BIN)");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"b","private":true,"scripts":{"test":"bun test"}}"#);
    write(p, "src/greet.ts", "export const greet = (n: string) => 'hi ' + n;\n");
    write(p, "src/greet.test.ts", "import { test, expect } from 'bun:test';\nimport { greet } from './greet';\ntest('greet', () => expect(greet('a')).toBe('hi a'));\n");
    write(p, "src/[id].test.ts", "import { test, expect } from 'bun:test';\ntest('plain', () => expect(1).toBe(1));\n");
    // The name filter `src/greet.test.ts` alone would also match `lib/src/greet.test.ts`: only `./` pins the path.
    write(p, "lib/src/greet.test.ts", "import { test, expect } from 'bun:test';\ntest('lib', () => expect(1).toBe(2));\n");
    assert!(tm(p, &["record"]).status.success());
    write(p, "src/greet.ts", "export const greet = (n: string) => 'yo ' + n;\n");
    assert_eq!(selected(p), set(&["src/greet.test.ts"]));
    assert_eq!(tm(p, &["run"]).status.code(), Some(1), "the selected test now fails (and the failing lib/ one never ran)");
    write(p, "src/greet.ts", "export const greet = (n: string) => 'hi ' + n;\n");
    assert_eq!(tm(p, &["run"]).status.code(), Some(0), "only the pinned path ran: lib/src/greet.test.ts (which fails) did not");
}

#[test]
fn deno_static_graph_selects_importers_and_runs_with_the_tasks_permissions() {
    if !have("deno") {
        common::skip_or_fail("deno", "deno not available (set TRIMTEST_DENO_BIN)");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "deno.json", r#"{"tasks":{"test":"deno test --allow-read"},"imports":{"@/":"./src/"}}"#);
    write(p, "src/lib.ts", "export const three = () => 3;\n");
    write(p, "src/lib_test.ts", "import { three } from '@/lib.ts';\nDeno.test('three', () => { if (three() !== 3) throw new Error('bad'); Deno.readTextFileSync('deno.json'); });\n");
    write(p, "src/other_test.ts", "Deno.test('other', () => {});\n");
    assert!(tm(p, &["record"]).status.success());
    // The import-map alias is an edge: lib.ts reaches lib_test.ts, not other_test.ts.
    write(p, "src/lib.ts", "export const three = () => 4;\n");
    assert_eq!(selected(p), set(&["src/lib_test.ts"]));
    assert_eq!(tm(p, &["run"]).status.code(), Some(1));
    write(p, "src/lib.ts", "export const three = () => 3;\n");
    assert_eq!(tm(p, &["run"]).status.code(), Some(0), "--allow-read from the test task reaches the run");
    // deno.json is a full-run trigger.
    write(p, "deno.json", r#"{"tasks":{"test":"deno test --allow-read"},"imports":{"@/":"./src/"},"lock":false}"#);
    assert_eq!(selected(p), set(&["src/lib_test.ts", "src/other_test.ts"]));
}

#[test]
fn bun_recorded_coverage_drops_unloaded_files_and_keeps_inlined_constants_and_data() {
    if !have("bun") {
        common::skip_or_fail("bun", "bun not available (set TRIMTEST_BUN_BIN)");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"b","private":true,"scripts":{"test":"bun test"}}"#);
    write(p, "src/a.ts", "export const f = (x: number) => x + 1;\n");
    // Imported but only as a type position / never used: Bun erases the import, the file never loads.
    write(p, "src/dead.ts", "export function dead() { return 2; }\n");
    // Inlined into the test at load time: nothing of it is ever reported.
    write(p, "src/konst.ts", "export const K = 'v';\n");
    write(p, "src/data.json", "{\"n\": 1}\n");
    write(
        p,
        "src/a.test.ts",
        "import { test, expect } from 'bun:test';\nimport { f } from './a';\nimport { dead } from './dead';\nimport { K } from './konst';\nimport data from './data.json';\ntest('a', () => { expect(f(1)).toBe(2); expect(K).toBe('v'); expect(data.n).toBe(1); });\n",
    );
    assert!(tm(p, &["record"]).status.success());
    let o = tm(p, &["record", "--coverage"]);
    assert!(o.status.success(), "{}", out(&o));
    write(p, "src/dead.ts", "export function dead() { return 3; }\n");
    assert_eq!(selected(p), set(&[]), "dead.ts was never loaded");
    write(p, "src/a.ts", "export const f = (x: number) => x + 2;\n");
    assert_eq!(selected(p), set(&["src/a.test.ts"]));
    write(p, "src/a.ts", "export const f = (x: number) => x + 1;\n");
    write(p, "src/konst.ts", "export const K = 'w';\n");
    assert_eq!(selected(p), set(&["src/a.test.ts"]), "an inlined constant leaves no trace in the report: kept");
    write(p, "src/konst.ts", "export const K = 'v';\n");
    write(p, "src/data.json", "{\"n\": 2}\n");
    assert_eq!(selected(p), set(&["src/a.test.ts"]), "a data file is invisible to coverage: kept");
}

#[test]
fn deno_recorded_coverage_drops_unloaded_files_without_type_checking_and_keeps_them_with_it() {
    if !have("deno") {
        common::skip_or_fail("deno", "deno not available (set TRIMTEST_DENO_BIN)");
        return;
    }
    for (task, dead_selected) in [("deno test --allow-read --no-check", false), ("deno test --allow-read", true)] {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        write(p, "deno.json", &format!("{{\"tasks\":{{\"test\":\"{task}\"}}}}"));
        write(p, "src/a.ts", "export const f = (x: number) => x + 1;\n");
        write(p, "src/dead.ts", "export function dead() { return 2; }\n");
        write(p, "src/a_test.ts", "import { f } from './a.ts';\nimport type { } from './dead.ts';\nDeno.test('a', () => { if (f(1) !== 2) throw new Error('bad'); });\n");
        assert!(tm(p, &["record"]).status.success());
        let o = tm(p, &["record", "--coverage"]);
        assert!(o.status.success(), "{}", out(&o));
        write(p, "src/dead.ts", "export function dead() { return 3; }\n");
        let want = if dead_selected { set(&["src/a_test.ts"]) } else { set(&[]) };
        assert_eq!(selected(p), want, "{task}: type-checking reaches files the runtime never loads");
        write(p, "src/a.ts", "export const f = (x: number) => x + 2;\n");
        assert_eq!(selected(p), set(&["src/a_test.ts"]), "{task}: a.ts ran");
        assert_eq!(tm(p, &["run"]).status.code(), Some(1), "the selected test fails on the changed code");
    }
}
