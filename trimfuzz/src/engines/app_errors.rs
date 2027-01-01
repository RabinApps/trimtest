//! Errors of the languages that apps bring along: JavaScript in React Native and in web views, and Dart in Flutter.
//!
//! The formats come from the code that writes them. React Native: `ExceptionsManagerModule.kt`, `JSStackTrace.kt` and
//! `RCTAssert.m`. Flutter: `runtime/dart_vm_initializer.cc` in the engine, and `foundation/assertions.dart`. Capacitor:
//! `BridgeWebChromeClient.java`, `native-bridge.ts` and `WebViewDelegationHandler.swift`.
use crate::oracle::{steady, Failure, Kind};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// A failure, and the part of the output that shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    pub failure: Failure,
    pub text: String,
}

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
pattern!(JS_FRAME, r"^(.*)@((?:[\w.-]+:)?-?\d+(?::\d+)?)$");
pattern!(CONSOLE, r#":CONSOLE[:(]\d+\)?\] "Uncaught (?:\(in promise\) )?(.*)", source: (.*) \((\d+)\)$"#);
pattern!(CAPACITOR, r"^File: (.*) - Line (\d+) - Msg: Uncaught (?:\(in promise\) )?(.*)$");
pattern!(CAPACITOR_PLACE, r"^⚡️  .*:(\d+:\d+)$");
pattern!(CAPACITOR_OTHER, r"^⚡️  (?:\[\w+\] - |TO JS|To Native)");
pattern!(DART_FRAME, r"^#\d+\s+(.+)$");
pattern!(DART_THROWN, r"^The following (.+?) was thrown");

pub fn seen(kind: Kind, signature: String, text: &[&str]) -> Seen {
    Seen { failure: Failure { kind, signature }, text: text.iter().take(60).copied().collect::<Vec<_>>().join("\n") }
}

/// `TypeError: x is not a function, stack:`, and then a line `function@line:column` for each frame.
pub fn javascript(message: &str) -> String {
    let (error, stack) = message.split_once(", stack:").unwrap_or((message, ""));
    let error = error.lines().next().unwrap_or_default();
    let place = stack.lines().find_map(|l| JS_FRAME.captures(l.trim())).map_or("an unknown place".to_string(), |c| format!("{}@{}", &c[1], &c[2]));
    format!("JavaScript {} at {place}", error_name(error))
}

/// `TypeError` of `TypeError: more`. A message without a name stays, without what differs between runs.
fn error_name(error: &str) -> String {
    steady(error.split_once(": ").map_or(error, |(name, _)| name))
}

/// An error in a page, at a line of one of its files. The address of the file differs between computers.
fn in_page(error: &str, url: &str, line: &str) -> String {
    let file = file_of(url);
    format!("JavaScript {} at {}:{line}", error_name(error), if file.is_empty() { "the page" } else { file })
}

/// Every error that nothing handled in the web views of an Android app. Capacitor writes them to the log like this:
/// `File: https://localhost/a.js - Line 1 - Msg: Uncaught TypeError: x`
/// For a web view whose app does not do that itself, Chromium does, in its own way. What the app logs lacks the `Uncaught`.
pub fn android_page_errors(lines: &[&str]) -> Vec<Seen> {
    let found = lines.iter().filter_map(|line| {
        let signature = match (CAPACITOR.captures(line), CONSOLE.captures(line)) {
            (Some(c), _) => in_page(&c[3], &c[1], &c[2]),
            (_, Some(c)) => in_page(&c[1], &c[2], &c[3]),
            _ => return None,
        };
        Some(seen(Kind::Uncaught, signature, &[line]))
    });
    found.collect()
}

/// Every error that nothing handled in the web view of an iOS app made with Capacitor, as a debug build prints them. What
/// the app logs itself comes as `⚡️  [error] - ` and its text.
pub fn ios_page_errors(lines: &[&str]) -> Vec<Seen> {
    // It says "startup" at any time.
    let starts = |line: &str| line.contains("⚡️  ------ STARTUP JS ERROR ------");
    // Capacitor prints a report line by line, and at the same time what the page logs or asks of it.
    let lines: Vec<&str> = lines.iter().filter(|l| !CAPACITOR_OTHER.is_match(l)).copied().collect();
    let found = (0..lines.len()).filter(|at| starts(lines[*at])).filter_map(|at| {
        let end = lines[at + 1..].iter().position(|l| starts(l)).map_or(lines.len(), |next| at + 1 + next);
        let report = &lines[at..end];
        let error = report[1..].iter().find_map(|l| l.strip_prefix("⚡️  "))?;
        let url = report.iter().position(|l| l.starts_with("⚡️  URL: "))?;
        let after = report[url + 1..].iter().position(|l| l.starts_with("⚡️  "))?;
        let place = CAPACITOR_PLACE.captures(report[url + 1 + after])?;
        // A browser says this when a layout takes more than one frame. Nothing is wrong then.
        let harmless = error.starts_with("ResizeObserver loop");
        (!harmless).then(|| seen(Kind::Uncaught, in_page(error, &report[url]["⚡️  URL: ".len()..], &place[1]), &report[..url + 2 + after]))
    });
    found.collect()
}

/// Every error that nothing handled in the pages and in Node, as Chromium and Electron write them with the option
/// `--enable-logging=stderr`:
/// `[1:0101/1:INFO:CONSOLE:1] "Uncaught TypeError: x", source: file:///a.html (1)`
pub fn electron_errors(lines: &[&str]) -> Vec<Seen> {
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if let Some(c) = CONSOLE.captures(line) {
            found.push(seen(Kind::Uncaught, in_page(&c[1], &c[2], &c[3]), &lines[at..=at]));
        } else if let Some((_, error)) = line.split_once("UnhandledPromiseRejectionWarning: ") {
            let place = lines[at + 1..].iter().map_while(|l| l.trim().strip_prefix("at ")).next().unwrap_or("an unknown place");
            let place = place.trim_end_matches(')').rsplit(['/', '(']).next().unwrap_or(place);
            found.push(seen(Kind::Uncaught, format!("JavaScript {} at {place}", error_name(error)), &lines[at..]));
        }
    }
    found
}

