//! trimfuzz must find the bug that tests/fixtures/desktop/shop.py can be started with, and nothing in the shop without
//! one. It needs GTK 3 for Python, Xvfb, D-Bus and at-spi2-core.
#![cfg(all(target_os = "linux", feature = "desktop"))]
use serde_json::Value;
use std::process::{Command, Output};
use tempfile::TempDir;

/// The system's own Python, for which distributions package GTK, unless a variable names another.
fn python() -> String {
    std::env::var("TRIMFUZZ_TEST_PYTHON").unwrap_or_else(|_| "/usr/bin/python3".into())
}

/// Whether the tools are there. Without them a test is skipped, unless `TRIMFUZZ_REQUIRE_TOOLS` is 1.
fn ready() -> bool {
    let works = |argv: &[&str]| Command::new(argv[0]).args(&argv[1..]).output().is_ok_and(|o| o.status.success());
    let python = python();
    let gtk = [python.as_str(), "-c", "import gi; gi.require_version('Gtk', '3.0')"];
    if works(&gtk) && works(&["dbus-run-session", "--", "xvfb-run", "-a", "true"]) {
        return true;
    }
    assert_ne!(std::env::var("TRIMFUZZ_REQUIRE_TOOLS").as_deref(), Ok("1"), "a tool is missing");
    eprintln!("skipped, because a tool is missing");
    false
}

struct Shop(TempDir);

impl Shop {
    fn new(bug: &str, more: &str) -> Shop {
        let dir = tempfile::tempdir().unwrap();
        let app = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/desktop/shop.py");
        let config = format!("[limits]\nmemory_mb = 500\n[[desktop]]\nname = \"shop\"\ncommand = [{:?}, {app:?}, {bug:?}]\nhang = 2\n{more}\n", python());
        std::fs::write(dir.path().join("trimfuzz.toml"), config).unwrap();
        Shop(dir)
    }

    /// On a screen and a bus of its own. The second bus, for assistive technology, has its place in the runtime folder.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("dbus-run-session");
        command.args(["--", "xvfb-run", "-a", env!("CARGO_BIN_EXE_trimfuzz")]).args(args).current_dir(self.0.path()).env("XDG_RUNTIME_DIR", self.0.path());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn fuzz(&self, time: u32, seed: u32) -> Vec<Value> {
        let out = self.run(&["fuzz", "--json", "--seed", &seed.to_string(), "--time", &time.to_string()]);
        // A service of the bus writes a line of its own.
        let all = String::from_utf8_lossy(&out.stdout);
        let json = all.find("[\n").map_or("", |at| &all[at..]);
        let summary: Value = serde_json::from_str(json).unwrap_or_else(|_| panic!("{}", text(&out)));
        summary[0]["failures"].as_array().unwrap_or_else(|| panic!("{}", text(&out))).clone()
    }

