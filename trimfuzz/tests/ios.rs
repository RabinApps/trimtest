//! The iOS engine against a stand-in for Apple's tools, `examples/fake_xcode.rs`. The CI job `ios` runs it on a real
//! simulator, with tests/fixtures/ios/on-simulator.sh.
#![cfg(unix)]
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct Project(TempDir);

impl Project {
    /// An app with this bug, on a simulator that runs.
    fn new(bug: &str, more: &str) -> Project {
        let p = Project(tempfile::tempdir().unwrap());
        std::fs::write(p.path("trimfuzz.toml"), format!("[[ios]]\nname = \"shop\"\nbundle_id = \"com.acme.shop\"\nactions = 40\nhang = 2\n{more}\n")).unwrap();
        for folder in ["bin", "home", "tmp", "xcode/Shop.app/Frameworks", "Shop.app"] {
            std::fs::create_dir_all(p.path(folder)).unwrap();
        }
        // Cargo builds the examples together with the tests, in a folder beside the program.
        let built = Path::new(env!("CARGO_BIN_EXE_trimfuzz")).parent().unwrap().join("examples/fake_xcode");
        for tool in ["xcrun", "xcodebuild", "plutil", "sample"] {
            std::fs::copy(&built, p.path("bin").join(tool)).unwrap();
        }
        p.state("bug", bug);
        p.state("state", "Booted");
        p.state("installed", "");
        p
    }

    fn state(&self, name: &str, value: &str) {
        std::fs::write(self.path("xcode").join(name), value).unwrap();
    }

