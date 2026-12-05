//! `run --timeout` / `timeout = N`: a hung runner is killed with everything it started.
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

fn alive(pid: u32) -> bool {
    trimtest_core::proc::pid_alive(pid)
}

/// A repo whose "pytest" is a script that starts a spinning grandchild in its own session, then hangs.
fn hanging_repo(config: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pyproject.toml", "[project]\nname='x'\n");
    write(d.path(), "tests/test_a.py", "def test_a(): pass\n");
    write(
        d.path(),
        "hang.py",
        "import os, subprocess, sys, time\n\
         kw = dict(creationflags=subprocess.CREATE_NEW_PROCESS_GROUP) if os.name == 'nt' else dict(start_new_session=True)\n\
         p = subprocess.Popen([sys.executable, '-c', 'import time\\nwhile True: time.sleep(0.1)'], **kw)\n\
         open('grandchild.pid', 'w').write(str(p.pid))\n\
         time.sleep(600)\n",
    );
    write(d.path(), "trimtest.toml", &format!("{config}[runner]\npython = \"python3 hang.py\"\n"));
    assert!(bin().arg("--root").arg(d.path()).arg("record").output().unwrap().status.success());
    write(d.path(), "tests/test_a.py", "def test_a(): assert True\n");
    d
}

fn check_killed(d: &Path, args: &[&str]) {
    let started = Instant::now();
    let o = bin().arg("--root").arg(d).args(["run"]).args(args).output().unwrap();
    assert!(started.elapsed() < Duration::from_secs(60), "the run must end soon after the timeout, took {:?}", started.elapsed());
    assert_eq!(o.status.code(), Some(1), "a timeout is a failure: {}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stderr).contains("was killed"), "{}", String::from_utf8_lossy(&o.stderr));
    let pid: u32 = std::fs::read_to_string(d.join("grandchild.pid")).unwrap().trim().parse().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    if alive(pid) {
        trimtest_core::proc::kill_pid(pid);
        panic!("the grandchild in its own session survived the timeout");
    }
    let failed = std::fs::read_to_string(d.join(".trimtest/lastfailed.json")).unwrap_or_default();
    assert!(failed.contains("tests/test_a.py"), "the timed-out test is remembered for the next run: {failed}");
}

#[test]
fn timeout_flag_kills_the_runner_and_its_descendants() {
    let d = hanging_repo("");
    // 20s: on a loaded Windows runner a cold `python` start has taken over 2s, and over 5s, so the run
    // was killed before the script had written the pid file it is checked for. The assertion below
    // still requires the whole run to finish well inside a minute.
    check_killed(d.path(), &["--timeout", "20"]);
}

#[test]
fn timeout_from_config_applies() {
    let d = hanging_repo("timeout = 2\n");
    check_killed(d.path(), &[]);
}

#[test]
fn total_timeout_flag_ends_a_run_even_when_the_per_command_limit_is_far_off() {
    let d = hanging_repo("timeout = 3000\n");
    check_killed(d.path(), &["--total-timeout", "2"]);
}

#[test]
fn total_timeout_from_config_applies() {
    let d = hanging_repo("total_timeout = 2\n");
    check_killed(d.path(), &[]);
}
