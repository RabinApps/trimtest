//! Errors that look the same on Android and iOS: those of JavaScript in React Native, and of Dart in Flutter.
//!
//! The formats come from the code that writes them. React Native: `ExceptionsManagerModule.kt`, `JSStackTrace.kt` and
//! `RCTAssert.m`. Flutter: `runtime/dart_vm_initializer.cc` in the engine, and `foundation/assertions.dart`.
use crate::oracle::{steady, Failure, Kind};
use regex::Regex;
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

    #[test]
    fn flutter_names_later_errors_in_one_line() {
        let pay = "Dart StateError at _CartState._pay (package:shop/cart.dart:42:17)";
        let again = format!("{FIRST}\nAnother exception was thrown: Bad state: cart 18 is empty");
        assert_eq!(signatures(&again), [pay], "the first one again");
        let other = format!("{FIRST}\nAnother exception was thrown: RangeError (length): Invalid value: Not in inclusive range 0..2: 5");
        assert_eq!(signatures(&other), [pay, "Dart RangeError (length) at an unknown place"]);
    }
}
