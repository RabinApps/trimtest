//! trimfuzz must find the planted bugs of apps made with Electron, Flutter and React Native, on the system that this runs on.
//! `tests/fixtures/phone/build.sh` builds them, and a variable names the folder of each. Without it a test is skipped, unless
//! `TRIMFUZZ_REQUIRE_TOOLS` is 1. The windows open on the screen that is there: on Linux, run it with
//! `dbus-run-session -- xvfb-run -a`. On a Mac the terminal needs the permission "Accessibility".
#![cfg(feature = "desktop")]
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The folder of the app, from this variable.
fn app(variable: &str) -> Option<PathBuf> {
    let folder = std::env::var_os(variable).map(PathBuf::from);
    assert!(folder.is_some() || std::env::var("TRIMFUZZ_REQUIRE_TOOLS").as_deref() != Ok("1"), "{variable} is not set");
    folder
}

fn run(app: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimfuzz")).args(args).arg("--allow-network").current_dir(app).output().unwrap()
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// Finds failures whose signatures start with these, and no others, with the config that `discover` prints for the app. Gives what
/// the app wrote when they happened.
fn finds_all(app: &Path, bugs: &[&str]) -> String {
    let config = run(app, &["discover"]);
    assert!(config.status.success(), "{}", text(&config));
    std::fs::write(app.join("trimfuzz.toml"), &config.stdout).unwrap();
    let mut found = BTreeSet::new();
    let mut wrote = String::new();
    for seed in 1..=12 {
        let out = run(app, &["fuzz", "desktop", "--json", "--time", "15", "--seed", &seed.to_string()]);
        // A service of the bus on Linux writes a line of its own.
        let all = String::from_utf8_lossy(&out.stdout);
        let json = all.find('[').map_or("", |at| &all[at..]);
        let summary: Value = serde_json::from_str(json).unwrap_or_else(|_| panic!("{}", text(&out)));
        println!("{summary:#}");
        let failures = summary[0]["failures"].as_array().unwrap_or_else(|| panic!("{}", text(&out)));
        found.extend(failures.iter().map(|f| f["signature"].as_str().unwrap().to_string()));
        wrote.extend(failures.iter().map(|f| f["output"].as_str().unwrap()));
        if bugs.iter().all(|b| found.iter().any(|f| f.starts_with(b))) {
            break;
        }
    }
    let missing: Vec<&&str> = bugs.iter().filter(|b| !found.iter().any(|f| f.starts_with(**b))).collect();
    assert!(missing.is_empty() && found.len() == bugs.len(), "missing {missing:?} in {found:?}");
    let out = run(app, &["replay", "desktop"]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    wrote
}

/// An error in the page, which the app survives, and a crash of the whole app.
#[test]
fn electron() {
    if let Some(app) = app("TRIMFUZZ_TEST_ELECTRON_APP") {
        let crash = if cfg!(windows) { "crash of Chromium" } else { "segmentation fault" };
        finds_all(&app, &["JavaScript TypeError at index.html:5", &format!(r#"{crash} after press button "Pay""#)]);
    }
}

/// An error that Flutter catches, and one in asynchronous code.
#[test]
fn flutter() {
    if let Some(app) = app("TRIMFUZZ_TEST_FLUTTER_APP") {
        finds_all(&app, &["Dart Bad state at _ShopState._pay (package:shop/main.dart:21:24)", "Dart Bad state at _ShopState._send (package:shop/main.dart:30:21)"]);
    }
}

/// React Native for Linux does not exist.
#[test]
#[cfg(any(windows, target_os = "macos"))]
fn react_native() {
    if let Some(app) = app("TRIMFUZZ_TEST_REACT_NATIVE_APP") {
        let wrote = finds_all(&app, &[if cfg!(windows) { r"output matches (?m)^\[?\w*Error: " } else { "JavaScript TypeError at pay@" }]);
        // The one of the shop, and not one from the start, such as a script that is missing.
        assert!(wrote.contains("TypeError"), "{wrote}");
    }
}