fn file_of(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default().rsplit('/').next().unwrap_or_default()
}

/// The error in a message that WebKitGTK tells its inspector, if nothing handled it. What an app itself writes to the console
/// has another source. WebKitGTK does not say where a promise was rejected.
pub fn webkit_error(message: &Value) -> Option<Seen> {
    if message["source"] != "javascript" || message["level"] != "error" {
        return None;
    }
    // WebKit says the last one when a page is slow to settle. The specification calls it harmless.
    let text = message["text"].as_str().filter(|t| !t.starts_with("ResizeObserver loop"))?;
    let error = error_name(text.strip_prefix("Unhandled Promise Rejection: ").unwrap_or(text));
    let (url, line) = (message["url"].as_str().unwrap_or_default(), message["line"].as_u64().unwrap_or(0));
    if line == 0 {
        return Some(seen(Kind::Uncaught, format!("JavaScript {error} at an unknown place"), &[text]));
    }
    // The first page of an app has no name of its own: `tauri://localhost/`.
    let file = Some(file_of(url)).filter(|f| !f.is_empty()).unwrap_or("index.html");
    Some(seen(Kind::Uncaught, format!("JavaScript {error} at {file}:{line}"), &[text, &format!("    at {url}:{line}:{}", message["column"])]))
}

/// The line for every error that Flutter catches after the first one. It does not say where the error was.
const ANOTHER: &str = "Another exception was thrown: ";

/// Every error in these lines of Flutter's log.
pub fn dart_errors(lines: &[&str]) -> Vec<Seen> {
    let mut found = Vec::new();
    let mut known = Vec::new();
    for at in 0..lines.len() {
        if let Some(report) = dart(&lines[at..]) {
            known.push(caught_message(&report.text));
            found.push(report);
        } else if let Some((_, message)) = lines[at].split_once(ANOTHER) {
            // Most often it is the first error again.
            if !known.contains(&steady(message)) {
                found.push(seen(Kind::Uncaught, format!("Dart {} at an unknown place", error_name(message)), &lines[at..=at]));
            }
        }
    }
    found
}

/// The message in the full report of an error that Flutter caught, which stands between "was thrown ...:" and an empty
/// line. Flutter wraps long ones.
fn caught_message(report: &str) -> String {
    let after = report.lines().skip_while(|l| !DART_THROWN.is_match(l)).skip_while(|l| !l.ends_with(':')).skip(1);
    steady(&after.take_while(|l| !l.trim().is_empty()).map(str::trim).collect::<Vec<_>>().join(" "))
}

