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
    let major = Command::new("node").arg("--version").output().ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().trim_start_matches('v').split('.').next()?.parse::<u32>().ok());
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

/// Two node projects: `a` is the one being changed, `b` fails on the unmodified tree for reasons of its own
/// (a missing fixture, a broken toolchain). Returns the repo with `a`'s source edited to `edited`.
fn with_a_project_that_already_fails(a_src: &str, a_test: &str, edited: &str) -> tempfile::TempDir {
    let always_fails = "const test = require('node:test');\ntest('needs a fixture that is not here', () => { throw new Error('fixture missing'); });\n";
    let d = recorded(&[("a/package.json", PKG), ("a/src/m.js", a_src), ("a/test/m.test.js", a_test), ("b/package.json", PKG), ("b/test/b.test.js", always_fails)]);
    write(d.path(), "a/src/m.js", edited);
    d
}

#[test]
fn a_project_that_fails_on_the_unmodified_tree_makes_a_survivor_inconclusive_not_a_miss() {
    if !node_ok() {
        return;
    }
    // `unused` is exercised by no test anywhere, so no suite can notice the mutation. Project `b` fails with or
    // without it: that is no MISS, but `b` might depend on `a`, so a new failure there would be hidden. Nothing can
    // be concluded, which is INCONCLUSIVE, never SURVIVED.
    let src = "exports.add = (a, b) => a + b;\n";
    let test = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/m');\ntest('add', () => assert.strictEqual(add(1, 2), 3));\n";
    let edited = "exports.add = (a, b) => a + b;\nexports.unused = () => 1 + 2;\n";
    let d = with_a_project_that_already_fails(src, test, edited);
    let o = tm(d.path(), &["verify", "--json", "--mutations", "3"]);
    let text = out(&o);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{text}"));
    let got = verdicts(&v);
    assert!(!got.contains(&"MISS".to_string()), "{got:?}: {text}");
    assert!(!got.contains(&"SURVIVED".to_string()) && got.contains(&"INCONCLUSIVE".to_string()), "{got:?}: {text}");
    assert_eq!(o.status.code(), Some(3), "{text}");
    let note = v["mutations"].as_array().unwrap().iter().find(|m| m["verdict"] == "INCONCLUSIVE").unwrap()["note"].as_str().unwrap().to_string();
    assert!(note.contains("node-test@b"), "the note names the project it could not judge: {note}");
}

#[test]
fn a_real_miss_is_still_reported_beside_a_project_that_already_fails() {
    if !node_ok() {
        return;
    }
    // Same shape as the plain miss test, with a failing neighbour: `a` passes on the clean tree and fails when
    // mutated, so the full suite newly fails in `a` while the selection (which cannot see `legacy/`) passes.
    let rate = "exports.rate = (a, b) => a + b;\n";
    let rate_test = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { rate } = require('../src/rate');\ntest('rate exists', () => assert.strictEqual(typeof rate, 'function'));\n";
    let legacy = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { rate } = require('../src/rate');\ntest('rate adds', () => assert.strictEqual(rate(1, 2), 3));\n";
    let always_fails = "const test = require('node:test');\ntest('needs a fixture that is not here', () => { throw new Error('fixture missing'); });\n";
    let d = recorded(&[
        ("a/package.json", PKG),
        ("trimtest.toml", "ignore = [\"a/legacy/**\"]\n"),
        ("a/src/rate.js", rate),
        ("a/test/rate.test.js", rate_test),
        ("a/legacy/rate.test.js", legacy),
        ("b/package.json", PKG),
        ("b/test/b.test.js", always_fails),
    ]);
    write(d.path(), "a/src/rate.js", "exports.rate = (a, b) => a + b + 0;\n");
    let o = tm(d.path(), &["verify", "--json", "--mutations", "3"]);
    let text = out(&o);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{text}"));
    assert!(verdicts(&v).contains(&"MISS".to_string()), "{text}");
    assert_eq!(o.status.code(), Some(4), "{text}");
}

const RATE: &str = "exports.rate = (a, b) => a + b;\n";
const RATE_TEST: &str =
    "const test = require('node:test');\nconst assert = require('node:assert');\nconst { rate } = require('../src/rate');\ntest('rate exists', () => assert.strictEqual(typeof rate, 'function'));\n";

