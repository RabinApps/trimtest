//! trimfuzz must find every bug that is planted in tests/fixtures/api/server.py, and nothing in the server without them.
//!
//! Needs Python 3 for the server and `uv` for Schemathesis. Without them a test only says so, unless
//! `TRIMFUZZ_REQUIRE_TOOLS=1`, which CI sets.
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;
use trimtest_core::proc;

const SECRETS: [(&str, &str); 2] = [("ANNE_TOKEN", "anne-7c1f0e55"), ("BOB_TOKEN", "bob-2d94ab31")];
const FROM_SPEC: &str = "spec_url = \"/openapi.json\"";
/// Each planted bug, and the one failure that it must give.
const BUGS: [(&str, &str, &str); 8] = [
    ("empty-title", "http", "error at server.py:"),
    ("after-delete", "http", "error at server.py:"),
    ("null-pages", "spec", "answer breaks /components/schemas/Note/properties/pages"),
    ("native-crash", "crash", "the server ended during GET /search"),
    ("endless", "hang", "GET /total was not answered in time"),
    ("open-read", "access", "GET /notes/{note_id}: another user can read"),
    ("open-write", "access", "PUT /notes/{note_id}: another user can change"),
    ("open-delete", "access", "DELETE /notes/{note_id}: anyone, without signing in, can change"),
];

/// Whether the outside tools are there. Says so when they are not, and fails when they must be.
fn ready() -> bool {
    for tool in ["python3", "uv"] {
        let argv = [tool.to_string(), "--version".to_string()];
        if !proc::command(&argv, Path::new(".")).output().is_ok_and(|o| o.status.success()) {
            assert!(std::env::var_os("TRIMFUZZ_REQUIRE_TOOLS").is_none_or(|v| v != "1"), "{tool} is missing");
            println!("skipped: {tool} is missing");
            return false;
        }
    }
    true
}

struct Project {
    folder: TempDir,
    port: u16,
}

impl Project {
    /// The fixture server with these bugs, described by `spec`.
    fn new(bugs: &str, spec: &str) -> Project {
        let folder = tempfile::tempdir().unwrap();
        // Free a moment ago. On Linux every run has a network of its own anyway.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let project = Project { folder, port };
        for file in ["server.py", "openapi.json", "traffic.har"] {
            let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/api").join(file)).unwrap();
            std::fs::write(project.path().join(file), text.replace("127.0.0.1:8080", &format!("127.0.0.1:{port}"))).unwrap();
        }
        project.configure(bugs, spec);
        project
    }

    fn configure(&self, bugs: &str, spec: &str) {
        let port = self.port;
        let server = format!("{{ command = [\"python3\", \"server.py\", \"{port}\"], env = {{ BUGS = \"{bugs}\", PID_FILE = \"pid\" }} }}");
        self.write_config(&format!("{spec}\nserver = {server}\nuser = {{ Authorization = \"Bearer ${{ANNE_TOKEN}}\" }}\nother_user = {{ Authorization = \"Bearer ${{BOB_TOKEN}}\" }}"));
    }

    fn write_config(&self, rest: &str) {
        let config = format!("[limits]\ntimeout = 3\n[[api]]\nname = \"notes\"\nurl = \"http://127.0.0.1:{}\"\n{rest}\n", self.port);
        std::fs::write(self.path().join("trimfuzz.toml"), config).unwrap();
    }

    fn path(&self) -> &Path {
        self.folder.path()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_trimfuzz"));
        c.current_dir(self.path()).args(args).envs(SECRETS);
        if !cfg!(target_os = "linux") {
            c.arg("--allow-network");
        }
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn fuzz(&self, seed: &str, time: &str) -> Value {
        let out = self.run(&["fuzz", "--json", "--seed", seed, "--time", time]);
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
        let failed = !summary[0]["failures"].as_array().unwrap().is_empty();
        assert_eq!(out.status.code(), Some(i32::from(failed)), "{}", text(&out));
        summary[0].clone()
    }

    /// Fuzzes with new seeds until each of these bugs was found, and gives all failures.
    fn finds(&self, bugs: &[(&str, &str, &str)]) -> Vec<Value> {
        let mut failures = Vec::new();
        for seed in ["1", "2", "3", "4", "5", "6"] {
            self.fuzz(seed, "20");
            let report = self.run(&["report", "--format", "json"]);
            failures = serde_json::from_slice::<Vec<Value>>(&report.stdout).unwrap();
            if failures.len() >= bugs.len() {
                break;
            }
        }
        let shown = serde_json::to_string_pretty(&failures).unwrap();
        assert_eq!(failures.len(), bugs.len(), "one failure for each bug: {shown}");
        for (bug, kind, signature) in bugs {
            let same = |f: &&Value| f["kind"] == *kind && f["signature"].as_str().unwrap().starts_with(signature);
            assert!(failures.iter().any(|f| same(&f)), "{bug}: {shown}");
        }
        assert!(failures.iter().all(|f| f["repeats"] == true), "{shown}");
        failures
    }
}

fn text(o: &Output) -> String {
    format!("{}\n{}\n{}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn names(bugs: &[(&str, &str, &str)]) -> String {
    bugs.iter().map(|b| b.0).collect::<Vec<_>>().join(" ")
}

fn assert_no_secret(folder: &Path) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_no_secret(&path);
        } else {
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            assert!(SECRETS.iter().all(|(_, s)| !text.contains(s)), "a secret is in {}", path.display());
        }
    }
}

