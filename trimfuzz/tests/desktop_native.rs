//! On Windows and on a Mac, trimfuzz must find the bug that a small app made with the system's own controls can be started
//! with, and nothing in the app without one. Its windows open on the screen that this runs on. On a Mac the terminal needs
//! the permission "Accessibility", so the tests run there only when `TRIMFUZZ_REQUIRE_TOOLS` is 1.
#![cfg(all(any(windows, target_os = "macos"), feature = "desktop"))]
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::OnceLock;
use tempfile::TempDir;

/// The shop, built once.
fn shop() -> &'static PathBuf {
    static SHOP: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    let (_, program) = SHOP.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("shop.exe");
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/desktop");
        let (compiler, source, args) = if cfg!(windows) { ("rustc", "shop_windows.rs", &["--edition", "2021"][..]) } else { ("swiftc", "shop.swift", &[][..]) };
        assert!(Command::new(compiler).args(args).arg("-o").arg(&program).arg(fixtures.join(source)).status().unwrap().success());
        (dir, program)
    });
    program
}

struct Shop(TempDir);

impl Shop {
    fn new(bug: &str) -> Shop {
        let dir = tempfile::tempdir().unwrap();
        let config = format!("[[desktop]]\nname = 'shop'\ncommand = ['{}', '{bug}']\nhang = 4\n", shop().display());
        std::fs::write(dir.path().join("trimfuzz.toml"), config).unwrap();
        Shop(dir)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_trimfuzz")).args(args).arg("--allow-network").current_dir(self.0.path()).output().unwrap()
    }

    fn fuzz(&self, time: u32, seed: u32) -> Vec<Value> {
        self.summary(time, seed)["failures"].as_array().unwrap().clone()
    }

    fn summary(&self, time: u32, seed: u32) -> Value {
        let out = self.run(&["fuzz", "--json", "--seed", &seed.to_string(), "--time", &time.to_string()]);
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
        println!("{summary:#}");
        assert!(summary[0]["failures"].is_array(), "{}", text(&out));
        summary[0].clone()
    }

    /// Finds this failure and no other, replays it, and makes it as short as it can be.
    fn finds(&self, kind: &str, signature: &str, shortest: usize) {
        let found = (1..=12).map(|seed| self.fuzz(10, seed)).find(|f| !f.is_empty()).expect("a failure");
        let all: Vec<(&str, &str, bool)> = found.iter().map(|f| (f["kind"].as_str().unwrap(), f["signature"].as_str().unwrap(), f["repeats"].as_bool().unwrap())).collect();
        assert_eq!(all.len(), 1, "{all:?}");
        assert!(all[0].0 == kind && all[0].1.contains(signature) && all[0].2, "{all:?}");
        let id = found[0]["id"].as_str().unwrap();
        // A hang takes seconds each time, and the two minutes that are usual are not enough.
        let out = self.run(&["minimize", "shop", id, "--time", "400"]);
        assert!(out.status.success(), "{}", text(&out));
        let steps = std::fs::read_to_string(self.0.path().join(".trimfuzz/shop/failures").join(id).join("input")).unwrap();
        assert_eq!(steps.lines().count(), shortest, "{steps}");
        let out = self.run(&["replay", "shop"]);
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    }
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn ready() -> bool {
    cfg!(windows) || std::env::var("TRIMFUZZ_REQUIRE_TOOLS").as_deref() == Ok("1")
}

#[test]
fn finds_a_crash() {
    if ready() {
        Shop::new("crash").finds("crash", if cfg!(windows) { r#"exception 0xc0000005 after press button "Pay""# } else { r#"trap after press button "Pay""# }, 3);
    }
}

#[test]
fn finds_a_hang() {
    if ready() {
        Shop::new("hang").finds("hang", r#"did not answer after press button "Pay""#, 3);
    }
}

#[test]
#[cfg(windows)]
fn finds_a_panic() {
    Shop::new("error").finds("uncaught", "shop_windows.rs:", 3);
}

#[test]
#[cfg(windows)]
fn finds_a_crash_from_a_long_text() {
    Shop::new("text").finds("crash", "exception 0xc0000005 after type into", 1);
}

#[test]
fn an_app_without_a_bug_has_no_failure() {
    if ready() {
        assert_eq!(Shop::new("").fuzz(30, 1), Vec::<Value>::new());
    }
}

/// WinForms does not say what it shows while a message box is open that a button opened. That is no hang.
#[test]
#[cfg(windows)]
fn a_message_box_of_winforms_is_no_hang() {
    let shop = Shop::new("");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/desktop/shop.ps1");
    let config = format!("[[desktop]]\nname = 'shop'\ncommand = ['powershell', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '{script}']\nhang = 4\n");
    std::fs::write(shop.0.path().join("trimfuzz.toml"), config).unwrap();
    let summary = shop.summary(40, 1);
    assert_eq!(summary["failures"], serde_json::json!([]));
    assert!(summary["notes"].to_string().contains("ended early, at a dialog"), "{summary:#}");
}
