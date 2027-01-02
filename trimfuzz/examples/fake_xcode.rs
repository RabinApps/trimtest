//! Stands in for Apple's `xcrun`, `xcodebuild`, `plutil` and `sample` in tests/ios.rs, which copies it under each name. The
//! simulator is a folder, named by FAKE_XCODE, and the app is a shop with one bug, named in the file `bug` there.
//!
//! Its crash reports look like those of a real simulator. The other tools answer after Apple's documentation.
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const APP: &str = "com.acme.shop";
const UDID: &str = "11111111-2222-3333-4444-555555555555";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let state = PathBuf::from(std::env::var_os("FAKE_XCODE").expect("FAKE_XCODE"));
    let name = Path::new(&args[0]).file_stem().expect("a name").to_string_lossy().into_owned();
    let args: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let mut log = std::fs::File::options().create(true).append(true).open(state.join("commands")).expect("the log");
    writeln!(log, "{name} {}", args.join(" ")).expect("the log");
    std::process::exit(match &*name {
        "xcrun" => simctl(&state, &args[1..]),
        "xcodebuild" => xcodebuild(&state, &args),
        "plutil" => {
            println!("Shop");
            0
        }
        "sample" => {
            let waits = if state.join("frozen").exists() { "usleep" } else { "__CFRunLoopServiceMachPort" };
            println!("Analysis of sampling Shop (pid 4321) every 1 millisecond\nCall graph:\n    854 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)\n    + 854 Cart.sync()  (in Shop) + 1  [0x1]\n    +   854 {waits}  (in libsystem_c.dylib) + 1  [0x1]\n");
            0
        }
        _ => panic!("the stand-in is not {name}"),
    });
}

fn bug(state: &Path) -> String {
    std::fs::read_to_string(state.join("bug")).expect("the bug")
}

fn simctl(state: &Path, args: &[&str]) -> i32 {
    let installed = state.join("installed");
    match args {
        ["list", "devices", "--json"] => {
            let watch = json!([{ "udid": "W", "name": "Watch", "state": "Booted" }]);
            let phone = json!([{ "udid": UDID, "name": "iPhone 17", "state": std::fs::read_to_string(state.join("state")).expect("the state") }]);
            println!("{}", json!({ "devices": { "com.apple.CoreSimulator.SimRuntime.iOS-26-2": phone, "com.apple.CoreSimulator.SimRuntime.watchOS-26-2": watch } }));
            0
        }
        ["install", UDID, _] => i32::from(std::fs::write(installed, "").is_err()),
        ["uninstall", UDID, APP] => i32::from(std::fs::remove_file(installed).is_err()),
        ["get_app_container", UDID, APP, "app"] if installed.exists() => {
            println!("{}", state.join("Shop.app").display());
            0
        }
        ["get_app_container", ..] => {
            eprintln!("No such file or directory");
            2
        }
        ["launch", "--console-pty", "--terminate-running-process", UDID, APP] => console(state),
        ["terminate", UDID, _] => {
            let _ = std::fs::remove_file(state.join("running"));
            0
        }
        ["spawn", UDID, "launchctl", "list"] => {
            println!("PID\tStatus\tLabel\n-\t0\tcom.apple.x\n4321\t0\tUIKitApplication:{APP}[8f1c][rb-legacy]");
            0
        }
        ["spawn", UDID, "log", "show", ..] => {
            if bug(state) == "dart" {
                let error = "[ERROR:flutter/runtime/dart_vm_initializer.cc(40)] Unhandled Exception: Bad state: No element\n#0      List.first (dart:core-patch/growable_array.dart:344:5)\n#1      Cart.total (package:shop/cart.dart:42:17)\n";
                if state.join("frozen").exists() {
                    println!("{}", json!({ "eventMessage": error }));
                }
            }
            0
        }
        _ => panic!("the stand-in does not know simctl {args:?}"),
    }
}