#[test]
fn finds_every_planted_bug_and_replays_it() {
    if !ready() {
        return;
    }
    let p = Project::new(&names(&BUGS), FROM_SPEC);
    let failures = p.finds(&BUGS);
    assert_no_secret(p.path());

    let replay = p.run(&["replay", "notes"]);
    let shown = String::from_utf8_lossy(&replay.stdout).into_owned();
    assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
    for f in &failures {
        let (id, kind, signature) = (f["id"].as_str().unwrap(), f["kind"].as_str().unwrap(), f["signature"].as_str().unwrap());
        assert!(shown.contains(&format!("{id}: {kind} ({signature})")), "{id}: {shown}");
    }

    p.configure("", FROM_SPEC);
    let fixed = p.run(&["replay", "notes"]);
    assert!(fixed.status.success(), "nothing fails once the bugs are gone: {}", text(&fixed));
}

#[test]
fn finds_the_bugs_from_recorded_traffic_alone() {
    if !ready() {
        return;
    }
    // Without a spec there is nothing for an answer to break, and nothing says that an operation needs a sign-in.
    let bugs: Vec<_> = BUGS.into_iter().filter(|b| !matches!(b.0, "null-pages" | "open-delete")).collect();
    let p = Project::new(&names(&bugs), "har = [\"*.har\"]");
    std::fs::remove_file(p.path().join("openapi.json")).unwrap();
    std::fs::write(p.path().join("openapi.json"), "{}").unwrap();
    p.finds(&bugs);
    assert_eq!(p.run(&["replay", "notes"]).status.code(), Some(1));
}

/// The server takes only codes that nobody could make up from the spec.
#[test]
fn recorded_values_lead_further_into_an_api_with_a_spec() {
    if !ready() {
        return;
    }
    let bug = [("team-code", "http", "error at server.py:")];
    let with_traffic = format!("{FROM_SPEC}\nhar = [\"traffic.har\"]\nexclude = [\"GET /total\"]");
    let p = Project::new(&names(&bug), &with_traffic);
    p.finds(&bug);
    p.configure("", &with_traffic);
    let summary = p.fuzz("1", "15");
    assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
    assert!(!summary["notes"].to_string().contains("POST /invites"), "its requests are accepted: {summary:#}");
    let log = std::fs::read_to_string(p.path().join(".trimfuzz/notes/log.jsonl")).unwrap();
    assert!(log.contains("/search") && !log.contains("/total"), "what is excluded is not called");
}

#[test]
fn a_correct_server_has_no_failures() {
    if !ready() {
        return;
    }
    for spec in ["spec = \"openapi.json\"", "har = [\"traffic.har\"]"] {
        let summary = Project::new("", spec).fuzz("7", "15");
        assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
        assert!(summary["runs"].as_u64().unwrap() > 50, "{summary:#}");
        assert!(summary["notes"].to_string().contains("operations accepted a request"), "{summary:#}");
    }
}

/// Only an answer that breaks the spec needs Schemathesis to be judged.
#[test]
fn replays_a_server_error_without_schemathesis() {
    if !ready() {
        return;
    }
    let bug = &BUGS[..1];
    let p = Project::new(&names(bug), FROM_SPEC);
    p.finds(bug);
    // Two folders, because `uv` locks both and would wait for itself.
    let empty = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let without = |args: &[&str]| p.command(args).env("UV_OFFLINE", "1").env("UV_CACHE_DIR", empty[0].path()).env("UV_TOOL_DIR", empty[1].path()).output().unwrap();
    let replay = without(&["replay", "notes"]);
    assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("IndexError"), "{}", text(&replay));
    let fuzz = without(&["fuzz", "--time", "2"]);
    assert_eq!(fuzz.status.code(), Some(2), "a run that did nothing is not a pass: {}", text(&fuzz));
    assert!(String::from_utf8_lossy(&fuzz.stderr).contains("could not get Schemathesis"), "{}", text(&fuzz));
}

#[test]
fn what_cannot_run_is_an_error_and_not_a_pass() {
    if !ready() {
        return;
    }
    let p = Project::new("", FROM_SPEC);
    let fails_with = |why: &str| {
        let out = p.run(&["fuzz", "--time", "2"]);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
        assert!(String::from_utf8_lossy(&out.stderr).contains(why), "{why}: {}", text(&out));
    };
    p.write_config(FROM_SPEC);
    fails_with("nothing answers at");
    p.write_config(&format!("{FROM_SPEC}\nserver = {{ command = [\"python3\", \"no-such-file.py\"] }}"));
    fails_with("no-such-file.py");
    p.configure("", "spec_url = \"/no-such-spec.json\"");
    fails_with("Schemathesis sent nothing");
    p.write_config(&format!("{FROM_SPEC}\nuser = {{ Authorization = \"Bearer ${{NO_SUCH_VARIABLE}}\" }}"));
    fails_with("NO_SUCH_VARIABLE");
}

#[cfg(unix)]
#[test]
fn a_signal_ends_the_run_and_the_server() {
    if !ready() {
        return;
    }
    let p = Project::new("", FROM_SPEC);
    let started = std::time::Instant::now();
    let child = p.command(&["fuzz", "--time", "120"]).stdout(std::process::Stdio::piped()).spawn().unwrap();
    // Wait for the run itself, not only for the server.
    let log = p.path().join(".trimfuzz/notes/log.jsonl");
    while !std::fs::metadata(&log).is_ok_and(|m| m.len() > 0) {
        assert!(started.elapsed().as_secs() < 100, "the run did not begin");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let stopped = std::time::Instant::now();
    Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(stopped.elapsed().as_secs() < 20);
    assert!(String::from_utf8_lossy(&out.stdout).contains("notes: "), "{}", text(&out));
    let pid: u32 = std::fs::read_to_string(p.path().join("pid")).unwrap().parse().unwrap();
    assert!(!proc::pid_alive(pid));
}
