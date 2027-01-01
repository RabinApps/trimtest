//! The Android engine against a stand-in for adb and for the device behind it. No part of this has seen a real device: what
//! the stand-in answers is written after Android's own code, as `src/engines/android/logs.rs` says.
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tempfile::TempDir;

const APP: &str = "com.acme.shop";

/// What is wrong with the app. A bug shows for some seeds only.
#[derive(Clone, Copy, PartialEq)]
enum Bug {
    None,
    Java,
    /// A crash that the first seed to hit it does not repeat, and others do.
    Late,
    /// In the log only, long after monkey has ended.
    Dart,
    /// In the log only, and once more as an error that the app handled.
    Page,
    Native,
    Anr,
    /// Fails the first time and never again.
    Once,
    /// Another program fails.
    Other,
    /// monkey cannot find a screen to start.
    NoScreen,
}

struct State {
    devices: String,
    installed: bool,
    bug: Bug,
    /// How long one event takes.
    pace: Duration,
    airplane: bool,
    can_go_offline: bool,
    bars_locked: bool,
    rotation: String,
    log: String,
    next_process: u32,
    /// The monkeys that run: monkey goes on without its connection.
    monkeys: HashMap<u32, bool>,
    played: Vec<(u64, u64)>,
    first_hit: Option<u64>,
    /// How many more times the bug does not show although it could.
    misses: u32,
    /// Each command, and the network that its client ran in.
    commands: Vec<(String, String)>,
}

/// The adb server and the device behind it.
#[derive(Clone)]
struct Device {
    port: u16,
    state: Arc<Mutex<State>>,
}