/// The report that starts at the first line, if one does.
fn dart(lines: &[&str]) -> Option<Seen> {
    const HEAD: usize = 30;
    let first = lines.first()?;
    let (error, body) = if let Some((_, error)) = first.split_once("Unhandled Exception: ") {
        (error_name(error), &lines[1..])
    } else if first.contains("══╡ EXCEPTION CAUGHT BY ") {
        let at = lines.iter().take(HEAD).position(|l| DART_THROWN.is_match(l))?;
        (DART_THROWN.captures(lines[at])?[1].to_string(), &lines[at..])
    } else {
        return None;
    };
    let next = |l: &&&str| l.contains("Unhandled Exception: ") || l.contains("══╡ EXCEPTION CAUGHT BY ") || l.contains(ANOTHER);
    let body: Vec<&str> = body.iter().take_while(|l| !next(l)).copied().collect();
    let start = body.iter().take(HEAD).position(|l| DART_FRAME.is_match(l)).unwrap_or(body.len());
    let frames: Vec<&str> = body[start..].iter().map_while(|l| DART_FRAME.captures(l).map(|c| c.get(1).map_or("", |m| m.as_str())).or((*l == "<asynchronous suspension>").then_some(""))).collect();
    let own = frames.iter().find(|f| f.contains("(package:") && !f.contains("(package:flutter/"));
    let place = own.or(frames.first()).copied().unwrap_or("an unknown place");
    let text: Vec<&str> = std::iter::once(*first).chain(body[..start + frames.len()].iter().copied()).collect();
    Some(seen(Kind::Uncaught, format!("Dart {error} at {place}"), &text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "══╡ EXCEPTION CAUGHT BY GESTURE ╞═══════════════════\nThe following StateError was thrown while handling a gesture:\nBad state: cart 17\nis empty\n\nWhen the exception was thrown, this was the stack:\n#0      _CartState._pay (package:shop/cart.dart:42:17)\n#1      _InkResponseState.handleTap (package:flutter/src/material/ink_well.dart:1185:21)\n\nHandler: \"onTap\"\n════════════════════";

    fn signatures(log: &str) -> Vec<String> {
        dart_errors(&log.lines().collect::<Vec<_>>()).into_iter().map(|s| s.failure.signature).collect()
    }

    /// As Electron 45 wrote them.
    #[test]
    fn reads_the_errors_of_electron() {
        let log = r#"[4846:0101/035001.401307:INFO:CONSOLE:1] "TypeError: handled", source: file:///tmp/el/e.html (1)
[4846:0101/035001.602874:INFO:CONSOLE:1] "Uncaught TypeError: Cannot read properties of null (reading 'short')", source: file:///tmp/el/e.html (1)
[4846:0101/035001.702263:INFO:CONSOLE:1] "Uncaught (in promise) RangeError: bad 5", source: http://localhost:5173/src/a.js?t=12 (40)
(node:4846) UnhandledPromiseRejectionWarning: Error: main promise
    at Timeout._onTimeout (/tmp/el/e.js:2:151)
    at listOnTimeout (node:internal/timers:685:17)"#;
        let found = electron_errors(&log.lines().collect::<Vec<_>>());
        let signatures: Vec<&str> = found.iter().map(|s| s.failure.signature.as_str()).collect();
        assert_eq!(signatures, ["JavaScript TypeError at e.html:1", "JavaScript RangeError at a.js:40", "JavaScript Error at e.js:2:151"]);
    }

    /// As WebKitGTK 2.52 told them about a Tauri app, without the stacks and the times.
    #[test]
    fn reads_the_errors_of_webkit() {
        let signature = |message: &str| webkit_error(&serde_json::from_str(message).unwrap()).map(|s| s.failure.signature);
        let short = r#"{"source":"javascript","level":"error","text":"TypeError: null is not an object (evaluating 'null.short')","type":"log","line":5,"column":15,"url":"tauri://localhost/","repeatCount":1}"#;
        assert_eq!(signature(short).unwrap(), "JavaScript TypeError at index.html:5");
        assert_eq!(signature(&short.replace("localhost/", "localhost/src/a.js?t=1")).unwrap(), "JavaScript TypeError at a.js:5");
        let promise = r#"{"source":"javascript","level":"error","text":"Unhandled Promise Rejection: TypeError: p","type":"log","line":0,"column":0,"url":"","repeatCount":1}"#;
        assert_eq!(signature(promise).unwrap(), "JavaScript TypeError at an unknown place");
        // What the app wrote itself, a layout that was slow to settle, and a file that is missing.
        for other in [
            r#"{"source":"console-api","level":"error","text":"TypeError: handled","type":"log","line":1,"column":14,"url":"","repeatCount":1}"#,
            r#"{"source":"javascript","level":"error","text":"ResizeObserver loop completed with undelivered notifications.","type":"log","line":0,"column":0,"url":"","repeatCount":1}"#,
            r#"{"source":"network","level":"error","text":"Failed to load resource: Error resolving “nope.invalid”: Name or service not known","type":"log","line":0,"column":0,"url":"http://nope.invalid/","repeatCount":1}"#,
        ] {
            assert_eq!(signature(other), None, "{other}");
        }
    }

    /// After `logJSError` in Capacitor 9.2.1, and not a recording. The terminal that it prints to ends lines with `\r\n`.
    #[test]
    fn reads_the_errors_of_capacitor_on_ios() {
        let error = |message: &str, url: &str, place: &str| {
            format!("\n⚡️  ------ STARTUP JS ERROR ------\n\n⚡️  {message}\n⚡️  URL: {url}\n⚡️  {place}\n\n⚡️  See above for help with debugging blank-screen issues\n").replace('\n', "\r\n")
        };
        let log = [
            "⚡️  Loading app at capacitor://localhost...\r\n⚡️  [error] - {\"line\":8,\"column\":16}\r\n⚡️  [error] - SyntaxError: handled\r\n".to_string(),
            error("TypeError: undefined is not an object (evaluating 'last.price')", "capacitor://localhost/shop.js", "shop.js:8:16"),
            error("Error: two\nlines", "capacitor://localhost/", ":3:1"),
            error("ResizeObserver loop completed with undelivered notifications.", "capacitor://localhost/", ":0:0"),
            "\r\n⚡️  ------ STARTUP JS ERROR ------\r\n\r\n⚡️  TypeError: cut o".to_string(),
        ]
        .concat();
        let found = ios_page_errors(&log.lines().collect::<Vec<_>>());
        let signatures: Vec<&str> = found.iter().map(|s| s.failure.signature.as_str()).collect();
        assert_eq!(signatures, ["JavaScript TypeError at shop.js:8:16", "JavaScript Error at the page:3:1"]);
        assert!(found[0].text.contains("last.price") && !found[0].text.contains("handled"), "{}", found[0].text);
    }

    /// Capacitor prints the two from different threads.
    #[test]
    fn a_line_of_the_console_can_stand_anywhere_in_a_report_of_capacitor() {
        let report = ["⚡️  ------ STARTUP JS ERROR ------", "", "⚡️  TypeError: x", "⚡️  URL: capacitor://localhost/shop.js", "⚡️  shop.js:8:16", ""];
        for at in 0..=report.len() {
            for other in ["⚡️  [error] - {\"line\":8,\"column\":16}", "⚡️  [log] - two\nlines", "⚡️  TO JS undefined", "⚡️  To Native ->  App addListener 1"] {
                let mut lines = report.to_vec();
                lines.splice(at..at, other.lines());
                let signatures: Vec<String> = ios_page_errors(&lines).into_iter().map(|s| s.failure.signature).collect();
                assert_eq!(signatures, ["JavaScript TypeError at shop.js:8:16"], "{lines:?}");
            }
        }
        let cut = ["⚡️  ------ STARTUP JS ERROR ------", "⚡️  Error: cut off"];
        assert_eq!(ios_page_errors(&[&cut[..], &report[..]].concat()).len(), 1);
    }

    #[test]
    fn flutter_names_later_errors_in_one_line() {
        let pay = "Dart StateError at _CartState._pay (package:shop/cart.dart:42:17)";
        let again = format!("{FIRST}\nAnother exception was thrown: Bad state: cart 18 is empty");
        assert_eq!(signatures(&again), [pay], "the first one again");
        let other = format!("{FIRST}\nAnother exception was thrown: RangeError (length): Invalid value: Not in inclusive range 0..2: 5");
        assert_eq!(signatures(&other), [pay, "Dart RangeError (length) at an unknown place"]);
    }
}