    fn commands(&self) -> String {
        std::fs::read_to_string(self.path("xcode/commands")).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_trimfuzz"));
        c.current_dir(self.0.path()).arg("--config").arg(self.path("trimfuzz.toml")).arg("--allow-network").args(args);
        let path = std::env::join_paths(std::iter::once(self.path("bin")).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
        c.env("PATH", path).env("HOME", self.path("home")).env_remove("XDG_CACHE_HOME").env("TMPDIR", self.path("tmp")).env("FAKE_XCODE", self.path("xcode")).env("TRIMFUZZ_TEST_REPORT_SECONDS", "3");
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn fuzz(&self) -> Value {
        let out = self.run(&["fuzz", "--json", "--seed", "1", "--time", "3"]);
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
        let found = !summary[0]["failures"].as_array().unwrap().is_empty();
        assert_eq!(out.status.code(), Some(i32::from(found)), "{}", text(&out));
        self.is_tidy();
        summary[0].clone()
    }

    /// The one failure that a run finds. It must fail again when replayed.
    fn finds(&self, kind: &str, signature: &str) {
        let summary = self.fuzz();
        let failures = summary["failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1, "{summary:#}");
        assert_eq!((failures[0]["kind"].as_str(), failures[0]["signature"].as_str()), (Some(kind), Some(signature)), "{summary:#}");
        assert_eq!(failures[0]["repeats"], true, "{summary:#}");
        let id = failures[0]["id"].as_str().unwrap();
        let replay = self.run(&["replay", "shop", id]);
        assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
        assert!(text(&replay).contains(signature), "{}", text(&replay));
        self.is_tidy();
    }

    fn fails(&self, why: &str) {
        let out = self.run(&["fuzz", "--time", "20"]);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
        assert!(text(&out).contains(why), "{}", text(&out));
        self.is_tidy();
    }

    /// Nothing is left behind, and neither the app nor the test still runs.
    fn is_tidy(&self) {
        assert_eq!(std::fs::read_dir(self.path("tmp")).unwrap().count(), 0, "temporary files");
        let commands = self.commands();
        let count = |what: &str| commands.matches(what).count();
        let sessions = count("xcodebuild test-without-building");
        assert_eq!((count("com.acme.shop\n") >= sessions, count("trimfuzz.runner.xctrunner\n")), (true, sessions), "{commands}");
        #[cfg(target_os = "linux")]
        assert_eq!(self.processes(), 0);
    }

    /// The processes that were started for this project.
    #[cfg(target_os = "linux")]
    fn processes(&self) -> usize {
        let mine = self.0.path().to_str().unwrap();
        let all = std::fs::read_dir("/proc").unwrap().flatten();
        all.filter(|p| std::fs::read(p.path().join("cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).contains(mine))).count()
    }
}

fn text(o: &Output) -> String {
    format!("{}\n{}\n{}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

const SWIFT: &str = "Fatal error: Index out of range at Cart.total() (Shop)";

#[test]
fn finds_replays_and_shortens_a_crash() {
    let p = Project::new("swift", "");
    p.finds("uncaught", SWIFT);
    let again = p.fuzz();
    assert_eq!(again["failures"][0]["new"], false, "a second run knows the failure: {again:#}");
    let id = again["failures"][0]["id"].as_str().unwrap();
    let out = p.run(&["minimize", "shop", id]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let input = std::fs::read_to_string(p.path(&format!(".trimfuzz/shop/failures/{id}/input"))).unwrap();
    let names: Vec<String> = input.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["name"].as_str().unwrap().into()).collect();
    assert_eq!(names, ["Add", "Add", "Pay"]);
    assert_eq!(p.commands().matches("build-for-testing").count(), 1, "the test is built once");
    // Once it is fixed, it does not fail.
    p.state("bug", "none");
    let fixed = p.run(&["replay", "shop"]);
    assert_eq!(fixed.status.code(), Some(0), "{}", text(&fixed));
}

#[test]
fn finds_a_crash_in_native_code() {
    Project::new("native", "").finds("crash", "SIGSEGV at Cart.total() (Shop)");
}

#[test]
fn an_app_that_ends_without_a_report_has_crashed_too() {
    let p = Project::new("quiet", "");
    let summary = p.fuzz();
    assert_eq!(summary["failures"][0]["signature"], "the app ended without a crash report", "{summary:#}");
}

#[test]
fn a_crash_whose_report_is_late_is_named_after_the_second_one() {
    Project::new("late", "").finds("uncaught", SWIFT);
}

#[test]
fn finds_an_app_that_does_not_answer() {
    Project::new("hang", "").finds("hang", "not responding at Cart.sync() (Shop)");
}

#[test]
fn finds_an_error_in_dart_after_which_the_app_goes_on() {
    let p = Project::new("dart", "");
    std::fs::create_dir(p.path("xcode/Shop.app/Frameworks/Flutter.framework")).unwrap();
    p.finds("uncaught", "Dart Bad state at Cart.total (package:shop/cart.dart:42:17)");
}

#[test]
fn finds_an_error_in_the_web_view_of_a_capacitor_app() {
    let p = Project::new("page", "");
    std::fs::write(p.path("xcode/Shop.app/capacitor.config.json"), "{}").unwrap();
    p.finds("uncaught", "JavaScript TypeError at shop.js:8:16");
    p.state("bug", "page, unheard");
    let summary = p.fuzz();
    assert!(summary["notes"].to_string().contains("or in a web view may have gone unseen"), "{summary:#}");
}

/// The test starts the app again, and uses it as if nothing had happened.
#[test]
fn finds_a_crash_of_a_capacitor_app_before_the_test_comes_to_it() {
    let p = Project::new("crash before the test", "");
    std::fs::write(p.path("xcode/Shop.app/capacitor.config.json"), "{}").unwrap();
    p.finds("uncaught", SWIFT);
}

#[test]
fn an_app_without_bugs_has_no_failures() {
    let p = Project::new("none", "app = \"Shop.app\"\nfresh = true\navoid = [\"^Delete\"]");
    let summary = p.fuzz();
    assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
    assert!(summary["runs"].as_u64().unwrap() > 0, "{summary:#}");
    let (commands, sessions) = (p.commands(), summary["corpus"].as_u64().unwrap() as usize);
    assert_eq!(commands.matches("simctl uninstall").count(), sessions, "{commands}");
    // Every session is in the log, and can be played again.
    let log = std::fs::read_to_string(p.path(".trimfuzz/shop/log.jsonl")).unwrap();
    let entry: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    let replay = p.run(&["replay", "shop", &entry["input"].as_str().unwrap()[..12]]);
    assert_eq!(replay.status.code(), Some(0), "{}", text(&replay));
}

#[test]
fn a_failure_that_does_not_repeat_is_saved_and_says_so() {
    let summary = Project::new("once", "").fuzz();
    assert_eq!((&summary["failures"][0]["signature"], &summary["failures"][0]["repeats"]), (&SWIFT.into(), &false.into()), "{summary:#}");
}

#[test]
fn a_failure_that_stays_away_once_is_still_replayed_and_shrunk() {
    let p = Project::new("swift", "");
    p.finds("uncaught", SWIFT);
    let id = p.fuzz()["failures"][0]["id"].as_str().unwrap().to_string();
    for (args, code) in [(&["replay", "shop"][..], 1), (&["minimize", "shop", &id], 0)] {
        p.state("bug", "swift, but not now");
        let out = p.run(args);
        assert_eq!(out.status.code(), Some(code), "{}", text(&out));
    }
    p.state("bug", "none");
    let out = p.run(&["minimize", "shop", &id]);
    assert!(text(&out).contains("did not fail this way again in 3 tries"), "{}", text(&out));
}

#[test]
fn a_session_that_breaks_off_is_tried_again() {
    let p = Project::new("swift", "");
    p.finds("uncaught", SWIFT);
    let id = p.fuzz()["failures"][0]["id"].as_str().unwrap().to_string();
    for args in [&["replay", "shop"][..], &["minimize", "shop", &id]] {
        p.state("stumbles", "1");
        let out = p.run(args);
        assert_eq!(out.status.code(), Some(i32::from(args[0] == "replay")), "{}", text(&out));
        assert!(!p.path("xcode/stumbles").exists());
    }
    // One that never gets to its end is an error.
    p.state("stumbles", "9");
    let out = p.run(&["replay", "shop"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("the test did not end"), "{}", text(&out));
}

/// A slow Mac must not make a failure look fixed.
#[test]
fn a_replay_that_runs_out_of_time_does_not_say_that_the_failure_is_gone() {
    let p = Project::new("swift", "");
    p.finds("uncaught", SWIFT);
    p.state("bug", "no time");
    let out = p.run(&["replay", "shop"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("the time was up"), "{}", text(&out));
    assert!(!text(&out).contains("no failure"), "{}", text(&out));
}

#[test]
fn a_replay_of_several_shows_what_it_saw_before_the_time_was_up() {
    let p = Project::new("swift", "");
    p.finds("uncaught", SWIFT);
    p.state("bug", "native");
    p.fuzz();
    p.state("bug", "once, then no time");
    let out = p.run(&["replay", "shop"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("the time was up") && text(&out).contains(SWIFT), "{}", text(&out));
}

#[test]
fn a_failure_that_could_not_be_tried_again_is_still_shown() {
    let summary = Project::new("swift, then stumbles", "").fuzz();
    assert_eq!((&summary["failures"][0]["signature"], &summary["failures"][0]["repeats"]), (&SWIFT.into(), &false.into()), "{summary:#}");
}

#[test]
fn what_cannot_be_used_is_an_error_that_says_what_to_do() {
    let off = Project::new("none", "");
    off.state("state", "Shutdown");
    off.fails("xcrun simctl boot \"iPhone 17\"");
    let absent = Project::new("none", "");
    std::fs::remove_file(absent.path("xcode/installed")).unwrap();
    absent.fails("com.acme.shop is not installed on iPhone 17. Install it, or set `app`");
    Project::new("none", "app = \"None.app\"").fails("Build the app for the simulator first");
    Project::new("build", "").fails("no such module 'XCTest'");
    Project::new("no test", "").fails("the runner did not start");
}

#[test]
fn without_xcode_it_says_that_it_needs_a_mac() {
    let p = Project::new("none", "");
    let out = p.command(&["fuzz"]).env("PATH", p.path("none")).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("needs a Mac with Xcode"), "{}", text(&out));
}

#[test]
fn ctrl_c_ends_the_session_and_shows_what_was_found() {
    let p = Project::new("slow", "");
    let child = p.command(&["fuzz", "--time", "600"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let started = Instant::now();
    while !std::fs::read_to_string(p.path("xcode/commands")).is_ok_and(|c| c.contains("test-without-building")) {
        assert!(started.elapsed().as_secs() < 60, "no session started");
        std::thread::sleep(Duration::from_millis(50));
    }
    Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(started.elapsed().as_secs() < 60);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(text(&out).contains("shop: "), "{}", text(&out));
    p.is_tidy();
}