impl Device {
    fn with(bug: Bug) -> Device {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let state = State {
            devices: "emulator-5554\tdevice\n".into(),
            installed: true,
            bug,
            pace: Duration::from_micros(200),
            airplane: false,
            can_go_offline: true,
            bars_locked: false,
            rotation: "1".into(),
            // From before trimfuzz came. It must not count.
            log: log_lines(77, "AndroidRuntime", &format!("FATAL EXCEPTION: main\nProcess: {APP}, PID: 77\njava.lang.OldError: x\n\tat {APP}.Old.old(Old.kt:1)")),
            next_process: 1000,
            monkeys: HashMap::new(),
            played: Vec::new(),
            first_hit: None,
            misses: 0,
            commands: Vec::new(),
        };
        let device = Device { port: listener.local_addr().unwrap().port(), state: Arc::new(Mutex::new(state)) };
        let served = device.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let device = served.clone();
                std::thread::spawn(move || device.answer(stream));
            }
        });
        device
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(self, f: impl FnOnce(&mut State)) -> Device {
        f(&mut self.state());
        self
    }

    fn answer(&self, stream: TcpStream) {
        let mut line = String::new();
        // One that only looks whether there is a server says nothing.
        if BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let request: Value = serde_json::from_str(&line).unwrap();
        let args: Vec<&str> = request["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        self.state().commands.push((args.join(" "), request["network"].as_str().unwrap().into()));
        let mut client = Client(stream);
        let code = match args[..] {
            ["start-server"] => 0,
            ["devices"] => {
                client.out(&format!("List of devices attached\n{}\n", self.state().devices));
                0
            }
            ["-s", _, "install", "-r", "-t", apk] => {
                let ok = std::fs::read(apk).unwrap() == b"good";
                self.state().installed |= ok;
                client.out(if ok { "Performing Streamed Install\nSuccess\n" } else { "Performing Streamed Install\n" });
                if !ok {
                    client.err("adb: failed to install app.apk: Failure [INSTALL_PARSE_FAILED_NOT_APK]\n");
                }
                i32::from(!ok)
            }
            ["-s", _, "logcat", "-d", "-v", "threadtime", "-b", "main,system,crash", "-T", since] => {
                assert_eq!(since, "1798711200.000");
                client.out(&self.state().log.clone());
                0
            }
            ["-s", _, "shell", line] => self.shell(line, &mut client),
            _ => panic!("the stand-in does not know {args:?}"),
        };
        client.part(3, &[code as u8]);
    }

    fn shell(&self, line: &str, client: &mut Client) -> i32 {
        if let Some(monkey) = line.strip_prefix("echo trimfuzz-process $$; exec monkey ") {
            return self.monkey(monkey, client);
        }
        let mut state = self.state();
        let words: Vec<&str> = line.split([' ', ';']).filter(|w| !w.is_empty()).collect();
        match words[..] {
            ["getprop", "sys.boot_completed"] => client.out("1\n"),
            ["pm", "path", app] if state.installed && app == APP => client.out("package:/data/app/base.apk\n"),
            ["pm", "path", _] => return 1,
            ["am", "force-stop", APP] | ["am", "force-stop", APP, "pm", "clear", APP] => {}
            ["log", "-t", "trimfuzz", .., "date", "+%s"] => {
                let mark = line.strip_prefix("log -t trimfuzz ").unwrap().split(';').next().unwrap();
                state.log += &log_lines(2, "trimfuzz", mark);
                client.out("1798711200\n");
            }
            ["settings", "get", "global", "airplane_mode_on"] => client.out(if state.airplane { "1\n" } else { "0\n" }),
            ["settings", "get", "system", "accelerometer_rotation"] => client.out(&format!("{}\n", state.rotation)),
            ["settings", "get", "system", "user_rotation"] => client.out("null\n"),
            ["settings", "put", "system", "accelerometer_rotation", value] => state.rotation = value.into(),
            ["cmd", "connectivity", "airplane-mode", _] if !state.can_go_offline => {
                client.err("Unknown command\n");
                return 255;
            }
            ["cmd", "connectivity", "airplane-mode", to] => state.airplane = to == "enable",
            ["dumpsys", "connectivity"] => client.out(&format!("NetworkProviders for:\n\nActive default network: {}\n\nCurrent Networks:\n", if state.airplane { "none" } else { "100" })),
            ["cmd", "statusbar", "send-disable-flag", what, ..] => state.bars_locked = what != "none",
            ["if", "grep", "-q", "monkey", file, ..] => {
                let process = file.split('/').nth(2).unwrap().parse().unwrap();
                if let Some(runs) = state.monkeys.get_mut(&process) {
                    *runs = false;
                }
            }
            _ => panic!("the stand-in does not know {line:?}"),
        }
        0
    }

    fn monkey(&self, args: &str, client: &mut Client) -> i32 {
        let args: Vec<&str> = args.split(' ').collect();
        let value = |name: &str| args[args.iter().position(|a| *a == name).unwrap() + 1];
        let (seed, events): (u64, u64) = (value("-s").parse().unwrap(), args.last().unwrap().parse().unwrap());
        assert_eq!(value("-p"), APP);
        assert_ne!(seed, 0);
        let (process, bug, pace) = {
            let mut state = self.state();
            state.next_process += 1;
            let process = state.next_process;
            state.monkeys.insert(process, true);
            state.rotation = "0".into();
            (process, state.bug, state.pace)
        };
        client.out(&format!("trimfuzz-process {process}\n:Monkey: seed={seed} count={events}\n:AllowPackage: {APP}\n"));
        if bug == Bug::NoScreen {
            client.out("** No activities found to run, monkey aborted.\n");
            self.state().monkeys.insert(process, false);
            return 252;
        }
        self.state().log += &log_lines(600, "ActivityManager", &format!("Start proc 4321:{APP}/u0a190 for next-top-activity {{{APP}/.Main}}"));
        client.out(&format!(
            "    // Allowing start of Intent {{ cmp={APP}/.Main }} in package {APP}\n    // activityResuming({APP})\n    // Rejecting start of Intent {{ act=VIEW }} in package com.other\n"
        ));
        // The seed decides whether these events hit the bug, and when.
        let hits = bug != Bug::None && seed % 4 != 3;
        let hit = if hits { seed % events } else { events };
        let mut done = 0;
        while done < hit && self.state().monkeys[&process] {
            std::thread::sleep(pace);
            done += 1;
            if done % 100 == 0 {
                client.out(&format!("    // Sending event #{done}\n"));
            }
        }
        let mut state = self.state();
        state.played.push((seed, done));
        if !state.monkeys.insert(process, false).unwrap() {
            return 137;
        }
        let failed = hits && self.fail(&mut state, bug, client);
        if failed {
            client.out("** Monkey aborted due to error.\n");
        }
        client.out(&format!("Events injected: {done}\n"));
        if failed {
            client.err(&format!("** System appears to have crashed at event {done} of {events} using seed {seed}\n"));
            return (done % 256) as i32;
        }
        client.out("// Monkey finished\n");
        0
    }

    /// Reports the bug as Android would. `true` when monkey stops because of it.
    fn fail(&self, state: &mut State, bug: Bug, client: &mut Client) -> bool {
        let crash = |name: &str, short: &str, stack: &str| {
            let stack: String = stack.lines().map(|l| format!("// {l}\n")).collect();
            format!("// CRASH: {name} (pid 4321)\n// Short Msg: {short}\n// Long Msg: {short}: x\n// Build Label: x\n// Build Changelist: x\n// Build Time: 1\n{stack}// \n")
        };
        let seed = state.played.last().unwrap().0;
        if state.misses > 0 {
            state.misses -= 1;
            return false;
        }
        match bug {
            Bug::None | Bug::NoScreen => return false,
            Bug::Late if state.first_hit == Some(seed) => return false,
            Bug::Java | Bug::Once | Bug::Late => {
                state.first_hit.get_or_insert(seed);
                if bug == Bug::Once {
                    state.bug = Bug::None;
                }
                let stack = format!("java.lang.IllegalStateException: cart {} is empty\n\tat java.util.Objects.check(Objects.java:1)\n\tat {APP}.Cart.total(Cart.kt:42)", state.played.len());
                state.log += &log_lines(4321, "AndroidRuntime", &format!("FATAL EXCEPTION: main\nProcess: {APP}, PID: 4321\n{stack}"));
                client.err(&crash(APP, "java.lang.IllegalStateException", &stack));
            }
            Bug::Other => client.err(&crash("com.other", "java.lang.Error", "java.lang.Error\n\tat com.other.A.a(A.java:1)")),
            Bug::Native => {
                let stack = format!("*** *** ***\npid: 4321, tid: 1, name: x  >>> {APP} <<<\nsignal 11 (SIGSEGV), code 1 (SEGV_MAPERR), fault addr 0x0\nbacktrace:\n      #00 pc 00000000000012a4  /data/app/~~A==/{APP}-B==/lib/arm64/libcart.so (total+12) (BuildId: 0a)");
                client.err(&crash(APP, "Native crash", &stack));
            }
            Bug::Anr => client.err(&format!("// NOT RESPONDING: {APP} (pid 4321)\nANR in {APP} ({APP}/.Main)\nPID: 4321\nReason: Input dispatching timed out ({APP}/.Main. Waited 5001ms for MotionEvent)\n\nanr traces:\n----- pid 4321 at 2026 -----\nCmd line: {APP}\n\n\"main\" prio=5 tid=1 Sleeping\n  at java.lang.Thread.sleep(Native method)\n  at {APP}.Sync.now(Sync.kt:9)\n\n// anr traces status was 0\n")),
            Bug::Dart => {
                state.log += &log_lines(4321, "flutter", "[ERROR:flutter/runtime/dart_vm_initializer.cc(40)] Unhandled Exception: Bad state: No element\n#0      List.first (dart:core-patch/growable_array.dart:344:5)\n#1      Cart.total (package:shop/cart.dart:42:17)");
                return false;
            }
            Bug::Page => {
                state.log += &log_lines(4321, "Capacitor/Console", "File: https://localhost/shop.js - Line 22 - Msg: SyntaxError: handled\nFile: https://localhost/shop.js - Line 8 - Msg: Uncaught TypeError: Cannot read properties of undefined (reading 'price')");
                return false;
            }
        }
        true
    }
}

