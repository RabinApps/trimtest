//! Reads what macOS and the app say about a failure: crash reports, samples of a process, and the log.
//!
//! A crash report is a line of JSON about the file, and then the report, which is JSON too:
//! <https://developer.apple.com/documentation/xcode/interpreting-the-json-format-of-a-crash-report>.
use super::super::app_errors::{self, javascript, seen, Seen};
use crate::oracle::{steady, Kind};
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
pattern!(TERMINATING, r"(?s)Terminating app due to uncaught exception '(.+?)', reason: '(.*)");
pattern!(FATAL, r"(?:Fatal error|Precondition failed|Assertion failed)[^\n]*");
pattern!(THREAD, r"^\s+\d+ Thread_");
pattern!(SAMPLED, r"^([\s+!:|]*)\d+ (.+?)  \(in ([^)]+)\)");
pattern!(SIMULATOR, r"CoreSimulator\.SimDevice\.([0-9A-Fa-f-]{36})");
pattern!(TIME, r"^(\d{4})-(\d\d)-(\d\d) (\d\d):(\d\d):(\d\d)[\d.]* ([+-])(\d\d)(\d\d)");

/// Parts of an app that others wrote. A place in the app's own code says more.
const FRAMEWORKS: &[&str] = &["Flutter", "hermes", "hermesvm", "React", "ReactNativeDependencies"];

/// Functions of Swift that end a program which did something wrong.
const SWIFT_ENDS: &[&str] = &["_assertionFailure(", "_fatalErrorMessage("];

/// The app that a report must be about.
pub struct App<'a> {
    pub bundle_id: &'a str,
    pub program: &'a str,
    pub udid: &'a str,
    /// Seconds since 1970. An earlier crash does not count.
    pub since: u64,
}

/// The crash reports in this folder. There may be no such folder before the first crash.
pub fn list(folder: &Path) -> HashSet<PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    // `ExcUserFault_` is about a fault that the app survived.
    let ended = |p: &PathBuf| !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("ExcUserFault_"));
    files.filter(|p| p.extension().is_some_and(|e| e == "ips") && ended(p)).collect()
}

/// The crash in a report. `None` when it is about another app, or not whole yet.
pub fn crash(text: &str, app: &App, log: &str) -> Option<Seen> {
    let (head, body) = text.split_once('\n')?;
    let (head, body): (Value, Value) = (serde_json::from_str(head).ok()?, serde_json::from_str(body).ok()?);
    let id = head["bundleID"].as_str().or(body["bundleInfo"]["CFBundleIdentifier"].as_str());
    // The path of the program would say it too, but macOS leaves parts of paths out.
    let elsewhere = body["coalitionName"].as_str().and_then(|n| SIMULATOR.captures(n)).is_some_and(|c| !c[1].eq_ignore_ascii_case(app.udid));
    let earlier = body["captureTime"].as_str().and_then(seconds).is_some_and(|t| t < app.since as i64);
    if id != Some(app.bundle_id) || elsewhere || earlier {
        return None;
    }
    let report = Report { body: &body, program: app.program };
    let texts = report.texts();
    let faulting = body["faultingThread"].as_u64().unwrap_or(0) as usize;
    let stack = body["threads"][faulting]["frames"].as_array();
    let thrown = body["lastExceptionBacktrace"].as_array();

    let exception = body["exceptionReason"].as_object().map(|r| {
        let part = |name: &str| r.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
        (part("name"), part("composed_message"))
    });
    let said = |text: &str| TERMINATING.captures(text).map(|c| (c[1].to_string(), c[2].to_string()));
    let exception = exception.filter(|(name, _)| !name.is_empty()).or_else(|| said(&texts)).or_else(|| thrown.and_then(|_| said(log)));
    let signal = body["exception"]["signal"].as_str().or(body["exception"]["type"].as_str()).or(body["termination"]["indicator"].as_str()).unwrap_or("a crash");

    let (kind, signature, first) = if let Some((name, reason)) = exception {
        let place = report.place(thrown.or(stack));
        let signature = match reason.split_once("Unhandled JS Exception: ") {
            Some((_, error)) => javascript(error),
            None => format!("{} at {place}", steady(&name)),
        };
        (Kind::Uncaught, signature, format!("{name}: {reason}"))
    } else if thrown.is_some() {
        (Kind::Uncaught, format!("an exception at {}", report.place(thrown)), "an exception that nothing caught".into())
    } else if let Some(fatal) = FATAL.find(&texts).or_else(|| FATAL.find(log).filter(|_| signal == "SIGTRAP" || signal == "SIGILL")) {
        (Kind::Uncaught, format!("{} at {}", steady(fatal.as_str()), report.place(stack)), fatal.as_str().to_string())
    } else if stack.is_some_and(|s| s.iter().take(8).any(|f| f["symbol"].as_str().is_some_and(|s| SWIFT_ENDS.iter().any(|e| s.starts_with(e))))) {
        // The text goes to the standard error of the app, and into the report only with some versions of iOS.
        (Kind::Uncaught, format!("Swift runtime error at {}", report.place(stack)), "a runtime error in Swift, such as a wrong index or nil".into())
    } else {
        (Kind::Crash, format!("{} at {}", steady(signal), report.place(stack)), format!("{signal} {}", body["exception"]["subtype"].as_str().unwrap_or_default()))
    };
    let frames = thrown.or(stack).into_iter().flatten().take(40).map(|f| report.frame(f)).collect::<Vec<_>>();
    let lines: Vec<&str> = first.lines().chain(texts.lines()).chain(frames.iter().map(String::as_str)).collect();
    Some(seen(kind, signature, &lines))
}

