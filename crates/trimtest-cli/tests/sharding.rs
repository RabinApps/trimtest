//! `--shard i/n`: duration-weighted split when every selected test has a recorded duration, else the hash split.
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn t(d: &Path, args: &[&str]) -> Output {
    bin().arg("--root").arg(d).args(args).output().unwrap()
}

fn paths(d: &Path, shard: &str) -> BTreeSet<String> {
    let o = t(d, &["select", "--full", "--paths", "--shard", shard]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect()
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    for n in ["a", "b", "c", "d"] {
        write(d.path(), &format!("tests/test_{n}.py"), &format!("def test_{n}():\n    assert True\n"));
    }
    assert!(t(d.path(), &["record"]).status.success());
    d
}

/// Give each listed test a recorded duration (ms); `None` leaves it without one. The recording's
/// fingerprint is deliberately stale so selection ignores it: only the durations matter here.
fn set_durations(d: &Path, durs: &[(&str, Option<u64>)]) {
    let p = d.join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let mut rec = serde_json::Map::new();
    for (test, dur) in durs {
        let mut e = serde_json::json!({ "fp": "stale", "files": [] });
        if let Some(ms) = dur {
            e["dur"] = (*ms).into();
        }
        rec.insert(test.to_string(), e);
    }
    m["rec"] = serde_json::json!({ "pytest": rec });
    std::fs::write(p, serde_json::to_string(&m).unwrap()).unwrap();
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn recorded_durations_balance_the_shards() {
    let d = repo();
    set_durations(d.path(), &[("tests/test_a.py", Some(1000)), ("tests/test_b.py", Some(1000)), ("tests/test_c.py", Some(10)), ("tests/test_d.py", Some(10))]);
    // Longest first onto the lightest shard, ties to the lowest index: a->1, b->2, c->1, d->2.
    assert_eq!(paths(d.path(), "1/2"), set(&["tests/test_a.py", "tests/test_c.py"]));
    assert_eq!(paths(d.path(), "2/2"), set(&["tests/test_b.py", "tests/test_d.py"]));
}

#[test]
fn shards_are_disjoint_and_cover_the_selection_with_durations() {
    let d = repo();
    set_durations(d.path(), &[("tests/test_a.py", Some(7)), ("tests/test_b.py", Some(900)), ("tests/test_c.py", Some(30)), ("tests/test_d.py", Some(2))]);
    let all: BTreeSet<String> = String::from_utf8_lossy(&t(d.path(), &["select", "--full", "--paths"]).stdout).lines().map(String::from).collect();
    assert_eq!(all.len(), 4);
    for n in 1..=5 {
        let mut seen: Vec<String> = Vec::new();
        for i in 1..=n {
            seen.extend(paths(d.path(), &format!("{i}/{n}")));
        }
        assert_eq!(seen.len(), all.len(), "disjoint for n={n}");
        assert_eq!(seen.into_iter().collect::<BTreeSet<_>>(), all, "complete for n={n}");
    }
}

#[test]
fn a_test_without_a_duration_hashes_and_every_test_still_lands_exactly_once() {
    let d = repo();
    let hash: Vec<BTreeSet<String>> = (1..=2).map(|i| paths(d.path(), &format!("{i}/2"))).collect();
    let hash_shard_of = |t: &str| hash.iter().position(|s| s.contains(t)).unwrap();
    // d has no duration: it keeps its hash shard; the timed tests take their slot in the duration table.
    set_durations(d.path(), &[("tests/test_a.py", Some(1000)), ("tests/test_b.py", Some(1000)), ("tests/test_c.py", Some(10)), ("tests/test_d.py", None)]);
    let got: Vec<BTreeSet<String>> = (1..=2).map(|i| paths(d.path(), &format!("{i}/2"))).collect();
    assert_eq!(got[0].len() + got[1].len(), 4, "disjoint");
    assert_eq!(got[0].union(&got[1]).count(), 4, "complete");
    assert!(got[hash_shard_of("tests/test_d.py")].contains("tests/test_d.py"));
    assert!(got[0].contains("tests/test_a.py") && got[1].contains("tests/test_b.py") && got[0].contains("tests/test_c.py"));
}

#[test]
fn a_tests_shard_does_not_depend_on_what_else_is_selected() {
    let d = repo();
    set_durations(d.path(), &[("tests/test_a.py", Some(900)), ("tests/test_b.py", Some(40)), ("tests/test_c.py", Some(700)), ("tests/test_d.py", Some(5))]);
    let full: Vec<BTreeSet<String>> = (1..=3).map(|i| paths(d.path(), &format!("{i}/3"))).collect();
    // A different selection against the same map: only test_c changed, so only it is selected.
    write(d.path(), "tests/test_c.py", "def test_c():\n    assert 1 == 1\n");
    for i in 1..=3 {
        let o = t(d.path(), &["select", "--paths", "--shard", &format!("{i}/3")]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let got: BTreeSet<String> = String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect();
        assert_eq!(got.contains("tests/test_c.py"), full[i - 1].contains("tests/test_c.py"), "shard {i}");
        assert!(got.is_subset(&full[i - 1]), "{got:?} vs {:?}", full[i - 1]);
    }
}

#[test]
fn github_matrix_agrees_with_weighted_shards() {
    let d = repo();
    set_durations(d.path(), &[("tests/test_a.py", Some(1000)), ("tests/test_b.py", Some(1000)), ("tests/test_c.py", Some(10)), ("tests/test_d.py", Some(10))]);
    let gh = d.path().join("gh_out");
    let o = bin().arg("--root").arg(d.path()).args(["select", "--full", "--format", "github", "--shard", "1/2"]).env("GITHUB_OUTPUT", &gh).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let text = std::fs::read_to_string(&gh).unwrap();
    assert!(text.contains("count=2"), "{text}");
    let m: serde_json::Value = serde_json::from_str(text.lines().find_map(|l| l.strip_prefix("matrix=")).unwrap()).unwrap();
    let cmds: String = m["include"].as_array().unwrap().iter().map(|e| e["command"].as_str().unwrap().to_string()).collect::<Vec<_>>().join(" ");
    assert!(cmds.contains("test_a.py") && cmds.contains("test_c.py") && !cmds.contains("test_b.py") && !cmds.contains("test_d.py"), "{cmds}");
}

/// Real pytest + coverage; skipped when they are not installed.
#[test]
fn record_coverage_stores_durations_and_a_reused_recording_keeps_its_own() {
    let ok = |m: &str| Command::new("python3").args(["-c", &format!("import {m}")]).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok("pytest") || !ok("coverage") {
        common::skip_or_fail("python", "python3 with pytest and coverage not available");
        return;
    }
    let d = repo();
    let o = t(d.path(), &["record", "--coverage"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let durs = |d: &Path| -> Vec<(String, Option<u64>)> {
        let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.join(".trimtest/map.json")).unwrap()).unwrap();
        m["rec"]["pytest"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v["dur"].as_u64())).collect()
    };
    let first = durs(d.path());
    assert_eq!(first.len(), 4);
    assert!(first.iter().all(|(_, d)| d.is_some()), "{first:?}");
    // Nothing changed, so every recording is reused with the duration it was measured with.
    let o = t(d.path(), &["record", "--coverage"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(durs(d.path()), first);
}
