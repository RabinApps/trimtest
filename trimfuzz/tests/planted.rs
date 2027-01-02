//! trimfuzz must find every bug in examples/planted.rs, and nothing in its clean program.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

/// Cargo builds the examples together with the tests, in a folder beside the program.
fn planted() -> String {
    let folder = Path::new(env!("CARGO_BIN_EXE_trimfuzz")).parent().unwrap().join("examples");
    folder.join(format!("planted{}", std::env::consts::EXE_SUFFIX)).to_str().unwrap().to_string()
}

struct Project(TempDir);

impl Project {
    fn new(config: &str) -> Project {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("trimfuzz.toml"), config.replace("PLANTED_BIN", &planted().replace('\\', "/"))).unwrap();
        Project(dir)
    }

    fn target(program: &str, rest: &str) -> Project {
        Project::new(&format!("[limits]\ntimeout = 2\nmemory_mb = 400\n[[target]]\nname = \"t\"\ncommand = [\"PLANTED_BIN\", \"{program}\"]\n{rest}\n"))
    }

    fn write(self, name: &str, data: &[u8]) -> Project {
        std::fs::write(self.path().join(name), data).unwrap();
        self
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_trimfuzz"));
        c.current_dir(self.path()).args(args);
        if !cfg!(target_os = "linux") {
            c.arg("--allow-network");
        }
        c.output().unwrap()
    }

    fn fuzz(&self, time: &str) -> Value {
        self.fuzz_from("1", time)
    }

    fn fuzz_from(&self, seed: &str, time: &str) -> Value {
        let out = self.run(&["fuzz", "--json", "--seed", seed, "--jobs", "2", "--time", time]);
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
        let failed = !summary[0]["failures"].as_array().unwrap().is_empty();
        assert_eq!(out.status.code(), Some(i32::from(failed)), "{}", text(&out));
        summary[0].clone()
    }

    /// Fuzzes until there is a failure, which must be the only one and of this kind. Starting a program takes several
    /// times longer on some systems, so a slow computer gets more rounds. Each has a new seed and starts from nothing,
    /// because the inputs of a round that found nothing make the next one less likely to find something.
    fn finds(&self, kind: &str) -> Value {
        let found = |s: &Value| !s["failures"].as_array().unwrap().is_empty();
        let mut summary = self.fuzz("8");
        for seed in ["2", "3", "4", "5"] {
            if found(&summary) {
                break;
            }
            std::fs::remove_dir_all(self.path().join(".trimfuzz")).unwrap();
            summary = self.fuzz_from(seed, "8");
        }
        let failures = summary["failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1, "{summary:#}");
        assert_eq!(failures[0]["kind"], kind, "{summary:#}");
        assert_eq!(failures[0]["repeats"], true, "{summary:#}");
        failures[0].clone()
    }

    fn input_of(&self, failure: &Value) -> PathBuf {
        self.path().join(".trimfuzz/t/failures").join(failure["id"].as_str().unwrap()).join("input")
    }
}

fn text(o: &Output) -> String {
    format!("{}\n{}\n{}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

const STDIN: &str = "input = \"stdin\"";

#[test]
fn a_program_that_handles_everything_has_no_failures() {
    let p = Project::target("clean", STDIN);
    let summary = p.fuzz("5");
    assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
    assert!(summary["runs"].as_u64().unwrap() > 100, "{summary:#}");
}

#[test]
fn finds_a_panic_and_replays_and_shrinks_it() {
    let p = Project::target("panic", STDIN);
    let failure = p.finds("uncaught");
    assert!(failure["signature"].as_str().unwrap().contains("planted.rs:"), "{failure:#}");
    let id = failure["id"].as_str().unwrap();

    let replay = p.run(&["replay", "t", id]);
    assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("panicked at"), "{}", text(&replay));

    let shrunk = p.run(&["minimize", "t", id]);
    assert!(shrunk.status.success(), "{}", text(&shrunk));
    let least = std::fs::read(p.input_of(&failure)).unwrap();
    assert!(least.len() <= 5 && least.starts_with(b"%"), "{least:?}");
    assert_eq!(p.run(&["replay", "t"]).status.code(), Some(1), "all failures are replayed without a name");

    let report = p.run(&["report", "--format", "json"]);
    let report: Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(report[0]["size"], least.len());

    assert_eq!(p.finds("uncaught")["new"], false, "a second run knows the failure");
}

#[test]
fn finds_a_stack_overflow() {
    let p = Project::target("overflow", STDIN);
    p.finds("crash");
}

#[test]
fn finds_an_abort() {
    Project::target("crash", STDIN).finds("crash");
}

#[test]
fn finds_work_that_grows_too_fast() {
    let p = Project::target("slow", "input = \"stdin\"\nseeds = [\"seed\"]").write("seed", b"1+1");
    p.finds("hang");
}

/// Elsewhere there is no way to tell shared memory apart.
#[cfg(target_os = "linux")]
#[test]
fn memory_that_is_shared_with_a_child_counts_once() {
    let summary = Project::target("parent", "input = \"stdin\"").fuzz("4");
    assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
    assert!(summary["runs"].as_u64().unwrap() > 0, "{summary:#}");
}

#[test]
fn finds_runaway_memory() {
    let p = Project::target("memory", "input = \"stdin\"\nseeds = [\"seed\"]").write("seed", b"size=1048576");
    p.finds("memory");
}

#[test]
fn finds_bugs_in_arguments_variables_and_files() {
    Project::target("args", "input = \"args\"\ndictionary = [\"--level\", \"--quiet\"]").finds("uncaught");
    Project::target("env", "input = \"env\"\nvariable = \"PLANTED\"").finds("uncaught");
    let p = Project::new("[[target]]\nname = \"t\"\ncommand = [\"PLANTED_BIN\", \"file\", \"{input}\"]\ninput = \"file\"\nfile = \"a/b.txt\"");
    p.finds("uncaught");
}

#[test]
fn an_exit_code_fails_only_when_the_config_says_so() {
    let summary = Project::target("exit", STDIN).fuzz("3");
    assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
    let failure = Project::target("exit", "input = \"stdin\"\nok_exit = [0, 1]").finds("rule");
    assert!(failure["signature"].as_str().unwrap().contains("exit code 3"), "{failure:#}");
}

#[test]
fn every_logged_input_can_be_made_again() {
    let p = Project::target("clean", "input = \"stdin\"\ndictionary = [\"word\"]");
    p.fuzz("2");
    let log = std::fs::read_to_string(p.path().join(".trimfuzz/t/log.jsonl")).unwrap();
    let entries: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(entries.len() > 50);
    // Spread over the run, and among them inputs made from others.
    for e in entries.iter().step_by(entries.len() / 10) {
        let out = p.run(&["replay", "t", e["input"].as_str().unwrap()]);
        assert!(out.status.success(), "{e}: {}", text(&out));
        assert!(String::from_utf8_lossy(&out.stdout).contains("no failure"), "{}", text(&out));
    }
}

#[test]
fn a_fresh_folder_hides_what_an_earlier_run_left() {
    let dirty = Project::target("state", "input = \"stdin\"").fuzz("2");
    // It fails only after another run, so it does not repeat in a new folder.
    assert_eq!(dirty["failures"][0]["repeats"], false, "{dirty:#}");
    let fresh = Project::target("state", "input = \"stdin\"\nfresh = true").fuzz("2");
    assert_eq!(fresh["failures"].as_array().unwrap().len(), 0, "{fresh:#}");
}

/// The listener is outside the network that trimfuzz makes, so it can be reached only when that is allowed.
#[cfg(target_os = "linux")]
#[test]
fn programs_cannot_reach_the_network_unless_allowed() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let p = Project::target("network", "input = \"stdin\"\nseeds = [\"seed\"]").write("seed", port.as_bytes());
    let closed = p.run(&["fuzz", "--time", "1"]);
    assert_eq!(closed.status.code(), Some(0), "{}", text(&closed));
    let open = p.run(&["fuzz", "--time", "1", "--allow-network"]);
    assert_eq!(open.status.code(), Some(1), "{}", text(&open));
}

#[cfg(unix)]
#[test]
fn a_program_left_running_is_ended() {
    let p = Project::target("leftover", "input = \"stdin\"");
    let pid = p.path().join("pid");
    let config = std::fs::read_to_string(p.path().join("trimfuzz.toml")).unwrap();
    std::fs::write(p.path().join("trimfuzz.toml"), format!("{config}env = {{ PID_FILE = {pid:?} }}\n")).unwrap();
    let out = p.run(&["fuzz", "--time", "1"]);
    assert!(out.status.success(), "{}", text(&out));
    let pid: u32 = std::fs::read_to_string(pid).unwrap().parse().unwrap();
    assert!(!trimtest_core::proc::pid_alive(pid));
}

/// Ctrl-C ends the run, and what was found so far is still shown.
#[cfg(unix)]
#[test]
fn a_signal_stops_the_run_and_the_program() {
    let p = Project::target("sleep", "input = \"stdin\"\nlimits = { timeout = 60 }");
    let mut c = Command::new(env!("CARGO_BIN_EXE_trimfuzz"));
    c.current_dir(p.path()).args(["fuzz", "--time", "60"]);
    if !cfg!(target_os = "linux") {
        c.arg("--allow-network");
    }
    let started = std::time::Instant::now();
    let child = c.stdout(std::process::Stdio::piped()).spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(started.elapsed().as_secs() < 20);
    assert!(String::from_utf8_lossy(&out.stdout).contains("t: "), "{}", text(&out));
}

#[test]
fn a_target_that_cannot_start_is_an_error_and_not_a_finding() {
    let p = Project::new("[[target]]\nname = \"t\"\ncommand = [\"no-such-program-here\"]\ninput = \"stdin\"");
    let out = p.run(&["fuzz", "--time", "1"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no-such-program-here"), "{}", text(&out));
    let p = Project::target("clean", STDIN);
    assert_eq!(p.run(&["fuzz", "other"]).status.code(), Some(2));
}
