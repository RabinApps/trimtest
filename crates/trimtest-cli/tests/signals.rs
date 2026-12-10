//! A signal sent to the `trimtest` process alone must not leave the runners it started alive. The runner is a
//! fake `node` on PATH, so these need no real tool.
#![cfg(unix)]

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use trimtest_core::proc::{kill_pid, pid_alive};

const MATH: &str = "function add(a, b) { return a + b; }\nmodule.exports = { add };\n";

/// Passes at once, unless `hang` exists and `src/math.js` is not the copy in `unmutated` (if any): then it starts a grandchild, reports both process ids and waits.
const FAKE_NODE: &str = "#!/bin/sh\n[ -e \"$FAKE_DIR/hang\" ] || exit 0\ncmp -s src/math.js \"$FAKE_DIR/unmutated\" && exit 0\nsleep 600 &\necho \"$$ $!\" > \"$FAKE_DIR/pids.tmp\"\nmv \"$FAKE_DIR/pids.tmp\" \"$FAKE_DIR/pids\"\nwait\n";

struct Project {
    repo: tempfile::TempDir,
    fake: tempfile::TempDir,
}

impl Project {
    fn new() -> Project {
        use std::os::unix::fs::PermissionsExt;
        let p = Project { repo: tempfile::tempdir().unwrap(), fake: tempfile::tempdir().unwrap() };
        for (rel, content) in [
            ("package.json", r#"{"name":"n","private":true,"scripts":{"test":"node --test"}}"#),
            ("src/math.js", MATH),
            ("test/add.test.js", "const test = require('node:test');\nconst { add } = require('../src/math');\ntest('add', () => add(1, 2));\n"),
        ] {
            let path = p.repo.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let node = p.fake.path().join("node");
        std::fs::write(&node, FAKE_NODE).unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn command(&self, program: &str) -> Command {
        let path = std::env::join_paths(std::iter::once(self.fake.path().to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
        let mut c = Command::new(program);
        c.env("PATH", path).env("FAKE_DIR", self.fake.path()).stdout(Stdio::null()).stderr(Stdio::null());
        c
    }

    fn trimtest(&self, args: &[&str]) -> Command {
        use std::os::unix::process::CommandExt;
        let mut c = self.command(env!("CARGO_BIN_EXE_trimtest"));
        c.arg("--root").arg(self.repo.path()).args(args);
        // A CI runner or a background job may start us with these ignored, and trimtest leaves them so.
        // SAFETY: `signal` is async-signal-safe.
        unsafe {
            c.pre_exec(|| {
                for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                    libc::signal(signal, libc::SIG_DFL);
                }
                Ok(())
            });
        }
        c
    }

    fn hang(&self) {
        std::fs::write(self.fake.path().join("hang"), "").unwrap();
    }

    /// The runner's process id and its child's, once both are running.
    fn runner_pids(&self, trimtest: &mut Child) -> Vec<u32> {
        let start = Instant::now();
        loop {
            if let Ok(s) = std::fs::read_to_string(self.fake.path().join("pids")) {
                return s.split_whitespace().map(|p| p.parse().unwrap()).collect();
            }
            if start.elapsed() > Duration::from_secs(60) || trimtest.try_wait().unwrap().is_some() {
                let _ = trimtest.kill();
                panic!("the runner never started");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn send(signal: &str, child: &Child) {
    assert!(Command::new("kill").args([signal, &child.id().to_string()]).status().unwrap().success());
}

/// Panics, after cleaning up, if any of `pids` outlives trimtest.
fn assert_gone(pids: &[u32]) {
    let start = Instant::now();
    while pids.iter().any(|p| pid_alive(*p)) && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let left: Vec<u32> = pids.iter().copied().filter(|p| pid_alive(*p)).collect();
    left.iter().for_each(|p| kill_pid(*p));
    assert!(left.is_empty(), "runner processes outlived trimtest: {left:?}");
}

#[test]
fn a_signal_to_run_alone_kills_the_runner_tree() {
    use std::os::unix::process::ExitStatusExt;
    for (flag, number) in [("-TERM", libc::SIGTERM), ("-HUP", libc::SIGHUP), ("-INT", libc::SIGINT)] {
        let p = Project::new();
        p.hang();
        let mut child = p.trimtest(&["run", "--full"]).spawn().unwrap();
        let pids = p.runner_pids(&mut child);
        send(flag, &child);
        let status = child.wait().unwrap();
        assert_gone(&pids);
        assert_eq!(status.signal(), Some(number), "{flag}: trimtest still ends by the signal");
    }
}

#[test]
fn an_ignored_hangup_stays_ignored() {
    let p = Project::new();
    p.hang();
    // What `nohup` does: the signal is ignored before trimtest starts.
    let mut child = p.command("sh");
    child.args(["-c", "trap '' HUP; exec \"$0\" --root \"$1\" run --full", env!("CARGO_BIN_EXE_trimtest")]).arg(p.repo.path());
    let mut child = child.spawn().unwrap();
    let pids = p.runner_pids(&mut child);
    send("-HUP", &child);
    std::thread::sleep(Duration::from_millis(500));
    let survived = child.try_wait().unwrap().is_none() && pids.iter().all(|p| pid_alive(*p));
    send("-TERM", &child);
    child.wait().unwrap();
    assert_gone(&pids);
    assert!(survived, "an ignored SIGHUP must not stop the run");
}

#[test]
fn a_signal_to_verify_kills_the_runner_tree_and_restores_the_file() {
    for flag in ["-TERM", "-HUP", "-INT"] {
        let p = Project::new();
        assert!(p.trimtest(&["record"]).status().unwrap().success());
        let math = p.repo.path().join("src/math.js");
        let edited = "function add(a, b) { return a + b + 0; }\nmodule.exports = { add };\n";
        std::fs::write(&math, edited).unwrap();
        // Let the run on the unmodified tree pass, so the signal arrives while a mutant is on disk.
        std::fs::write(p.fake.path().join("unmutated"), edited).unwrap();
        p.hang();
        let mut child = p.trimtest(&["verify", "--mutations", "1"]).spawn().unwrap();
        let pids = p.runner_pids(&mut child);
        assert_ne!(std::fs::read_to_string(&math).unwrap(), edited, "{flag}: a mutant is on disk");
        send(flag, &child);
        let status = child.wait().unwrap();
        assert_gone(&pids);
        assert_eq!(status.code(), Some(130), "{flag}");
        assert_eq!(std::fs::read_to_string(&math).unwrap(), edited, "{flag}: the file is as the user left it");
    }
}