    /// Finds this failure and no other, replays it, and makes it as short as it can be. Every round goes another way, and a
    /// slow computer needs several.
    fn finds(&self, kind: &str, signature: &str, shortest: usize) {
        let found = (1..=12).map(|seed| self.fuzz(10, seed)).find(|f| !f.is_empty()).expect("a failure");
        let all: Vec<(&str, &str, bool)> = found.iter().map(|f| (f["kind"].as_str().unwrap(), f["signature"].as_str().unwrap(), f["repeats"].as_bool().unwrap())).collect();
        assert_eq!(all, [(kind, signature, true)]);
        let id = found[0]["id"].as_str().unwrap();
        let out = self.run(&["minimize", "shop", id]);
        assert!(out.status.success(), "{}", text(&out));
        let steps = std::fs::read_to_string(self.0.path().join(".trimfuzz/shop/failures").join(id).join("input")).unwrap();
        assert_eq!(steps.lines().count(), shortest, "{steps}");
        let out = self.run(&["replay", "shop"]);
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert!(text(&out).contains(signature), "{}", text(&out));
    }
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn finds_a_crash() {
    if ready() {
        Shop::new("crash", "").finds("crash", r#"aborted after press button "Pay""#, 3);
    }
}

#[test]
fn finds_an_error_that_the_app_survives() {
    if ready() {
        Shop::new("error", "").finds("uncaught", r#"ValueError: cannot pay for _ at shop.py:48"#, 3);
    }
}

/// The error is still in the output when the app crashes, and must not pass for the reason.
#[test]
fn finds_a_crash_after_an_error_that_the_app_survives() {
    if ready() {
        let shop = Shop::new("both", "");
        let mut found = std::collections::BTreeSet::new();
        for seed in 1..=12 {
            found.extend(shop.fuzz(10, seed).iter().map(|f| f["signature"].as_str().unwrap().to_string()));
            if found.len() > 1 {
                break;
            }
        }
        assert_eq!(found.into_iter().collect::<Vec<_>>(), ["ValueError: no money at shop.py:42", r#"aborted after press button "Pay""#]);
    }
}

/// On a Wayland desktop the variables still lead to the person's own screen, and so does the usual name without them.
#[test]
fn an_app_stays_on_the_screen_of_xvfb() {
    if ready() {
        let shop = Shop::new("screen", "");
        let own = std::os::unix::net::UnixListener::bind(shop.0.path().join("wayland-0")).unwrap();
        own.set_nonblocking(true).unwrap();
        for variable in [None, Some("no-such-screen")] {
            let mut command = shop.command(&["fuzz", "--time", "10"]);
            command.env_remove("WAYLAND_DISPLAY").envs(variable.map(|v| ("WAYLAND_DISPLAY", v)));
            let out = command.output().unwrap();
            assert!(out.status.success(), "{variable:?}: {}", text(&out));
            assert!(own.accept().is_err(), "{variable:?}: it went to the other screen");
        }
    }
}

#[test]
fn finds_a_hang() {
    if ready() {
        Shop::new("hang", "").finds("hang", r#"did not answer after press button "Pay""#, 3);
    }
}

#[test]
fn finds_a_crash_from_a_long_text() {
    if ready() {
        Shop::new("text", "").finds("crash", r#"aborted after type into text_field """#, 1);
    }
}

#[test]
fn finds_too_much_memory() {
    if ready() {
        Shop::new("memory", "").finds("memory", r#"used too much memory after press button "Pay""#, 3);
    }
}

#[test]
fn finds_a_bad_exit_code() {
    if ready() {
        Shop::new("exit", "ok_exit = [0]").finds("rule", r#"exit code 3: "#, 3);
    }
}

/// The path in this variable, to an app that is made with a framework. Without it a test is skipped, as in `ready`.
fn framework(variable: &str) -> Option<String> {
    let path = std::env::var(variable).ok();
    assert!(path.is_some() || std::env::var("TRIMFUZZ_REQUIRE_TOOLS").as_deref() != Ok("1"), "{variable} is not set");
    path.filter(|_| ready())
}

/// Finds these failures of the app with this config, and no others.
fn finds_all(more: &str, signatures: &[&str]) {
    let shop = Shop::new("", "");
    std::fs::write(shop.0.path().join("trimfuzz.toml"), format!("[[desktop]]\nname = 'shop'\n{more}\n")).unwrap();
    let mut found = std::collections::BTreeSet::new();
    for seed in 1..=12 {
        found.extend(shop.fuzz(10, seed).iter().map(|f| f["signature"].as_str().unwrap().to_string()));
        if found.len() >= signatures.len() {
            break;
        }
    }
    assert_eq!(found.into_iter().collect::<Vec<_>>(), signatures);
}

/// An error in the page, which the app survives, and a crash of the whole app. The variable names the program of Electron.
#[test]
fn finds_both_bugs_of_an_electron_app() {
    if let Some(electron) = framework("TRIMFUZZ_TEST_ELECTRON") {
        let app = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/desktop/electron");
        let command = [&electron, app, "--no-sandbox", "--force-renderer-accessibility", "--enable-logging=stderr"];
        finds_all(&format!("command = {command:?}"), &["JavaScript TypeError at index.html:5", r#"segmentation fault after press button "Pay""#]);
    }
}

/// The app goes on with a page that is stuck or that crashed, and answers for it.
#[test]
fn finds_a_stuck_and_a_crashed_page_of_an_electron_app() {
    if let Some(electron) = framework("TRIMFUZZ_TEST_ELECTRON") {
        let more = format!("command = {:?}\nhang = 3", with_pages(&electron, "pages.html"));
        finds_all(&more, &[r#"the page crashed after press button "Show""#, r#"the page did not answer after press button "Search""#]);
    }
}

/// A page that waits for someone to close a dialog is not stuck, and neither is one that waits for the main process.
#[test]
fn an_electron_page_that_waits_is_not_stuck() {
    if let Some(electron) = framework("TRIMFUZZ_TEST_ELECTRON") {
        for avoid in ["^(Ask|Wait|Look)$", "^(Ask|Wait|Tell)$", "^(Tell|Wait|Look)$", "^(Tell|Ask|Look)$"] {
            let shop = Shop::new("", "");
            let config = format!("[[desktop]]\nname = 'shop'\ncommand = {:?}\nhang = 2\navoid = ['{avoid}']\n", with_pages(&electron, "dialogs.html"));
            std::fs::write(shop.0.path().join("trimfuzz.toml"), config).unwrap();
            let out = shop.run(&["fuzz", "--time", "10"]);
            assert!(out.status.success(), "{avoid}: {}", text(&out));
            // trimfuzz closes an `alert` and goes on, and so it does after an answer that was slow.
            assert_eq!(text(&out).contains("ended early, at a dialog"), !avoid.contains("Ask|Wait"), "{avoid}: {}", text(&out));
        }
    }
}

fn with_pages(electron: &str, page: &str) -> [String; 7] {
    let app = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/desktop/electron");
    [electron, app, page, "--no-sandbox", "--force-renderer-accessibility", "--enable-logging=stderr", "--remote-debugging-port=0"].map(String::from)
}

/// Both are errors in a page, which the app survives, and one does not say where it is. It also needs WebKitGTK for Python.
#[test]
fn finds_the_errors_in_a_page_of_webkitgtk() {
    if ready() {
        let python = python();
        let webkit = Command::new(&python).args(["-c", "import gi; gi.require_version('WebKit2', '4.1')"]).output().unwrap();
        if !webkit.status.success() {
            assert_ne!(std::env::var("TRIMFUZZ_REQUIRE_TOOLS").as_deref(), Ok("1"), "{}", text(&webkit));
            return eprintln!("skipped, because WebKitGTK is missing");
        }
        let app = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/desktop/webkit.py");
        finds_all(&format!("command = [{python:?}, {app:?}]"), &["JavaScript RangeError at an unknown place", "JavaScript TypeError at shop.html:4"]);
    }
}

/// The variable names the app that `tests/fixtures/phone/build.sh flutter linux` builds.
#[test]
fn finds_both_bugs_of_a_flutter_app() {
    if let Some(app) = framework("TRIMFUZZ_TEST_FLUTTER") {
        finds_all(&format!("command = [{app:?}]"), &["Dart Bad state at _ShopState._pay (package:shop/main.dart:21:24)", "Dart Bad state at _ShopState._send (package:shop/main.dart:30:21)"]);
    }
}

#[test]
fn an_app_without_a_bug_has_no_failure() {
    if ready() {
        assert_eq!(Shop::new("", "ok_exit = [0]").fuzz(20, 1), Vec::<Value>::new());
        // What is not to be touched is not.
        assert_eq!(Shop::new("crash", "avoid = ['^Pay$']").fuzz(10, 1), Vec::<Value>::new());
    }
}

#[test]
fn says_why_an_app_cannot_be_used() {
    if ready() {
        assert_eq!(Shop::new("start", "").fuzz(5, 1)[0]["signature"], "aborted at the start");
        let other = |command: &str| {
            let shop = Shop::new("", "");
            std::fs::write(shop.0.path().join("trimfuzz.toml"), format!("[[desktop]]\nname = 'shop'\ncommand = [{command}]\n")).unwrap();
            let out = shop.run(&["fuzz", "--time", "5"]);
            assert_eq!(out.status.code(), Some(2), "{}", text(&out));
            text(&out)
        };
        assert!(other("'true'").contains("the app ended (exit status: 0) before it could be used"));
        assert!(other("'no-such-app'").contains("cannot start `no-such-app`"));
    }
}