#[test]
fn a_timeout_in_the_mutated_run_is_inconclusive_not_a_miss() {
    if !node_ok() {
        return;
    }
    // `legacy/` is hidden from trimtest but not from `node --test`. Its test passes at once on the unmodified tree
    // and hangs when `rate` is mutated to subtract, so the full suite times out on the mutation only: that says
    // nothing about whether the selection missed it.
    let legacy = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { rate } = require('../src/rate');\ntest('rate adds', async () => { if (rate(1, 2) !== 3) await new Promise((r) => setTimeout(r, 10000)); assert.ok(true); });\n";
    let d = recorded(&[("a/package.json", PKG), ("trimtest.toml", "ignore = [\"a/legacy/**\"]\n"), ("a/src/rate.js", RATE), ("a/test/rate.test.js", RATE_TEST), ("a/legacy/rate.test.js", legacy)]);
    write(d.path(), "a/src/rate.js", "exports.rate = (a, b) => a + b + 0;\n");
    let o = tm(d.path(), &["verify", "--json", "--mutations", "3", "--timeout", "3"]);
    let text = out(&o);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{text}"));
    let got = verdicts(&v);
    assert!(!got.contains(&"MISS".to_string()), "{got:?}: {text}");
    assert!(got.contains(&"INCONCLUSIVE".to_string()), "{got:?}: {text}");
}

#[cfg(unix)]
#[test]
fn a_runner_that_cannot_start_does_not_hide_a_real_miss_in_another_project() {
    if !node_ok() {
        return;
    }
    // Project `a` really fails on the mutation while the selection passes. Project `b` is Go, and there is no `go`
    // on this PATH: its runner cannot start, which must not throw away what was learned about `a`.
    let legacy = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { rate } = require('../src/rate');\ntest('rate adds', () => assert.strictEqual(rate(1, 2), 3));\n";
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("a/package.json", PKG),
        ("trimtest.toml", "ignore = [\"a/legacy/**\"]\n"),
        ("a/src/rate.js", RATE),
        ("a/test/rate.test.js", RATE_TEST),
        ("a/legacy/rate.test.js", legacy),
        ("b/go.mod", "module b\n\ngo 1.21\n"),
        ("b/x.go", "package b\n\nfunc X() int { return 1 }\n"),
        ("b/x_test.go", "package b\n\nimport \"testing\"\n\nfunc TestX(t *testing.T) { if X() != 1 { t.Fatal(\"x\") } }\n"),
    ] {
        write(d.path(), p, c);
    }
    // A PATH holding only node and git: nothing else, so `go` cannot be found.
    let bin = tempfile::tempdir().unwrap();
    for tool in ["node", "git"] {
        let found = Command::new("sh").arg("-c").arg(format!("command -v {tool}")).output().unwrap();
        let src = String::from_utf8_lossy(&found.stdout).trim().to_string();
        assert!(!src.is_empty(), "{tool} is needed for this test");
        std::os::unix::fs::symlink(src, bin.path().join(tool)).unwrap();
    }
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_trimtest")).env("PATH", bin.path()).arg("--root").arg(d.path()).args(args).output().unwrap();
    let o = run(&["record"]);
    assert!(o.status.success(), "{}", out(&o));
    write(d.path(), "a/src/rate.js", "exports.rate = (a, b) => a + b + 0;\n");
    let o = run(&["verify", "--json", "--mutations", "3"]);
    let text = out(&o);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{text}"));
    assert!(verdicts(&v).contains(&"MISS".to_string()), "{text}");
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

#[test]
fn a_failing_test_in_the_mutated_project_leaves_a_survivor_inconclusive() {
    if !node_ok() {
        return;
    }
    // Project `a` already fails, so its result cannot show whether a mutation in it broke some other test there.
    let src = "exports.add = (a, b) => a + b;\n";
    let test = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/m');\ntest('add', () => assert.strictEqual(add(1, 2), 3));\n";
    let broken = "const test = require('node:test');\ntest('needs a fixture that is not here', () => { throw new Error('fixture missing'); });\n";
    let d = recorded(&[("a/package.json", PKG), ("a/src/m.js", src), ("a/test/m.test.js", test), ("a/test/broken.test.js", broken)]);
    write(d.path(), "a/src/m.js", "exports.add = (a, b) => a + b;\nexports.unused = () => 1 + 2;\n");
    let o = tm(d.path(), &["verify", "--json", "--mutations", "3"]);
    let text = out(&o);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{text}"));
    let got = verdicts(&v);
    assert!(!got.contains(&"SURVIVED".to_string()) && got.contains(&"INCONCLUSIVE".to_string()), "{got:?}: {text}");
}

const ALWAYS_FAILS: &str = "const test = require('node:test');\ntest('needs a fixture that is not here', () => { throw new Error('fixture missing'); });\n";

