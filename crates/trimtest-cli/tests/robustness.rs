//! Hung runners during `record`, uncertainty reported by `select`, and failure-list save errors.
mod common;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    bin().arg("--root").arg(d).args(args).output().unwrap()
}

/// A python repo whose interpreter wrapper answers `--version` but hangs on anything else, after starting a
/// spinning grandchild in its own session.
fn hanging_coverage_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "pkg/__init__.py", "");
    write(d.path(), "pkg/util.py", "def f():\n    return 1\n");
    write(d.path(), "tests/test_a.py", "from pkg.util import f\n\ndef test_a():\n    assert f() == 1\n");
    write(
        d.path(),
        "hang.py",
        "import os, subprocess, sys, time\n\
         if '--version' in sys.argv:\n    print('Python 3.0'); sys.exit(0)\n\
         kw = dict(creationflags=subprocess.CREATE_NEW_PROCESS_GROUP) if os.name == 'nt' else dict(start_new_session=True)\n\
         p = subprocess.Popen([sys.executable, '-c', 'import time\\nwhile True: time.sleep(0.1)'], **kw)\n\
         open('grandchild.pid', 'w').write(str(p.pid))\n\
         time.sleep(600)\n",
    );
    write(d.path(), "trimtest.toml", "[runner]\npython = \"python3 hang.py\"\n");
    d
}

fn reap_grandchild(d: &Path) {
    if let Ok(t) = std::fs::read_to_string(d.join("grandchild.pid")) {
        trimtest_core::proc::kill_pid(t.trim().parse().unwrap());
    }
}

#[test]
fn record_coverage_kills_a_hung_runner_and_keeps_the_static_graph() {
    let d = hanging_coverage_repo();
    let started = Instant::now();
    let o = tm(d.path(), &["record", "--coverage", "--timeout", "5"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(started.elapsed() < Duration::from_secs(90), "record must end soon after the timeout, took {:?}", started.elapsed());
    assert!(o.status.success(), "a timed-out measurement keeps the static graph instead of failing the record: {err}");
    assert!(err.contains("was killed") && err.contains("tests/test_a.py"), "{err}");
    let pid: u32 = std::fs::read_to_string(d.path().join("grandchild.pid")).unwrap().trim().parse().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    if trimtest_core::proc::pid_alive(pid) {
        trimtest_core::proc::kill_pid(pid);
        panic!("the grandchild survived the timeout");
    }
    // Not recorded as a success: a change to the library still selects the test through the static graph.
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    let sel = tm(d.path(), &["select", "--paths"]);
    assert_eq!(String::from_utf8_lossy(&sel.stdout).trim(), "tests/test_a.py");
}

#[test]
fn record_coverage_honours_the_config_timeout() {
    let d = hanging_coverage_repo();
    let cfg = std::fs::read_to_string(d.path().join("trimtest.toml")).unwrap();
    write(d.path(), "trimtest.toml", &format!("timeout = 5\n{cfg}"));
    let started = Instant::now();
    let o = tm(d.path(), &["record", "--coverage"]);
    assert!(started.elapsed() < Duration::from_secs(90));
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stderr).contains("was killed"));
    reap_grandchild(d.path());
}

fn adb_present() -> bool {
    Command::new("adb").arg("version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Maestro flows cannot run without a device, so selecting one is uncertain.
fn maestro_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), ".maestro/a.yaml", "appId: com.x\n---\n- launchApp\n");
    assert!(tm(d.path(), &["record"]).status.success());
    write(d.path(), ".maestro/a.yaml", "appId: com.x\n---\n- launchApp\n- tapOn: Go\n");
    d
}

#[test]
fn select_json_marks_an_unrunnable_selection_uncertain() {
    if adb_present() {
        // The maestro adapter is only unrunnable without `adb`; the inverse of the usual missing-tool skip.
        common::skip_or_fail("adb-absent", "adb is installed, so a maestro flow is runnable here");
        return;
    }
    let d = maestro_repo();
    let o = tm(d.path(), &["select", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["uncertain"], true, "{v}");
    assert!(v["uncertain_reasons"].as_array().unwrap().iter().any(|r| r.as_str().unwrap().contains(".maestro/a.yaml")), "{v}");
}

#[test]
fn select_exit_code_is_1_for_a_selection_even_when_uncertain() {
    if adb_present() {
        // The maestro adapter is only unrunnable without `adb`; the inverse of the usual missing-tool skip.
        common::skip_or_fail("adb-absent", "adb is installed, so a maestro flow is runnable here");
        return;
    }
    let d = maestro_repo();
    let o = tm(d.path(), &["select", "--exit-code"]);
    assert_eq!(o.status.code(), Some(1), "something selected stays exit 1 (1 outranks 3)");
}

fn py_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "tests/test_a.py", "def test_a(): pass\n");
    write(d.path(), "pkg/orphan.py", "X = 1\n");
    assert!(tm(d.path(), &["record"]).status.success());
    d
}

#[test]
fn select_exit_code_is_3_when_nothing_is_selected_but_a_change_is_untraced() {
    let d = py_repo();
    write(d.path(), "pkg/orphan.py", "X = 2\n");
    let o = tm(d.path(), &["select", "--exit-code"]);
    assert_eq!(o.status.code(), Some(3), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let j: serde_json::Value = serde_json::from_slice(&tm(d.path(), &["select", "--json"]).stdout).unwrap();
    assert_eq!(j["uncertain"], true, "{j}");
}

#[test]
fn select_exit_code_is_0_when_nothing_changed() {
    let d = py_repo();
    let o = tm(d.path(), &["select", "--exit-code"]);
    assert_eq!(o.status.code(), Some(0));
    let j: serde_json::Value = serde_json::from_slice(&tm(d.path(), &["select", "--json"]).stdout).unwrap();
    assert_eq!(j["uncertain"], false, "{j}");
}

#[cfg(unix)]
#[test]
fn run_warns_loudly_when_the_failed_list_cannot_be_saved() {
    let d = py_repo();
    write(d.path(), "tests/test_a.py", "def test_a(): assert True\n");
    // A directory where the file belongs makes the atomic write fail.
    std::fs::create_dir_all(d.path().join(".trimtest/lastfailed.json")).unwrap();
    write(d.path(), "ok.sh", "exit 0\n");
    write(d.path(), "trimtest.toml", "[runner]\npython = \"sh ok.sh\"\n");
    let o = tm(d.path(), &["run"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("could not save the failed-test list"), "{err}");
}