struct Client(TcpStream);

impl Client {
    /// The client may be gone. The device goes on.
    fn part(&mut self, kind: u8, content: &[u8]) {
        let head = [&[kind][..], &(content.len() as u32).to_be_bytes()].concat();
        let _ = self.0.write_all(&[&head, content].concat());
    }

    fn out(&mut self, text: &str) {
        self.part(1, text.as_bytes());
    }

    fn err(&mut self, text: &str) {
        self.part(2, text.as_bytes());
    }
}

fn log_lines(process: u32, tag: &str, messages: &str) -> String {
    messages.lines().map(|m| format!("12-31 10:00:00.123 {process:>5} {process:>5} E {tag}: {m}\n")).collect()
}

struct Project {
    folder: TempDir,
    device: Device,
}

impl Project {
    fn new(device: Device, more: &str) -> Project {
        let folder = tempfile::tempdir().unwrap();
        let config = format!("[[android]]\nname = \"shop\"\npackage = \"{APP}\"\n{more}\n");
        std::fs::write(folder.path().join("trimfuzz.toml"), config).unwrap();
        for name in ["sdk/platform-tools", "tmp"] {
            std::fs::create_dir_all(folder.path().join(name)).unwrap();
        }
        let suffix = std::env::consts::EXE_SUFFIX;
        // Cargo builds the examples together with the tests, in a folder beside the program.
        let built = Path::new(env!("CARGO_BIN_EXE_trimfuzz")).parent().unwrap().join(format!("examples/fake_adb{suffix}"));
        std::fs::copy(built, folder.path().join(format!("sdk/platform-tools/adb{suffix}"))).unwrap();
        Project { folder, device }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_trimfuzz"));
        // By its whole path, so that a test can find the processes of this project.
        c.current_dir(self.folder.path()).arg("--config").arg(self.path("trimfuzz.toml")).args(args);
        c.env_remove("ANDROID_SDK_ROOT").env_remove("ANDROID_ADB_SERVER_ADDRESS").env_remove("ADB_SERVER_SOCKET");
        c.env("ANDROID_HOME", self.path("sdk")).env("ANDROID_ADB_SERVER_PORT", self.device.port.to_string());
        c.env("FAKE_ADB_LOG", self.path("adb.log")).env("TMPDIR", self.path("tmp"));
        if !cfg!(target_os = "linux") {
            c.arg("--allow-network");
        }
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Fuzzes until there is a failure, or for a few rounds of time when none is expected.
    fn fuzz(&self, wants: bool) -> Value {
        let mut last = Value::Null;
        for seed in ["1", "2", "3", "4", "5"] {
            let out = self.run(&["fuzz", "--json", "--seed", seed, "--time", "3"]);
            let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
            let found = !summary[0]["failures"].as_array().unwrap().is_empty();
            assert_eq!(out.status.code(), Some(i32::from(found)), "{}", text(&out));
            last = summary[0].clone();
            if found || !wants {
                break;
            }
        }
        last
    }

    /// The one failure that a run finds, which must have this kind and signature, and fail again when replayed.
    fn finds(&self, kind: &str, signature: &str) -> Value {
        let summary = self.fuzz(true);
        let failures = summary["failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1, "{summary:#}");
        assert_eq!((failures[0]["kind"].as_str(), failures[0]["signature"].as_str()), (Some(kind), Some(signature)), "{summary:#}");
        assert_eq!(failures[0]["repeats"], true, "{summary:#}");
        let id = failures[0]["id"].as_str().unwrap();
        let input: Value = serde_json::from_slice(&std::fs::read(self.path(&format!(".trimfuzz/shop/failures/{id}/input"))).unwrap()).unwrap();
        let replay = self.run(&["replay", "shop", id]);
        assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
        assert!(text(&replay).contains(signature), "{}", text(&replay));
        assert_eq!(self.device.state().played.last().unwrap().0, input["seed"].as_u64().unwrap(), "a replay uses the same seed");
        self.is_put_back();
        failures[0].clone()
    }

    fn fails(&self, args: &[&str], why: &str) {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
        assert!(text(&out).contains(why), "{}", text(&out));
        self.is_put_back();
    }

    /// Nothing is left on the device or on this computer.
    fn is_put_back(&self) {
        let state = self.device.state();
        assert!(state.monkeys.values().all(|runs| !runs), "a monkey still runs");
        assert!(!state.airplane && !state.bars_locked && state.rotation == "1");
        assert_eq!(std::fs::read_dir(self.path("tmp")).unwrap().count(), 0, "temporary files");
        #[cfg(target_os = "linux")]
        assert_eq!(self.processes(), 0);
    }

    /// The processes that were started for this project.
    #[cfg(target_os = "linux")]
    fn processes(&self) -> usize {
        let mine = self.folder.path().to_str().unwrap();
        let all = std::fs::read_dir("/proc").unwrap().flatten();
        all.filter(|p| std::fs::read(p.path().join("cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).contains(mine))).count()
    }
}

fn text(o: &Output) -> String {
    format!("{}\n{}\n{}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

const JAVA: &str = "java.lang.IllegalStateException at com.acme.shop.Cart.total(Cart.kt:42)";

#[test]
fn finds_and_replays_a_crash_of_every_kind() {
    let java = Project::new(Device::with(Bug::Java), "");
    java.finds("uncaught", JAVA);
    let again = java.fuzz(true);
    assert_eq!(again["failures"][0]["new"], false, "a second run knows the failure: {again:#}");
    Project::new(Device::with(Bug::Native), "").finds("crash", "SIGSEGV at libcart.so (total)");
    Project::new(Device::with(Bug::Anr), "").finds("hang", "not responding at com.acme.shop.Sync.now(Sync.kt:9)");
    Project::new(Device::with(Bug::Dart), "").finds("uncaught", "Dart Bad state at Cart.total (package:shop/cart.dart:42:17)");
    Project::new(Device::with(Bug::Page), "").finds("uncaught", "JavaScript TypeError at shop.js:8");
}

#[test]
fn an_app_without_bugs_has_no_failures() {
    let p = Project::new(Device::with(Bug::None), "fresh = true");
    let summary = p.fuzz(false);
    assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
    assert!(summary["runs"].as_u64().unwrap() > 0, "{summary:#}");
    assert!(summary["notes"].to_string().contains("attempts to leave the app were blocked"), "{summary:#}");
    assert!(p.device.state().commands.iter().any(|(c, _)| c.ends_with("pm clear com.acme.shop")));
    p.is_put_back();
    // Every round is in the log, and can be played again.
    let log = std::fs::read_to_string(p.path(".trimfuzz/shop/log.jsonl")).unwrap();
    let entry: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    let replay = p.run(&["replay", "shop", &entry["input"].as_str().unwrap()[..12]]);
    assert_eq!(replay.status.code(), Some(0), "{}", text(&replay));
    let played = &p.device.state().played;
    assert_eq!(played[0].0, played.last().unwrap().0);
}

#[test]
fn a_failure_that_does_not_repeat_is_saved_and_says_so() {
    let p = Project::new(Device::with(Bug::Once), "");
    let summary = p.fuzz(true);
    assert_eq!(summary["failures"][0]["signature"], JAVA, "{summary:#}");
    assert_eq!(summary["failures"][0]["repeats"], false, "{summary:#}");
    let replay = p.run(&["replay", "shop"]);
    assert_eq!(replay.status.code(), Some(0), "{}", text(&replay));
    assert!(text(&replay).contains("no failure"), "{}", text(&replay));
}

#[test]
fn a_round_that_repeats_takes_the_place_of_one_that_does_not() {
    let p = Project::new(Device::with(Bug::Late), "");
    let out = p.run(&["fuzz", "--json", "--seed", "1", "--time", "12"]);
    let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
    let failure = &summary[0]["failures"][0];
    assert!(failure["times"].as_u64().unwrap() > 1, "{summary:#}");
    assert_eq!(failure["repeats"], true, "{summary:#}");
    let replay = p.run(&["replay", "shop"]);
    assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
}

#[test]
fn replay_does_not_give_up_early() {
    let p = Project::new(Device::with(Bug::Java), "");
    p.fuzz(true);
    p.device.state().misses = 5;
    let replay = p.run(&["replay", "shop"]);
    assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
}

#[test]
fn a_crash_of_another_program_is_a_note() {
    let summary = Project::new(Device::with(Bug::Other), "").fuzz(false);
    assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
    assert!(summary["notes"].to_string().contains("a crash of com.other"), "{summary:#}");
}

#[test]
fn a_device_or_an_app_that_cannot_be_used_is_an_error() {
    let physical = "R58M123\tdevice\n";
    let devices = |list: &'static str| Device::with(Bug::None).change(|s| s.devices = list.into());
    Project::new(devices(""), "").fails(&["fuzz", "--time", "1"], "no device is connected");
    let real = Project::new(devices(physical), "");
    real.fails(&["fuzz", "--time", "1"], "allow_physical");
    assert!(real.device.state().commands.iter().all(|(c, _)| !c.contains("shell")), "nothing was done to the device");
    let absent = || Device::with(Bug::None).change(|s| s.installed = false);
    Project::new(absent(), "").fails(&["fuzz", "--time", "1"], "com.acme.shop is not installed on emulator-5554");
    Project::new(absent(), "apk = \"app.apk\"").fails(&["fuzz", "--time", "1"], "Build the app first");
    let broken = Project::new(absent(), "apk = \"app.apk\"");
    std::fs::write(broken.path("app.apk"), "bad").unwrap();
    broken.fails(&["fuzz", "--time", "1"], "INSTALL_PARSE_FAILED_NOT_APK");
    Project::new(Device::with(Bug::NoScreen), "").fails(&["fuzz", "--time", "20"], "No activities found to run");

    let allowed = Project::new(devices(physical), "allow_physical = true").fuzz(false);
    assert!(allowed["notes"].to_string().contains("a real device"), "{allowed:#}");
    let installs = Project::new(absent(), "apk = \"app.apk\"");
    std::fs::write(installs.path("app.apk"), "good").unwrap();
    assert!(installs.fuzz(false)["runs"].as_u64().unwrap() > 0);
}

#[test]
fn adb_that_is_missing_says_how_to_install_it() {
    let p = Project::new(Device::with(Bug::None), "");
    let out = p.command(&["fuzz"]).env("ANDROID_HOME", p.path("none")).env("PATH", p.path("none")).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("developer.android.com/tools/releases/platform-tools"), "{}", text(&out));
}

/// On Windows that server got hold of our output, and a program that read it to its end waited for as long as the server ran.
#[test]
fn the_server_that_adb_starts_does_not_keep_our_output_open() {
    let p = Project::new(Device::with(Bug::None), "");
    let started = std::time::Instant::now();
    let out = p.command(&["replay", "shop", "none"]).env("FAKE_ADB_STARTS_A_SERVER", "1").output().unwrap();
    assert!(std::fs::read_to_string(p.path("adb.log")).is_ok_and(|log| !log.is_empty()), "adb did not run: {}", text(&out));
    assert!(started.elapsed() < Duration::from_secs(40), "{:?}", started.elapsed());
}

/// Neither trimfuzz nor the app has a network, and adb still works.
#[cfg(target_os = "linux")]
#[test]
fn the_app_and_trimfuzz_are_offline_unless_allowed() {
    let monkeys = |p: &Project| p.device.state().commands.iter().filter(|(c, _)| c.contains("exec monkey")).cloned().collect::<Vec<_>>();
    let here = std::fs::read_link("/proc/self/ns/net").unwrap().display().to_string();
    let went_offline = |p: &Project| p.device.state().commands.iter().any(|(c, _)| c.contains("airplane-mode enable"));

    let closed = Project::new(Device::with(Bug::None), "");
    closed.fuzz(false);
    assert!(went_offline(&closed));
    assert!(!monkeys(&closed).is_empty() && monkeys(&closed).iter().all(|(_, network)| *network != here));

    let open = Project::new(Device::with(Bug::None), "");
    assert_eq!(open.run(&["fuzz", "--time", "1", "--allow-network"]).status.code(), Some(0));
    assert!(!went_offline(&open));
    assert!(monkeys(&open).iter().all(|(_, network)| *network == here));

    let old = Device::with(Bug::None).change(|s| s.can_go_offline = false);
    let old = Project::new(old, "");
    let out = old.run(&["fuzz", "--time", "1"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("needs Android 11"), "{}", text(&out));
    assert!(monkeys(&old).is_empty());

    let device = Device::with(Bug::None).change(|s| s.devices = "10.0.0.7:5555\tdevice\n".into());
    Project::new(device, "allow_physical = true").fails(&["fuzz", "--time", "1"], "--allow-network");
}

#[cfg(target_os = "linux")]
#[test]
fn a_server_that_trimfuzz_started_is_ended() {
    let p = Project::new(Device::with(Bug::None), "");
    // A port that nothing listens on: it was free a moment ago.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let out = p.command(&["fuzz"]).env("ANDROID_ADB_SERVER_PORT", port.to_string()).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert_eq!(std::fs::read_to_string(p.path("adb.log")).unwrap(), "start-server\ndevices\nkill-server\n");
    p.fuzz(false);
    assert_eq!(std::fs::read_to_string(p.path("adb.log")).unwrap().matches("kill-server").count(), 1, "one that ran before stays");
}

#[cfg(unix)]
fn while_monkey_runs(signal: &str) -> (Project, std::process::Child) {
    let p = Project::new(Device::with(Bug::None).change(|s| s.pace = Duration::from_millis(20)), "events = 100000");
    let child = p.command(&["fuzz", "--time", "600"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let started = std::time::Instant::now();
    while p.device.state().monkeys.is_empty() {
        assert!(started.elapsed().as_secs() < 60, "monkey did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    Command::new("kill").args([signal, &child.id().to_string()]).status().unwrap();
    (p, child)
}

/// The real monkey goes on without its connection, so it has to be ended on the device.
#[cfg(unix)]
#[test]
fn a_signal_ends_monkey_and_puts_the_device_back() {
    let (p, child) = while_monkey_runs("-INT");
    let started = std::time::Instant::now();
    let out = child.wait_with_output().unwrap();
    assert!(started.elapsed().as_secs() < 30);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(text(&out).contains("shop: "), "{}", text(&out));
    assert_eq!(p.device.state().monkeys.len(), 1);
    p.is_put_back();
}

/// Nothing can be put back then, but no process of ours may stay.
#[cfg(target_os = "linux")]
#[test]
fn nothing_stays_on_this_computer_when_trimfuzz_is_killed() {
    let (p, mut child) = while_monkey_runs("-KILL");
    child.wait().unwrap();
    let started = std::time::Instant::now();
    while p.processes() > 0 {
        assert!(started.elapsed().as_secs() < 30, "{} processes are left", p.processes());
        std::thread::sleep(Duration::from_millis(100));
    }
}