/// Shows what the app prints until the app ends.
fn console(state: &Path) -> i32 {
    println!("{APP}: 4321\r");
    if bug(state) == "page, unheard" {
        return 1;
    }
    if bug(state) == "crash before the test" {
        broken(state, "swift");
        // The report comes later.
        let script = r#"cd "$HOME/Library/Logs/DiagnosticReports"; last=$(ls -t | head -1); mv "$last" ../late; (sleep 2; mv ../late "$last") >/dev/null 2>&1 &"#;
        Command::new("sh").args(["-c", script]).status().expect("sh");
        return 0;
    }
    std::fs::write(state.join("running"), "").expect("the state");
    while state.join("running").exists() {
        if state.join("printing").exists() {
            // As `logJSError` in Capacitor 9.2.1 prints it, after an error that the app had handled.
            println!("⚡️  [error] - SyntaxError: handled\r\n\r\n⚡️  ------ STARTUP JS ERROR ------\r\n\r\n⚡️  TypeError: undefined is not an object (evaluating 'last.price')\r\n⚡️  URL: capacitor://localhost/shop.js\r\n⚡️  shop.js:8:16\r\n\r\n⚡️  See above for help with debugging blank-screen issues\r");
            std::fs::remove_file(state.join("printing")).expect("the state");
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    0
}

fn xcodebuild(state: &Path, args: &[&str]) -> i32 {
    let value = |name: &str| args[args.iter().position(|a| *a == name).expect(name) + 1];
    match args[0] {
        "-version" => {
            println!("Xcode 26.2\nBuild version 17C52");
            0
        }
        "build-for-testing" => {
            if bug(state) == "build" {
                println!("Fuzz.swift:1:1: error: no such module 'XCTest'\n** TEST BUILD FAILED **");
                return 65;
            }
            assert!(Path::new(value("-project")).join("project.pbxproj").is_file());
            let products = Path::new(value("-derivedDataPath")).join("Build/Products");
            std::fs::create_dir_all(&products).expect("the products");
            std::fs::write(products.join("TrimfuzzRunner_iphonesimulator26.2-arm64.xctestrun"), "").expect("the test run");
            0
        }
        "test-without-building" => {
            assert!(Path::new(value("-xctestrun")).is_file());
            test(state, &bug(state))
        }
        _ => panic!("the stand-in does not know xcodebuild {args:?}"),
    }
}

/// What `Fuzz.swift` does, in an app with these buttons. Paying for two things or more is what breaks it.
fn test(state: &Path, bug: &str) -> i32 {
    let plan = std::fs::read(std::env::var_os("TEST_RUNNER_TRIMFUZZ_PLAN").expect("the plan")).expect("the plan");
    let plan: Value = serde_json::from_slice(&plan).expect("the plan");
    assert_eq!(plan["app"], APP);
    assert_eq!(plan["running"], state.join("Shop.app/capacitor.config.json").exists());
    let mut trace = std::fs::File::options().append(true).open(plan["trace"].as_str().expect("a path")).expect("the trace");
    let mut write = |line: Value| writeln!(trace, "{line}").expect("the trace");
    let _ = std::fs::remove_file(state.join("frozen"));
    // A real test takes longer than this to start the app, and then to end.
    if bug == "crash before the test" {
        std::thread::sleep(Duration::from_millis(500));
    }
    if bug == "no test" {
        println!("Testing failed: the runner did not start");
        return 65;
    }
    write(json!({ "started": true }));
    if bug == "crash before the test" {
        std::thread::sleep(Duration::from_millis(500));
    }
    // So many sessions break off once the app has started.
    let stumbles = state.join("stumbles");
    if let Some(left) = std::fs::read_to_string(&stumbles).ok().and_then(|n| n.parse::<u32>().ok()) {
        if left > 1 { std::fs::write(&stumbles, (left - 1).to_string()) } else { std::fs::remove_file(&stumbles) }.expect("the state");
        return 65;
    }
    if bug == "no time" {
        write(json!({ "end": "time" }));
        return 0;
    }
    let tap = |name: &str| json!({ "kind": "tap", "type": "button", "name": name });
    let mut seed = plan["seed"].as_u64().expect("a seed");
    let chosen = (0..plan["count"].as_u64().expect("a count")).map(|_| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        tap(["Add", "Pay", "Remove", "Help"][(seed >> 60) as usize % 4])
    });
    let steps: Vec<Value> = plan["actions"].as_array().cloned().unwrap_or_else(|| chosen.collect());
    let mut cart = 0;
    for (at, step) in steps.iter().enumerate() {
        write(json!({ "do": step }));
        std::thread::sleep(Duration::from_millis(if bug == "slow" { 100 } else { 2 }));
        match step["name"].as_str() {
            Some("Add") => cart += 1,
            Some("Remove") => cart = 0,
            Some("Pay") if cart >= 2 && broken(state, bug) => {
                if bug == "hang" {
                    std::thread::sleep(Duration::from_secs(600));
                }
                if !["dart", "page"].contains(&bug) {
                    write(json!({ "end": "gone" }));
                    return 0;
                }
            }
            Some("Pay" | "Help") => {}
            _ => write(json!({ "missed": at })),
        }
    }
    write(json!({ "end": "done" }));
    0
}

/// Breaks the app in the way of this bug. `false` when it does not.
fn broken(state: &Path, bug: &str) -> bool {
    let more = match bug {
        "hang" | "dart" => {
            std::fs::write(state.join("frozen"), "").expect("the state");
            return true;
        }
        "page" => {
            std::fs::write(state.join("printing"), "").expect("the state");
            while state.join("printing").exists() {
                std::thread::sleep(Duration::from_millis(1));
            }
            return true;
        }
        "quiet" => return true,
        // The report of the first crash comes too late, and those after it do not.
        "late" => {
            std::fs::write(state.join("bug"), "swift").expect("the bug");
            return true;
        }
        // Goes well once more.
        "swift, but not now" => {
            std::fs::write(state.join("bug"), "swift").expect("the bug");
            return false;
        }
        "swift" | "once" | "once, then no time" | "swift, then stumbles" => {
            json!({ "exception": { "signal": "SIGTRAP" }, "asi": { "libswiftCore.dylib": ["Shop/Cart.swift:42: Fatal error: Index out of range"] } })
        }
        "native" => json!({ "exception": { "signal": "SIGSEGV" } }),
        _ => return false,
    };
    let next = match bug {
        "once" => Some("none"),
        "once, then no time" => Some("no time"),
        _ => None,
    };
    if let Some(next) = next {
        std::fs::write(state.join("bug"), next).expect("the bug");
    }
    if bug == "swift, then stumbles" && !state.join("stumbled").exists() {
        std::fs::write(state.join("stumbled"), "").and_then(|()| std::fs::write(state.join("stumbles"), "3")).expect("the state");
    }
    let mut body = json!({
        "coalitionName": format!("com.apple.CoreSimulator.SimDevice.{UDID}"),
        "faultingThread": 0,
        "threads": [{ "frames": [{ "imageOffset": 1, "imageIndex": 0, "symbol": "Cart.total()" }] }],
        "usedImages": [{ "name": "Shop", "path": "/Users/USER/*/Shop.app/Shop" }]
    });
    body.as_object_mut().expect("an object").extend(more.as_object().expect("an object").clone());
    let folder = PathBuf::from(std::env::var_os("HOME").expect("HOME")).join("Library/Logs/DiagnosticReports");
    std::fs::create_dir_all(&folder).expect("the reports");
    let number = std::fs::read_dir(&folder).expect("the reports").count();
    let report = format!("{}\n{body:#}", json!({ "app_name": "Shop", "bundleID": APP }));
    std::fs::write(folder.join(format!("Shop-2026-12-31-{number}.ips")), report).expect("the report");
    true
}