/// `2026-12-31 22:27:58.7426 +0100`, as seconds since 1970.
fn seconds(time: &str) -> Option<i64> {
    let c = TIME.captures(time)?;
    let part = |n: usize| c[n].parse::<i64>().unwrap_or(0);
    // March first, so that a leap day ends a year.
    let (year, month) = if part(2) > 2 { (part(1), part(2) - 3) } else { (part(1) - 1, part(2) + 9) };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + part(3) - 1 - 719_468;
    let zone = (part(8) * 3600 + part(9) * 60) * if &c[7] == "-" { -1 } else { 1 };
    Some(days * 86_400 + part(4) * 3600 + part(5) * 60 + part(6) - zone)
}

struct Report<'a> {
    body: &'a Value,
    program: &'a str,
}

impl Report<'_> {
    /// What the libraries of the app said before the end.
    fn texts(&self) -> String {
        let all = self.body["asi"].as_object().into_iter().flatten().flat_map(|(_, texts)| texts.as_array().into_iter().flatten());
        all.filter_map(Value::as_str).collect::<Vec<_>>().join("\n")
    }

    fn image(&self, frame: &Value) -> &Value {
        &self.body["usedImages"][frame["imageIndex"].as_u64().unwrap_or(u64::MAX) as usize]
    }

    fn frame(&self, frame: &Value) -> String {
        let image = self.image(frame)["name"].as_str().unwrap_or("an unknown library");
        match frame["symbol"].as_str() {
            Some(symbol) => format!("{symbol} ({image})"),
            None => format!("{image}+{:#x}", frame["imageOffset"].as_u64().unwrap_or(0)),
        }
    }

    /// The first frame in the app's own code, or else the first of all.
    fn place(&self, frames: Option<&Vec<Value>>) -> String {
        let frames = frames.map_or(&[][..], Vec::as_slice);
        let name = |f: &&Value| self.image(f)["name"].as_str().unwrap_or_default().to_string();
        // A debug build keeps its code in a library beside the program.
        let own = |f: &&Value| name(f) == self.program || name(f) == format!("{}.debug.dylib", self.program);
        let inside = |f: &&Value| self.image(f)["path"].as_str().is_some_and(|p| p.contains(".app/")) && !FRAMEWORKS.contains(&name(f).as_str());
        // The frame of `main` is own code too, and says nothing.
        let named = |f: &&Value| f["symbol"].as_str() != Some("main");
        let found = frames.iter().find(|f| own(f) && named(f)).or_else(|| frames.iter().find(|f| inside(f) && named(f))).or(frames.first());
        found.map_or("an unknown place".into(), |f| self.frame(f))
    }
}

/// Where the main thread was in a sample, or `None` when it waited for something to do, as it should.
pub fn stuck(sample: &str, program: &str) -> Option<Seen> {
    let main: Vec<&str> = sample.lines().skip_while(|l| !(THREAD.is_match(l) && l.contains("com.apple.main-thread"))).collect();
    let end = main.iter().skip(1).position(|l| THREAD.is_match(l) || l.trim().is_empty()).map_or(main.len(), |n| n + 1);
    let main = &main[..end];
    if main.len() < 2 || main.iter().any(|l| l.contains("__CFRunLoopServiceMachPort")) {
        return None;
    }
    // Each line is called by the one before, until one starts further left.
    let mut path: Vec<(usize, &str, &str)> = Vec::new();
    for c in main[1..].iter().map_while(|l| SAMPLED.captures(l)) {
        let (depth, symbol, library) = (c[1].len(), c.get(2).map_or("", |m| m.as_str()), c.get(3).map_or("", |m| m.as_str()));
        if path.last().is_some_and(|(d, ..)| depth <= *d) {
            break;
        }
        path.push((depth, symbol, library));
    }
    let own = |library: &str| library == program || library == format!("{program}.debug.dylib");
    let place = path.iter().rev().find(|(_, symbol, library)| own(library) && *symbol != "main").or(path.last());
    let place = place.map_or("an unknown place".into(), |(_, symbol, library)| format!("{symbol} ({library})"));
    Some(seen(Kind::Hang, format!("not responding at {place}"), main))
}