/// The verdicts after adding an unused function (`1 + 2`, which gets mutated) to `a/src/m.js`.
fn verdicts_for_unused_code(extra: &[(&str, &str)], args: &[&str]) -> (Vec<String>, String) {
    let src = "exports.add = (a, b) => a + b;\n";
    let test = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/m');\ntest('add', () => assert.strictEqual(add(1, 2), 3));\n";
    let mut files = vec![("a/package.json", PKG), ("a/src/m.js", src), ("a/test/m.test.js", test), ("trimtest.toml", "ignore = [\"*/legacy/**\"]\n")];
    files.extend_from_slice(extra);
    let d = recorded(&files);
    write(d.path(), "a/src/m.js", "exports.add = (a, b) => a + b;\nexports.unused = () => 1 + 2;\n");
    let o = tm(d.path(), &[&["verify", "--json", "--mutations", "3"], args].concat());
    let text = out(&o);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{text}"));
    // Line 2 is the unused function; line 1 is covered and simply caught.
    let unused = v["mutations"].as_array().unwrap().iter().filter(|m| m["line"] == 2).map(|m| m["verdict"].as_str().unwrap().to_string()).collect();
    (unused, text)
}

#[test]
fn a_mutation_that_repairs_its_own_failing_project_is_inconclusive() {
    if !node_ok() {
        return;
    }
    // Fails on the unmodified tree and passes once `1 + 2` is mutated: `a` could not be judged either way.
    let legacy = "const test = require('node:test');\ntest('old', () => { if (require('node:fs').readFileSync('src/m.js', 'utf8').includes('1 + 2')) throw new Error('old'); });\n";
    for neighbour in [vec![], vec![("b/package.json", PKG), ("b/test/b.test.js", ALWAYS_FAILS)]] {
        let (got, text) = verdicts_for_unused_code(&[vec![("a/legacy/old.test.js", legacy)], neighbour].concat(), &[]);
        assert_eq!(got, ["INCONCLUSIVE"], "{text}");
    }
}

#[test]
fn a_timeout_on_the_unmodified_tree_only_is_inconclusive() {
    if !node_ok() {
        return;
    }
    let hang = "const test = require('node:test');\ntest('hangs', async () => { if (require('node:fs').readFileSync('../a/src/m.js', 'utf8').includes('1 + 2')) await new Promise((r) => setTimeout(r, 10000)); });\n";
    let (got, text) = verdicts_for_unused_code(&[("b/package.json", PKG), ("b/test/b.test.js", "require('node:test')('ok', () => {});\n"), ("b/legacy/hang.test.js", hang)], &["--timeout", "3"]);
    assert_eq!(got, ["INCONCLUSIVE"], "{text}");
}

#[cfg(unix)]
#[test]
fn a_hang_in_another_project_does_not_hide_a_real_miss() {
    use std::os::unix::fs::PermissionsExt;
    if !node_ok() {
        return;
    }
    // Ruby project `b` runs `rspec`, which hangs on both trees, and then `rake`, which is not installed. `a` really
    // fails on the mutation while the selection passes: a timeout in `b` says nothing about `a`, so it is a MISS.
    let legacy = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { rate } = require('../src/rate');\ntest('rate adds', () => assert.strictEqual(rate(1, 2), 3));\n";
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("a/package.json", PKG),
        ("trimtest.toml", "ignore = [\"a/legacy/**\"]\n"),
        ("a/src/rate.js", RATE),
        ("a/test/rate.test.js", RATE_TEST),
        ("a/legacy/rate.test.js", legacy),
        ("b/Gemfile", "source 'https://rubygems.org'\ngem 'rspec'\ngem 'minitest'\ngem 'rake'\n"),
        ("b/Rakefile", "task :test\n"),
        ("b/spec/x_spec.rb", "RSpec.describe('x') { it('y') {} }\n"),
        ("b/test/x_test.rb", "require 'minitest/autorun'\nclass XTest < Minitest::Test\n  def test_x; end\nend\n"),
    ] {
        write(d.path(), p, c);
    }
    let bin = tempfile::tempdir().unwrap();
    for tool in ["node", "git", "sleep"] {
        let found = Command::new("sh").arg("-c").arg(format!("command -v {tool}")).output().unwrap();
        std::os::unix::fs::symlink(String::from_utf8_lossy(&found.stdout).trim(), bin.path().join(tool)).unwrap();
    }
    write(bin.path(), "rspec", "#!/bin/sh\nexec sleep 10\n");
    std::fs::set_permissions(bin.path().join("rspec"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_trimtest")).env("PATH", bin.path()).arg("--root").arg(d.path()).args(args).output().unwrap();
    let o = run(&["record"]);
    assert!(o.status.success(), "{}", out(&o));
    write(d.path(), "a/src/rate.js", "exports.rate = (a, b) => a + b + 0;\n");
    let o = run(&["verify", "--json", "--mutations", "1", "--timeout", "3"]);
    let text = out(&o);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{text}"));
    assert!(verdicts(&v).contains(&"MISS".to_string()), "{text}");
}
