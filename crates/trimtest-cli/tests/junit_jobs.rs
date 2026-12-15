//! `trimtest run --junit` and `--jobs N`, through the real `node:test` runner (needs `node` 22+).
//! The fixture is two independent node packages, so each is its own adapter: one passes, one always fails.
mod common;
use std::path::Path;
use std::process::{Command, Output};

fn tm(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn node_ok() -> bool {
    let major = Command::new("node").arg("--version").output().ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().trim_start_matches('v').split('.').next()?.parse::<u32>().ok());
    if major.map(|m| m < 22).unwrap_or(true) {
        common::skip_or_fail("node22", "node 22+ not available");
        return false;
    }
    true
}

const MATH: &str = "function add(a, b) { return a + b; }\nmodule.exports = { add };\n";
const MATH2: &str = "function add(a, b) { return a + b + 0; }\nmodule.exports = { add };\n";

/// `pass/` always passes, `fail/` always fails. Both are recorded, then their source is edited so both are selected.
fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for p in ["pass", "fail"] {
        write(d.path(), &format!("{p}/package.json"), &format!("{{\"name\":\"{p}\",\"private\":true,\"scripts\":{{\"test\":\"node --test\"}}}}"));
        write(d.path(), &format!("{p}/src/math.js"), MATH);
    }
    write(
        d.path(),
        "pass/test/a.test.js",
        "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/math');\ntest('adds', () => assert.strictEqual(add(1, 2), 3));\n",
    );
    write(
        d.path(),
        "fail/test/b.test.js",
        "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add } = require('../src/math');\ntest('always wrong', () => assert.strictEqual(add(1, 2), 4));\n",
    );
    assert!(tm(d.path(), &["record"]).status.success());
    write(d.path(), "pass/src/math.js", MATH2);
    write(d.path(), "fail/src/math.js", MATH2);
    d
}

#[test]
fn junit_report_has_a_suite_per_adapter_and_a_case_per_test_for_a_known_pass_and_a_known_fail() {
    if !node_ok() {
        return;
    }
    let d = fixture();
    let report = d.path().join("junit.xml");
    let o = tm(d.path(), &["run", "--junit", report.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stdout(&o));
    let xml = std::fs::read_to_string(&report).expect("the JUnit report is written even when a test fails");
    assert!(xml.contains(r#"<testsuites name="trimtest" tests="2" failures="1" errors="0" skipped="0""#), "{xml}");
    assert!(xml.contains(r#"<testsuite name="node-test@pass" tests="1" failures="0" errors="0" skipped="0""#), "{xml}");
    assert!(xml.contains(r#"<testsuite name="node-test@fail" tests="1" failures="1" errors="0" skipped="0""#), "{xml}");
    assert!(xml.contains(r#"<testcase classname="node-test@pass" name="pass/test/a.test.js""#), "{xml}");
    assert!(xml.contains(r#"<testcase classname="node-test@fail" name="fail/test/b.test.js""#), "{xml}");
    // The failing case carries the command's exit status and the tail of its output.
    let failure = xml.split("<failure").nth(1).expect("a failure element");
    assert!(failure.contains("exit status 1"), "{xml}");
    assert!(failure.contains("always wrong") || failure.contains("strictEqual"), "{xml}");
}

/// Everything in a run's output that does not depend on how long it took or where the repository lives.
fn normalized(o: &Output, root: &Path) -> String {
    let timing = regex::Regex::new(r": [0-9.]+s$").unwrap();
    let node_ms = regex::Regex::new(r"(\(|duration_ms[: ]+)[0-9.]+(ms)?\)?").unwrap();
    let text = stdout(o).replace(root.to_str().unwrap(), "ROOT");
    text.lines().filter(|l| !l.contains("finished in") && !timing.is_match(l)).map(|l| node_ms.replace_all(l, "$1T").into_owned()).collect::<Vec<_>>().join("\n")
}

#[test]
fn jobs_4_selects_the_same_tests_and_exits_the_same_as_jobs_1_with_the_same_output() {
    if !node_ok() {
        return;
    }
    let seq_dir = fixture();
    let par_dir = fixture();
    let seq = tm(seq_dir.path(), &["run", "--jobs", "1"]);
    let par = tm(par_dir.path(), &["run", "--jobs", "4"]);
    assert_eq!(seq.status.code(), Some(1), "{}", stdout(&seq));
    assert_eq!(par.status.code(), seq.status.code(), "{}", stdout(&par));
    let select = |d: &Path| stdout(&tm(d, &["select", "--paths"]));
    assert_eq!(select(seq_dir.path()), select(par_dir.path()));
    assert_eq!(normalized(&seq, seq_dir.path()), normalized(&par, par_dir.path()));
}
