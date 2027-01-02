//! Decides whether a run was a failure, and gives failures with the same cause the same signature.
use crate::config::Target;
use crate::engines::app_errors::javascript;
use crate::runner::{End, Run};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Ended by a signal, or by an exception of Windows.
    Crash,
    /// Memory or undefined-behaviour error that a sanitizer reported.
    Sanitizer,
    /// An error that the program did not handle: a Rust or Go panic, or an exception in Python, JavaScript or Java.
    Uncaught,
    Hang,
    Memory,
    /// An HTTP answer that says the server failed, no answer at all, or a page that points to something that is not there.
    Http,
    /// An exit code or an output that the config calls a failure.
    Rule,
    /// An answer that is not what the spec of the API promises.
    Spec,
    /// Someone can read or change what belongs to another user.
    Access,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Crash => "crash",
            Kind::Sanitizer => "sanitizer",
            Kind::Uncaught => "uncaught",
            Kind::Hang => "hang",
            Kind::Memory => "memory",
            Kind::Http => "http",
            Kind::Rule => "rule",
            Kind::Spec => "spec",
            Kind::Access => "access",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub kind: Kind,
    /// What tells this failure from others, without the parts that differ between inputs.
    pub signature: String,
}

pub struct Oracle {
    ok_exit: Option<Vec<i32>>,
    fail_output: Vec<Regex>,
}

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
pattern!(SANITIZER, r"(?m)ERROR: \w*Sanitizer: .*$|^.*: runtime error: .*$|WARNING: \w*Sanitizer: .*$");
pattern!(RUST_PANIC, r"panicked at (.+?:\d+):\d+");
pattern!(GO_PANIC, r"(?m)^(?:panic|fatal error): .*$");
pattern!(PYTHON, r"(?m)^Traceback \(most recent call last\):");
pattern!(PYTHON_PLACE, r#"(?m)^  File "(.+?)", line (\d+), in .*$"#);
pattern!(PYTHON_ERROR, r"(?m)^\w[\w.]*(?:Error|Exception|Interrupt|Exit|Warning)\b.*$");
pattern!(NODE, r"(?m)^(?:Uncaught )?(\w*Error)\b.*\n(?:.*\n)*?\s+at (.+)$");
pattern!(JAVA, r#"(?m)^Exception in thread ".*?" ([\w.$]+).*(?:\n\s+at (.+)$)?"#);
pattern!(DOTNET, r"(?m)^Unhandled (?:exception\. |Exception: )([\w+`]+(?:\.[\w+`]+)+|[\w+`]+:).*(?:\n(?:.*\n)*?\s+at (\S+\(.*?\))(?: in .*)?\r?$)?");
pattern!(APPLE, r"(?s)Terminating app due to uncaught exception '(.+?)', reason: '(.*)");
pattern!(VARIES, r#"0x[0-9a-fA-F]+|\d+|'[^']*'|"[^"]*"|`[^`]*`"#);

impl Oracle {
    pub fn new(target: &Target) -> anyhow::Result<Oracle> {
        Oracle::with(target.ok_exit.clone(), &target.fail_output)
    }

    pub fn with(ok_exit: Option<Vec<i32>>, fail_output: &[String]) -> anyhow::Result<Oracle> {
        Ok(Oracle { ok_exit, fail_output: fail_output.iter().map(|r| Regex::new(r)).collect::<Result<_, _>>()? })
    }

    pub fn judge(&self, run: &Run) -> Option<Failure> {
        let fail = |kind, signature: String| Some(Failure { kind, signature });
        let status = match run.end {
            End::TimedOut => return fail(Kind::Hang, "did not end in time".into()),
            End::OutOfMemory => return fail(Kind::Memory, "used too much memory".into()),
            End::Exited(status) => status,
        };
        let err = String::from_utf8_lossy(&run.stderr);
        // Before the exit status: these say where it went wrong.
        if let Some(failure) = sanitizer(&err) {
            return Some(failure);
        }
        let crash = crashed(status);
        if crash.is_some() || !status.success() {
            if let Some(place) = uncaught(&err) {
                return fail(Kind::Uncaught, place);
            }
        }
        if let Some(how) = crash {
            return fail(Kind::Crash, format!("{how}: {}", steady(last_line(&err))));
        }
        let out = String::from_utf8_lossy(&run.stdout);
        if let Some(failure) = self.output(&out, &err) {
            return Some(failure);
        }
        let code = status.code()?;
        match &self.ok_exit {
            Some(ok) if !ok.contains(&code) => fail(Kind::Rule, format!("exit code {code}: {}", steady(last_line(&err)))),
            _ => None,
        }
    }

    /// Judges only what a program wrote, which may still run.
    pub fn output(&self, out: &str, err: &str) -> Option<Failure> {
        let rule = self.fail_output.iter().find(|r| r.is_match(err) || r.is_match(out))?;
        Some(Failure { kind: Kind::Rule, signature: format!("output matches {}", rule.as_str()) })
    }

    /// What a run looked like, roughly. An input that gives a new look is worth changing further.
    pub fn look(run: &Run) -> u64 {
        let code = match run.end {
            End::Exited(s) => s.code().unwrap_or(-1),
            _ => -2,
        };
        // Slower counts as new, so that inputs which take ever longer are followed. Short times are mostly noise.
        let slowness = (run.took.as_millis() as u64 / 50).checked_ilog2().map_or(0, |n| n + 1);
        let lines = |b: &[u8]| {
            let text = String::from_utf8_lossy(b);
            steady(text.lines().next().unwrap_or_default()) + "\n" + &steady(last_line(&text)) + &b.len().checked_ilog2().unwrap_or(0).to_string()
        };
        let hash = blake3::hash(format!("{code}\0{slowness}\0{}\0{}", lines(&run.stdout), lines(&run.stderr)).as_bytes());
        u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"))
    }
}

/// What a sanitizer reported. Some let the program go on.
pub fn sanitizer(err: &str) -> Option<Failure> {
    SANITIZER.find(err).map(|m| Failure { kind: Kind::Sanitizer, signature: steady(m.as_str()) })
}

/// Where a program's output says that it ended with an error nobody handled.
pub fn uncaught(err: &str) -> Option<String> {
    // The line number stays: two panics in one file are two failures.
    if let Some(c) = RUST_PANIC.captures(err) {
        return Some(format!("panicked at {}", without_home(&c[1])));
    }
    if let Some(m) = GO_PANIC.find(err).filter(|_| err.contains("goroutine ")) {
        return Some(steady(m.as_str()));
    }
    if PYTHON.is_match(err) {
        let place = PYTHON_PLACE.captures_iter(err).last().map(|c| format!("{}:{}", file_name(&c[1]), &c[2])).unwrap_or_default();
        let error = PYTHON_ERROR.find_iter(err).last().map(|m| m.as_str()).unwrap_or_default();
        return Some(format!("{} at {place}", steady(error)));
    }
    if let Some(c) = JAVA.captures(err) {
        return Some(format!("{} at {}", &c[1], c.get(2).map_or("", |m| m.as_str())));
    }
    if let Some(c) = DOTNET.captures(err) {
        return Some(format!("{} at {}", c[1].trim_end_matches(':'), c.get(2).map_or("", |m| m.as_str())));
    }
    if let Some(c) = APPLE.captures(err) {
        // React Native ends a release build this way, with the error of JavaScript and where it was.
        return Some(match c[2].split_once("Unhandled JS Exception: ") {
            Some((_, error)) => javascript(error),
            None => format!("{}: {}", &c[1], steady(c[2].lines().next().unwrap_or_default().trim_end_matches('\''))),
        });
    }
    NODE.captures(err).map(|c| format!("{} at {}", &c[1], file_name(c[2].trim_end_matches(')'))))
}

/// Every error that a program with a window reported and went on after: the loop that waits for the next click catches
/// them. Those of Node are left out, because there an error that was handled is often written the same way.
pub fn uncaught_while_running(err: &str) -> Vec<String> {
    const GOES_ON: [&str; 2] = ["During handling of the above exception", "The above exception was the direct cause"];
    let mut starts: Vec<usize> = [&RUST_PANIC, &PYTHON, &JAVA].iter().flat_map(|p| p.find_iter(err).map(|m| m.start())).collect();
    starts.sort_unstable();
    // Python writes the errors that led to one before it, and the last one counts.
    let mut pieces: Vec<&str> = Vec::new();
    let mut from = None;
    for (i, start) in starts.iter().enumerate() {
        let (first, end) = (*from.get_or_insert(*start), starts.get(i + 1).copied().unwrap_or(err.len()));
        if !GOES_ON.iter().any(|g| err[*start..end].contains(g)) || end == err.len() {
            pieces.push(&err[first..end]);
            from = None;
        }
    }
    // What Rust says after a panic in a function that C called, such as one for a click. It ends the program.
    let follows = |piece: &str| piece.contains("panic in a function that cannot unwind");
    pieces.iter().enumerate().filter(|(i, p)| *i == 0 || !follows(p)).filter_map(|(_, p)| uncaught(p)).collect()
}

/// The place in a dependency or in Rust itself, without the folder that differs between computers.
pub fn without_home(place: &str) -> &str {
    let place = place.rsplit_once(".cargo").map_or(place, |(_, p)| p);
    let deps = |marker: &str| place.split_once(marker).and_then(|(_, p)| p.split_once(['/', '\\'])).map(|(_, p)| p);
    deps("registry/src/").or_else(|| deps("registry\\src\\")).or_else(|| deps("/rustc/")).unwrap_or(place)
}

/// The folder is a temporary one, with another name in each run.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A line without its numbers and quoted parts, which often come from the input.
pub fn steady(line: &str) -> String {
    VARIES.replace_all(line.trim(), "_").chars().take(200).collect()
}

pub fn last_line(text: &str) -> &str {
    text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default()
}

#[cfg(unix)]
fn crashed(status: std::process::ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    // A shell or a wrapper reports the signal of its child as 128 and its number.
    let signal = status.signal().or_else(|| status.code().filter(|c| *c > 128).map(|c| c - 128))?;
    // The signals of a program that broke. Others are sent on purpose.
    let name = match signal {
        3 => "quit",
        4 => "illegal instruction",
        5 => "trap",
        6 => "aborted",
        8 => "arithmetic error",
        11 => "segmentation fault",
        s if s == if cfg!(target_os = "linux") { 7 } else { 10 } => "bus error",
        s if s == if cfg!(target_os = "linux") { 31 } else { 12 } => "bad system call",
        9 if status.signal().is_some() => "killed",
        _ => return None,
    };
    Some(name.into())
}

#[cfg(not(unix))]
fn crashed(status: std::process::ExitStatus) -> Option<String> {
    let code = match status.code()? as u32 {
        // An exception while the app handled a message to its window, whatever it was. The same crash ends with this at one
        // time and with its own code at another, so it has to have one name.
        0xc000_041d => 0xc000_0005,
        // Chromium ends this way when it crashed and has nowhere to send a report to, as in an Electron app without a crash reporter.
        // See `kTerminationCodeNotConnectedToHandler` in Crashpad.
        0xffff_7003 => return Some("crash of Chromium".into()),
        code => code,
    };
    // Windows reports an exception as an error status, such as 0xc0000005 for a bad memory access.
    // .NET has two of its own, for an exception that nothing handled and for `FailFast`.
    // One is for Ctrl-C.
    ((0xc000_0000..0xd000_0000).contains(&code) && code != 0xc000_013a || [0xe043_4352, 0x8013_1623].contains(&code)).then(|| format!("exception {code:#x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_crash_has_one_name_whether_or_not_windows_wraps_it() {
        use std::os::windows::process::ExitStatusExt;
        let name = |code| crashed(std::process::ExitStatus::from_raw(code));
        assert_eq!(name(0xc000_0005).unwrap(), "exception 0xc0000005");
        assert_eq!(name(0xc000_041d), name(0xc000_0005));
        assert_eq!(name(0xc000_013a), None);
        assert_eq!(name(0xffff_7003).unwrap(), "crash of Chromium");
    }

    #[test]
    fn errors_have_the_same_signature_whatever_the_input_and_the_computer() {
        let rust = |p: &str| uncaught(&format!("\nthread 'main' (123) panicked at {p}:297:36:\nregex \"abc\"\n")).unwrap();
        assert_eq!(rust("src/a.rs"), "panicked at src/a.rs:297");
        assert_eq!(rust("/root/.cargo/registry/src/index.crates.io-1949/globset-0.4.22/src/glob.rs"), "panicked at globset-0.4.22/src/glob.rs:297");
        assert_eq!(rust(r"C:\Users\a\.cargo\registry\src\index-1\globset-0.4.22\src\glob.rs"), r"panicked at globset-0.4.22\src\glob.rs:297");
        assert_eq!(rust("/rustc/20ddd01/library/std/src/env.rs"), "panicked at library/std/src/env.rs:297");
    }

    #[test]
    fn finds_every_error_that_a_running_program_reports() {
        let error = |name: &str, line: u32| format!("Traceback (most recent call last):\n  File \"/x/a.py\", line {line}, in f\n{name}: bad\n");
        let chained = format!("{}\nDuring handling of the above exception, another exception occurred:\n\n{}", error("KeyError", 1), error("ValueError", 2));
        let err = format!("hello\n{}{chained}{}Exception in thread \"AWT-EventQueue-0\" java.lang.NullPointerException\n\tat A.b(A.java:3)\n", error("TypeError", 9), error("KeyError", 4));
        assert_eq!(uncaught_while_running(&err), ["TypeError: bad at a.py:9", "ValueError: bad at a.py:2", "KeyError: bad at a.py:4", "java.lang.NullPointerException at A.b(A.java:3)"]);
        let twice = "thread 'main' (7) panicked at src/main.rs:3:22:\ncannot pay\nnote: run with `RUST_BACKTRACE=1`\n\nthread 'main' (7) panicked at library/core/src/panicking.rs:225:5:\npanic in a function that cannot unwind\nstack backtrace:\n";
        assert_eq!(uncaught_while_running(twice), ["panicked at src/main.rs:3"]);
        assert!(uncaught_while_running("TypeError: logged\n    at f (/tmp/x/a.js:1:27)\n").is_empty());
    }

    /// The texts are what Python 3.13 and Node 22 wrote. Those of Go and Java follow their documented forms.
    #[test]
    fn knows_uncaught_errors_of_other_languages() {
        let python = "Traceback (most recent call last):\n  File \"/tmp/x/a.py\", line 2, in <module>\n    f(\"ab12\")\n    ~^^^^^^^^\n  File \"/tmp/x/a.py\", line 1, in f\n    def f(x): return int(x)\n                     ~~~^^^\nValueError: invalid literal for int() with base 10: 'ab12'\n";
        assert_eq!(uncaught(python).unwrap(), "ValueError: invalid literal for int() with base _: _ at a.py:1");
        let node = "/tmp/x/a.js:1\nfunction f(x){ return x.y.z }\n                          ^\n\nTypeError: Cannot read properties of undefined (reading 'z')\n    at f (/tmp/x/a.js:1:27)\n    at Object.<anonymous> (/tmp/x/a.js:2:1)\n\nNode.js v22.24.0\n";
        assert_eq!(uncaught(node).unwrap(), "TypeError at a.js:1:27");
        let go = "panic: runtime error: index out of range [5] with length 3\n\ngoroutine 1 [running]:\nmain.main()\n\t/tmp/a.go:5 +0x1d\nexit status 2\n";
        assert_eq!(uncaught(go).unwrap(), "panic: runtime error: index out of range [_] with length _");
        let java = "Exception in thread \"main\" java.lang.NumberFormatException: For input string: \"x\"\n\tat A.main(A.java:3)\n";
        assert_eq!(uncaught(java).unwrap(), "java.lang.NumberFormatException at A.main(A.java:3)");
        let dotnet = "Unhandled exception. System.InvalidOperationException: nothing in cart 3\n   at Shop.Cart.Pay(Int32 n) in /src/Cart.cs:line 12\n   at Program.Main()\n";
        assert_eq!(uncaught(dotnet).unwrap(), "System.InvalidOperationException at Shop.Cart.Pay(Int32 n)");
        let framework = "Unhandled Exception: System.Exception: closed\r\n at noon in Paris\r\n   at Shop.Cart.Pay() in C:\\src\\Cart.cs:line 12\r\n";
        assert_eq!(uncaught(framework).unwrap(), "System.Exception at Shop.Cart.Pay()");
        assert_eq!(uncaught("Unhandled exception. CartException: empty\n   at Cart.Pay()\n").unwrap(), "CartException at Cart.Pay()");
        assert_eq!(uncaught("error: no such file\n"), None);
    }

    /// The form is that of Core Foundation, and the second reason what `RCTFormatError` in React Native makes.
    #[test]
    fn knows_an_exception_that_ends_a_mac_app() {
        let cocoa = "2027-01-01 10:00:00.000 Shop[1:2] *** Terminating app due to uncaught exception 'NSRangeException', reason: '*** -[__NSArray0 objectAtIndex:]: index 5 beyond bounds for empty array'\n*** First throw call stack:\n(\n\t0   CoreFoundation  0x1 a + 1\n)\n";
        assert_eq!(uncaught(cocoa).unwrap(), "NSRangeException: *** -[__NSArray_ objectAtIndex:]: index _ beyond bounds for empty array");
        let react = "*** Terminating app due to uncaught exception 'RCTFatalException: Unhandled JS Exception: TypeError: Cannot read property 'price' of undefined', reason: 'Unhandled JS Exception: TypeError: Cannot read property 'price' of undefined, stack:\npay@1:234\nonPress@1:9\n'\n";
        assert_eq!(uncaught(react).unwrap(), "JavaScript TypeError at pay@1:234");
    }
}