/// The messages in a log, each as it was written.
pub fn messages(log: &str) -> String {
    let all = log.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok());
    all.filter_map(|l| l["eventMessage"].as_str().map(|m| m.trim_end().to_string() + "\n")).collect()
}

/// Errors in Dart that the app did not handle. Flutter goes on after one.
pub fn dart_errors(messages: &str) -> Vec<Seen> {
    // An empty line comes as `flutter:`, without the space.
    let lines: Vec<&str> = messages.lines().map(|l| l.strip_prefix("flutter:").map_or(l, |l| l.strip_prefix(' ').unwrap_or(l))).collect();
    app_errors::dart_errors(&lines)
}

/// Errors in the web view of a Capacitor app that nothing handled, in what the app printed. It goes on after one.
pub fn page_errors(printed: &str) -> Vec<Seen> {
    app_errors::ios_page_errors(&printed.lines().collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const UDID: &str = "11111111-2222-3333-4444-555555555555";
    const APP: App = App { bundle_id: "com.acme.shop", program: "Shop", udid: UDID, since: 1_798_756_000 };

    /// As the simulator logged it.
    #[test]
    fn an_error_that_flutter_reports_again_is_the_same_one() {
        let log = "flutter: ══╡ EXCEPTION CAUGHT BY GESTURE ╞═══\nflutter: The following StateError was thrown while handling a gesture:\nflutter: Bad state: nothing to pay for\nflutter:\nflutter: When the exception was thrown, this was the stack:\nflutter: #0      _ShopState._pay (package:shop/main.dart:21:24)\nflutter: Another exception was thrown: Bad state: nothing to pay for\n";
        let found: Vec<String> = dart_errors(log).into_iter().map(|s| s.failure.signature).collect();
        assert_eq!(found, ["Dart StateError at _ShopState._pay (package:shop/main.dart:21:24)"]);
    }

    fn report(more: Value) -> String {
        let mut body = json!({
            "procPath": "/Volumes/VOLUME/*/Shop.app/Shop",
            "coalitionName": format!("com.apple.CoreSimulator.SimDevice.{UDID}"),
            "captureTime": "2026-12-31 22:28:11.7686 +0000",
            "exception": { "type": "EXC_CRASH", "signal": "SIGABRT" },
            "faultingThread": 1,
            "threads": [{ "frames": [] }, { "frames": [
                { "imageOffset": 4660, "imageIndex": 0, "symbol": "abort" },
                { "imageOffset": 22136, "imageIndex": 1, "symbol": "Cart.total()" },
                { "imageOffset": 1, "imageIndex": 1, "symbol": "main" }
            ]}],
            "usedImages": [
                { "name": "libsystem_c.dylib", "path": "/usr/lib/system/libsystem_c.dylib" },
                { "name": "Shop", "path": "/Users/USER/*/Shop.app/Shop" }
            ]
        });
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        format!("{}\n{}", json!({ "app_name": "Shop", "bundleID": "com.acme.shop" }), serde_json::to_string_pretty(&body).unwrap())
    }

    fn found(more: Value, log: &str) -> (Kind, String) {
        let s = crash(&report(more), &APP, log).unwrap();
        (s.failure.kind, s.failure.signature)
    }

    #[test]
    fn tells_the_kinds_of_crashes_apart() {
        assert_eq!(found(json!({ "exception": { "type": "EXC_BAD_ACCESS", "signal": "SIGSEGV" } }), ""), (Kind::Crash, "SIGSEGV at Cart.total() (Shop)".into()));
        let swift = json!({ "exception": { "signal": "SIGTRAP" }, "asi": { "libswiftCore.dylib": ["Shop/Cart.swift:42: Fatal error: Index out of range"] } });
        assert_eq!(found(swift, ""), (Kind::Uncaught, "Fatal error: Index out of range at Cart.total() (Shop)".into()));
        // From a real report of iOS 26.2, which has no text.
        let silent = json!({ "exception": { "type": "EXC_BREAKPOINT", "signal": "SIGTRAP" }, "faultingThread": 0, "threads": [{ "frames": [
            { "imageOffset": 1066440, "symbol": "_assertionFailure(_:_:file:line:flags:)", "imageIndex": 0 },
            { "imageOffset": 970036, "symbol": "Array.subscript.getter", "imageIndex": 0 },
            { "imageOffset": 12088, "symbol": "pay(_:)", "imageIndex": 1 }
        ]}]});
        assert_eq!(found(silent, ""), (Kind::Uncaught, "Swift runtime error at pay(_:) (Shop)".into()));
        let thrown = json!([{ "imageOffset": 7, "imageIndex": 0 }, { "imageOffset": 8, "imageIndex": 1, "symbol": "-[Cart pay]" }]);
        let said = "*** Terminating app due to uncaught exception 'NSRangeException', reason: 'index 5 beyond bounds'";
        let named = (Kind::Uncaught, "NSRangeException at -[Cart pay] (Shop)".to_string());
        assert_eq!(found(json!({ "asi": { "CoreFoundation": [said] }, "lastExceptionBacktrace": thrown }), ""), named);
        assert_eq!(found(json!({ "exceptionReason": { "name": "NSRangeException", "composed_message": "x" }, "lastExceptionBacktrace": thrown }), ""), named);
        assert_eq!(found(json!({ "lastExceptionBacktrace": thrown }), said), named);
        assert_eq!(found(json!({ "lastExceptionBacktrace": thrown }), "").1, "an exception at -[Cart pay] (Shop)");
        // What the log says is about an earlier exception when this crash is not one.
        assert_eq!(found(json!({}), said).0, Kind::Crash);
        let js = json!({ "exceptionReason": { "name": "RCTFatalException: Unhandled JS Exception: TypeError", "composed_message": "Unhandled JS Exception: TypeError: x is not a function, stack:\npay@1:234\nonPress@1:9\n" } });
        assert_eq!(found(js, ""), (Kind::Uncaught, "JavaScript TypeError at pay@1:234".into()));
        let stripped = json!({ "threads": [{}, { "frames": [{ "imageOffset": 4660, "imageIndex": 1 }] }] });
        assert_eq!(found(stripped, "").1, "SIGABRT at Shop+0x1234");
    }

    #[test]
    fn reports_of_others_and_halves_do_not_count() {
        assert!(crash(&report(json!({})).replace("com.acme.shop", "com.other"), &APP, "").is_none());
        assert!(crash(&report(json!({})).replace(UDID, "99999999-2222-3333-4444-555555555555"), &APP, "").is_none());
        assert!(crash(&report(json!({ "captureTime": "2026-12-31 22:00:00.0 +0000" })), &APP, "").is_none());
        let whole = report(json!({}));
        assert!(crash(&whole[..whole.len() - 5], &APP, "").is_none());
        assert!(crash("", &APP, "").is_none());
    }

    #[test]
    fn reads_the_time_of_a_report() {
        assert_eq!(seconds("2026-12-31 22:28:11.7686 +0000"), Some(1_798_756_091));
        assert_eq!(seconds("2026-12-31 23:28:11.7686 +0100"), Some(1_798_756_091));
        assert_eq!(seconds("1970-01-01 00:00:00.00 +0000"), Some(0));
        assert_eq!(seconds("2028-02-29 12:00:00.0 -0530"), Some(1_835_458_200));
        assert_eq!(seconds("yesterday"), None);
    }

    const BUSY: &str = "Analysis of sampling Shop (pid 1) every 1 millisecond\nCall graph:\n    854 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)\n    + 854 start  (in dyld) + 1  [0x1]\n    +   854 main  (in Shop) + 1  [0x1]\n    +     854 Cart.total()  (in Shop) + 1  [0x1]\n    +       600 usleep  (in libsystem_c.dylib) + 1  [0x1]\n    +       254 other  (in Shop) + 1  [0x1]\n    854 Thread_2\n      854 idle  (in Shop) + 1  [0x1]\n\nTotal number in stack\n";

    #[test]
    fn a_main_thread_that_waits_is_not_stuck() {
        assert_eq!(stuck(BUSY, "Shop").unwrap().failure.signature, "not responding at Cart.total() (Shop)");
        let waits = BUSY.replace("usleep", "__CFRunLoopServiceMachPort");
        assert!(stuck(&waits, "Shop").is_none());
        assert!(stuck("sample cannot examine process 1", "Shop").is_none());
    }

    #[test]
    fn finds_errors_in_dart() {
        let error = "[ERROR:flutter/runtime/dart_vm_initializer.cc(40)] Unhandled Exception: Bad state: No element\n#0      List.first (dart:core-patch/growable_array.dart:344:5)\n#1      Cart.total (package:shop/cart.dart:42:17)\n";
        let log = format!("{}\nnot json\n{}\n", json!({ "eventMessage": "flutter: hello" }), json!({ "eventMessage": error }));
        let found = dart_errors(&messages(&log));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].failure.signature, "Dart Bad state at Cart.total (package:shop/cart.dart:42:17)");
    }
}
