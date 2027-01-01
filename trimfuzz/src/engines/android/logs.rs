//! Finds crashes in what monkey and the device's log say, and names each by its error and the app's own first frame.
//!
//! No text here was recorded from a device. The formats come from the code that writes them:
//!
//! - monkey's `// CRASH:` and `// NOT RESPONDING:` blocks: AOSP `cmds/monkey/.../Monkey.java`, `ActivityController`
//! - `FATAL EXCEPTION:`: AOSP `com/android/internal/os/RuntimeInit.java`, `logUncaught`
//! - `ANR in ...`: AOSP `com/android/server/am/ProcessErrorStateRecord.java`, `appNotResponding`
//! - native crashes: AOSP `debuggerd/libdebuggerd/tombstone_proto_to_text.cpp`, and `NativeCrashListener.java`, which
//!   gives the same text to monkey
//! - React Native: `ExceptionsManagerModule.kt` and `JSStackTrace.kt`
//! - Flutter: `runtime/dart_vm_initializer.cc` in the engine, and `foundation/assertions.dart` in the framework
//! - Capacitor: `BridgeWebChromeClient.java`, `onConsoleMessage`
use super::super::app_errors::{android_page_errors, dart_errors, javascript, seen, Seen};
use crate::oracle::{steady, Kind};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
pattern!(BLOCK, r"^// (CRASH|NOT RESPONDING): (\S+) \(pid (\d+)\)");
// `logcat -v threadtime`: date, time, process, thread, priority, tag, message.
pattern!(LOG_LINE, r"^\d\d-\d\d \d\d:\d\d:\d\d\.\d+\s+(\d+)\s+\d+ [VDIWEFA] (.*?)\s*: ?(.*)$");
pattern!(JAVA_FRAME, r"^\s+at ([\w.$<>/-]+)(\(.*\))");
pattern!(SIGNAL, r"signal \d+ \((\w+)\)");
pattern!(NATIVE_FRAME, r"#\d\d pc ([0-9a-f]+)\s+(\S+)(?: \(offset 0x[0-9a-f]+\))?(?: \((.+)\+\d+\))?");
pattern!(STARTED, r"^Start proc (\d+):([^/ ]+)/");

/// Code that is not the app's own, by the start of its Java name.
const PLATFORM: &[&str] = &[
    "android.",
    "androidx.",
    "com.android.",
    "com.facebook.hermes.",
    "com.facebook.jni.",
    "com.facebook.react.",
    "com.google.android.",
    "dalvik.",
    "expo.modules.",
    "io.flutter.",
    "java.",
    "javax.",
    "jdk.",
    "kotlin.",
    "kotlinx.",
    "libcore.",
    "sun.",
];
/// Libraries that come with the app and are not its own code.
const LIBRARIES: &[&str] = &["libc++_shared.so", "libfbjni.so", "libflutter.so", "libhermes.so", "libhermesvm.so", "libjsi.so", "libreactnative.so"];

/// Every different failure of the app in one round. `log` is the device's log as `threadtime`, from the start of the round.
pub fn failures(monkey: &str, log: &str, package: &str) -> Vec<Seen> {
    let monkey = monkey_blocks(monkey, package);
    let log = Log::read(log, package);
    // The log repeats what monkey reports, with less of an ANR. It counts where monkey says nothing, for example about
    // what happened after monkey had ended.
    let or = |first: Vec<Seen>, second: Vec<Seen>| if first.is_empty() { second } else { first };
    let mut all = or(monkey.java, log.java());
    all.extend(or(monkey.native, log.native()));
    all.extend(or(monkey.anr, log.anr()));
    all.extend(log.dart());
    all.extend(log.pages());
    let mut known = HashSet::new();
    all.retain(|s| known.insert(s.failure.signature.clone()));
    all
}

/// Other programs that failed during the round, which makes monkey stop as well.
pub fn others(monkey: &str, package: &str) -> Vec<String> {
    monkey.lines().filter_map(|l| BLOCK.captures(l)).filter(|c| !is_app(&c[2], package)).map(|c| c[2].to_string()).collect()
}

/// An app can have more processes, called `<package>:<name>`.
fn is_app(process: &str, package: &str) -> bool {
    process.strip_prefix(package).is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
}

#[derive(Default)]
struct Blocks {
    java: Vec<Seen>,
    native: Vec<Seen>,
    anr: Vec<Seen>,
}

fn monkey_blocks(text: &str, package: &str) -> Blocks {
    let mut blocks = Blocks::default();
    let lines: Vec<&str> = text.lines().collect();
    for (at, line) in lines.iter().enumerate() {
        let Some(c) = BLOCK.captures(line).filter(|c| is_app(&c[2], package)) else { continue };
        let rest = lines[at + 1..].iter().take_while(|l| !BLOCK.is_match(l));
        if &c[1] == "NOT RESPONDING" {
            let body: Vec<&str> = rest.copied().collect();
            blocks.anr.push(anr(&body, &c[2]));
            continue;
        }
        let rest: Vec<&str> = rest.copied().collect();
        // The stack comes after a few lines about the crash and the device. Of a message with more than one line, like
        // that of a JavaScript error, monkey marks only the first as its own.
        let stack = rest.iter().position(|l| l.starts_with("// Build Time:")).map_or(&rest[..], |n| &rest[n + 1..]);
        let stack: Vec<&str> = stack.iter().map_while(|l| l.strip_prefix("//")).map(|l| l.strip_prefix(' ').unwrap_or(l)).collect();
        if rest.contains(&"// Short Msg: Native crash") {
            blocks.native.push(native(&stack));
        } else {
            blocks.java.push(java(&stack, package));
        }
    }
    blocks
}

struct LogLine<'a> {
    process: &'a str,
    tag: &'a str,
    message: &'a str,
}

struct Log<'a> {
    lines: Vec<LogLine<'a>>,
    package: &'a str,
}

impl<'a> Log<'a> {
    fn read(text: &'a str, package: &'a str) -> Log<'a> {
        let lines = text.lines().filter_map(|l| LOG_LINE.captures(l)).map(|c| {
            let part = |n| c.get(n).map_or("", |m| m.as_str());
            LogLine { process: part(1), tag: part(2), message: part(3) }
        });
        Log { lines: lines.collect(), package }
    }

    /// The messages with this tag, cut before each one that `starts` a report. What comes before the first is left out.
    fn reports(&self, tag: &str, starts: impl Fn(&str) -> bool) -> Vec<Vec<&'a str>> {
        let mut reports: Vec<(&str, Vec<&str>)> = Vec::new();
        for l in self.lines.iter().filter(|l| l.tag == tag) {
            if starts(l.message) {
                reports.push((l.process, vec![l.message]));
            } else if let Some((_, report)) = reports.iter_mut().rev().find(|(process, _)| *process == l.process) {
                report.push(l.message);
            }
        }
        reports.into_iter().map(|(_, r)| r).collect()
    }

    fn java(&self) -> Vec<Seen> {
        let ours = |r: &[&str]| r.iter().find_map(|l| l.strip_prefix("Process: ")).and_then(|l| l.split(", PID:").next()).is_some_and(|p| is_app(p, self.package));
        let reports = self.reports("AndroidRuntime", |m| m.starts_with("FATAL EXCEPTION: "));
        // After the thread, and the line with the process.
        reports.iter().filter(|r| ours(r)).map(|r| java(&r[2.min(r.len())..], self.package)).collect()
    }

    fn native(&self) -> Vec<Seen> {
        let ours = |r: &[&str]| r.iter().any(|l| l.split_once(">>> ").and_then(|(_, l)| l.split_once(" <<<")).is_some_and(|(p, _)| is_app(p, self.package)));
        self.reports("DEBUG", |m| m.starts_with("*** *** ***")).iter().filter(|r| ours(r)).map(|r| native(r)).collect()
    }

    fn anr(&self) -> Vec<Seen> {
        let name = |r: &[&str]| r[0]["ANR in ".len()..].split(' ').next().unwrap_or_default().to_string();
        let reports = self.reports("ActivityManager", |m| m.starts_with("ANR in "));
        reports.iter().map(|r| (name(r), r)).filter(|(name, _)| is_app(name, self.package)).map(|(name, r)| anr(r, &name)).collect()
    }

    /// The app's processes, as far as the log says that they started.
    fn processes(&self) -> HashSet<&'a str> {
        self.lines
            .iter()
            .filter(|l| l.tag == "ActivityManager")
            .filter_map(|l| STARTED.captures(l.message))
            .filter(|c| is_app(&c[2], self.package))
            .filter_map(|c| c.get(1))
            .map(|m| m.as_str())
            .collect()
    }

    /// Errors in Dart that the app did not handle. Flutter goes on after one, so monkey does not see them.
    fn dart(&self) -> Vec<Seen> {
        let ours = self.processes();
        // Without a known process, every Flutter line counts: monkey keeps other apps from starting.
        let lines: Vec<&str> = self.lines.iter().filter(|l| l.tag == "flutter" && (ours.is_empty() || ours.contains(l.process))).map(|l| l.message).collect();
        dart_errors(&lines)
    }

    /// Errors in JavaScript that nothing handled in the app's web views, which go on after one too.
    fn pages(&self) -> Vec<Seen> {
        let ours = self.processes();
        // Other programs on the device have web views as well, so only a known process counts for what Chromium writes.
        let counts = |l: &&LogLine| match l.tag {
            "Capacitor/Console" => ours.is_empty() || ours.contains(l.process),
            "chromium" => ours.contains(l.process),
            _ => false,
        };
        android_page_errors(&self.lines.iter().filter(counts).map(|l| l.message).collect::<Vec<_>>())
    }
}

/// A Java or Kotlin exception, or one of JavaScript that React Native turned into one.
fn java(stack: &[&str], package: &str) -> Seen {
    let mut parts: Vec<&[&str]> = Vec::new();
    let mut from = 0;
    for (at, line) in stack.iter().enumerate() {
        if line.starts_with("Caused by: ") && at > from {
            parts.push(&stack[from..at]);
            from = at;
        }
    }
    parts.push(&stack[from..]);
    let class = |part: &[&str]| part.first().map_or("", |l| l.trim_start_matches("Caused by: ")).split([':', ' ']).next().unwrap_or_default().to_string();
    if let Some(js) = parts.iter().find(|p| class(p).ends_with(".JavascriptException")) {
        return seen(Kind::Uncaught, javascript(js.join("\n").split_once("JavascriptException: ").map_or("", |(_, m)| m)), stack);
    }
    // The last cause is where it began. The app's part in it can be further out.
    let frame = parts.iter().rev().find_map(|p| app_frame(p, package)).or_else(|| parts.iter().rev().find_map(|p| frames(p).next()));
    let cause = parts.last().map(|p| class(p)).unwrap_or_default();
    seen(Kind::Uncaught, format!("{cause} at {}", frame.unwrap_or("an unknown place".into())), stack)
}

fn frames<'a>(part: &'a [&str]) -> impl Iterator<Item = String> + 'a {
    part.iter().filter_map(|l| JAVA_FRAME.captures(l)).map(|c| format!("{}{}", &c[1], &c[2]))
}

/// The first frame under the app's own name, or else the first that is not Android's or a framework's.
fn app_frame(part: &[&str], package: &str) -> Option<String> {
    let own = format!("{package}.");
    frames(part).find(|f| f.starts_with(&own)).or_else(|| frames(part).find(|f| !PLATFORM.iter().any(|p| f.starts_with(p))))
}

fn native(report: &[&str]) -> Seen {
    let signal = report.iter().find_map(|l| SIGNAL.captures(l)).map_or("native crash".to_string(), |c| c[1].to_string());
    // The first backtrace is that of the thread that crashed.
    let start = report.iter().position(|l| l.trim() == "backtrace:").map_or(0, |n| n + 1);
    // Notes can come before the frames.
    let frames: Vec<_> = report[start..].iter().skip_while(|l| !NATIVE_FRAME.is_match(l)).map_while(|l| NATIVE_FRAME.captures(l)).collect();
    // A library inside the app's archive is `base.apk!name.so`.
    let library = |path: &str| path.rsplit(['/', '!']).next().unwrap_or(path).to_string();
    let from_app = |path: &str| path.starts_with("/data/") || path.contains(".apk!");
    let own = frames.iter().find(|c| from_app(&c[2]) && !LIBRARIES.contains(&library(&c[2]).as_str()));
    let place = own.or(frames.iter().find(|c| from_app(&c[2]))).or(frames.first()).map_or("an unknown place".to_string(), |c| match c.get(3) {
        Some(function) => format!("{} ({})", library(&c[2]), function.as_str()),
        None => format!("{}+0x{}", library(&c[2]), c[1].trim_start_matches('0')),
    });
    seen(Kind::Crash, format!("{signal} at {place}"), report)
}

/// The reason, and where the main thread was when the report has the threads of the process.
fn anr(report: &[&str], process: &str) -> Seen {
    let command = format!("Cmd line: {process}");
    let threads = report.iter().position(|l| l.trim_end() == command).map_or(&[][..], |n| &report[n..]);
    let main = threads.iter().position(|l| l.starts_with("\"main\" ")).map_or(&[][..], |n| &threads[n + 1..]);
    let main: Vec<&str> = main.iter().take_while(|l| !l.trim().is_empty()).copied().collect();
    if let Some(frame) = app_frame(&main, process.split(':').next().unwrap_or(process)) {
        let text: Vec<&str> = report.iter().take(4).chain(&main).copied().collect();
        return seen(Kind::Hang, format!("not responding at {frame}"), &text);
    }
    let reason = report.iter().find_map(|l| l.strip_prefix("Reason: ")).unwrap_or("no reason given");
    // What is in brackets names a window and says how long it took.
    let reason = steady(reason.split(" (").next().unwrap_or(reason));
    seen(Kind::Hang, format!("not responding: {reason}"), report)
}

/// The texts are written after the code named at the top of this file. They are not recordings.
#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "com.acme.shop";

    fn log(process: u32, tag: &str, priority: char, messages: &str) -> String {
        messages.lines().map(|m| format!("12-31 10:00:00.123 {process:>5} {:>5} {priority} {tag:<8}: {m}\n", process + 1)).collect()
    }

    fn commented(text: &str) -> String {
        text.lines().map(|l| format!("// {l}\n")).collect()
    }

    fn crash(short: &str, long: &str, stack: &str) -> String {
        format!(
            "// CRASH: com.acme.shop (pid 4321)\n// Short Msg: {short}\n// Long Msg: {long}\n// Build Label: google/sdk/emu:16\n// Build Changelist: 1\n// Build Time: 1700000000000\n{}** Monkey aborted due to error.\n",
            commented(stack)
        )
    }

    fn signatures(monkey: &str, log: &str) -> Vec<(Kind, String)> {
        failures(monkey, log, APP).into_iter().map(|s| (s.failure.kind, s.failure.signature)).collect()
    }

    const JAVA: &str = "java.lang.RuntimeException: Unable to start activity ComponentInfo{com.acme.shop/com.acme.shop.Main}: java.lang.IllegalStateException: cart 17 is empty\n\tat android.app.ActivityThread.performLaunchActivity(ActivityThread.java:4048)\n\tat com.android.internal.os.ZygoteInit.main(ZygoteInit.java:932)\nCaused by: java.lang.IllegalStateException: cart 17 is empty\n\tat java.util.Objects.requireNonNull(Objects.java:207)\n\tat com.other.Checks.check(Checks.kt:3)\n\tat com.acme.shop.Cart.total(Cart.kt:42)\n\tat com.acme.shop.Main.onCreate(Main.kt:12)\n\t... 9 more";

    #[test]
    fn a_java_crash_is_its_last_cause_at_the_first_frame_of_the_app() {
        let want = vec![(Kind::Uncaught, "java.lang.IllegalStateException at com.acme.shop.Cart.total(Cart.kt:42)".to_string())];
        let monkey = crash("java.lang.IllegalStateException", "java.lang.IllegalStateException: cart 17 is empty", JAVA);
        let log = log(4321, "AndroidRuntime", 'E', &format!("FATAL EXCEPTION: main\nProcess: com.acme.shop, PID: 4321\n{JAVA}"));
        assert_eq!(signatures(&monkey, ""), want);
        assert_eq!(signatures("", &log), want);
        assert_eq!(signatures(&monkey, &log), want, "one crash, not two");
        // Code of the app under another name than its application id.
        let other = JAVA.replace("com.acme.shop.", "org.acme.");
        assert_eq!(signatures(&crash("x", "x", &other), "")[0].1, "java.lang.IllegalStateException at com.other.Checks.check(Checks.kt:3)");
    }

    #[test]
    fn a_crash_of_another_program_is_not_the_apps() {
        for name in ["com.android.chrome", "com.acme.shopping", "com.acme.shop.beta"] {
            let monkey = crash("x", "x", JAVA).replace("CRASH: com.acme.shop ", &format!("CRASH: {name} "));
            let log = log(1, "AndroidRuntime", 'E', &format!("FATAL EXCEPTION: main\nProcess: {name}, PID: 1\n{JAVA}"));
            assert_eq!(signatures(&monkey, &log), [], "{name}");
            assert_eq!(others(&monkey, APP), [name]);
        }
        let service = crash("x", "x", JAVA).replace("CRASH: com.acme.shop ", "CRASH: com.acme.shop:sync ");
        assert_eq!(signatures(&service, "").len(), 1);
    }

    #[test]
    fn a_react_native_error_is_the_javascript_one() {
        for text in ["TypeError: Cannot read property 'price' of undefined, stack:", "TypeError: Cannot read property 'price' of undefined, js engine: hermes, stack:"] {
            let stack = format!("com.facebook.react.common.JavascriptException: {text}\ntotal@1:352901\nonPress@1:353002\n\n\tat com.facebook.react.modules.core.ExceptionsManagerModule.reportException(ExceptionsManagerModule.kt:52)\n\tat java.lang.reflect.Method.invoke(Native Method)");
            assert_eq!(
                signatures(&crash("com.facebook.react.common.JavascriptException", stack.split("\n\tat").next().unwrap(), &stack), ""),
                [(Kind::Uncaught, "JavaScript TypeError at total@1:352901".into())]
            );
        }
    }

    const NATIVE: &str = "*** *** *** *** *** *** *** *** *** *** *** *** *** *** *** ***\nBuild fingerprint: 'google/sdk/emu:16'\nABI: 'arm64'\nCmdline: com.acme.shop\npid: 4321, tid: 4350, name: worker  >>> com.acme.shop <<<\nsignal 11 (SIGSEGV), code 1 (SEGV_MAPERR), fault addr 0x0000000000000010\n    x0  0000000000000000  x1  0000007fd1b2c3d8\n2 total frames\nbacktrace:\n      #00 pc 000000000004f3b0  /apex/com.android.runtime/lib64/bionic/libc.so (memcpy+48) (BuildId: 0a1b)\n      #01 pc 0000000000012344  /data/app/~~Ab==/com.acme.shop-Cd==/base.apk!libflutter.so (offset 0x1000) (BuildId: 0b)\n      #02 pc 0000000000002344  /data/app/~~Ab==/com.acme.shop-Cd==/base.apk!libimage.so (offset 0x1000) (decode(char const*, int)+180) (BuildId: 0c)";

    #[test]
    fn a_native_crash_is_its_signal_at_the_first_library_of_the_app() {
        let want = vec![(Kind::Crash, "SIGSEGV at libimage.so (decode(char const*, int))".to_string())];
        assert_eq!(signatures(&crash("Native crash", "Native crash: Segmentation fault", NATIVE), ""), want);
        assert_eq!(signatures("", &log(99, "DEBUG", 'F', NATIVE)), want);
        assert_eq!(signatures("", &log(99, "DEBUG", 'F', &NATIVE.replace(">>> com.acme.shop <<<", ">>> /system/bin/x <<<"))), []);
        let nameless = NATIVE.replace(" (decode(char const*, int)+180)", "");
        assert_eq!(signatures("", &log(99, "DEBUG", 'F', &nameless))[0].1, "SIGSEGV at libimage.so+0x2344");
    }

    #[test]
    fn an_app_that_does_not_respond_is_where_its_main_thread_is() {
        let head = "ANR in com.acme.shop (com.acme.shop/.Main)\nPID: 4321\nReason: Input dispatching timed out (com.acme.shop/com.acme.shop.Main is not responding. Waited 5003ms for MotionEvent)\nLoad: 1.2 / 0.9 / 0.4";
        let threads = "\n----- pid 4321 at 2026-12-31 10:00:05 -----\nCmd line: com.acme.shop\n\nDALVIK THREADS (20):\n\"Signal Catcher\" daemon prio=10 tid=6 Runnable\n  at com.acme.shop.Wrong.place(Wrong.kt:1)\n\n\"main\" prio=5 tid=1 Sleeping\n  | group=\"main\" sCount=1\n  at java.lang.Thread.sleep(Native method)\n  - sleeping on <0x01> (a java.lang.Object)\n  at com.acme.shop.Sync.waitForAll(Sync.kt:9)\n\n// anr traces status was 0\n";
        let monkey = format!("// NOT RESPONDING: com.acme.shop (pid 4321)\n{head}\n\nprocrank:\nanr traces:\n{threads}");
        let log = log(600, "ActivityManager", 'E', head);
        let known = (Kind::Hang, "not responding at com.acme.shop.Sync.waitForAll(Sync.kt:9)".to_string());
        assert_eq!(signatures(&monkey, &log), [known]);
        // The threads can be out of reach. The log never has them.
        assert_eq!(signatures("", &log), [(Kind::Hang, "not responding: Input dispatching timed out".into())]);
    }

    #[test]
    fn dart_errors_come_from_the_log_because_flutter_goes_on() {
        let started =
            log(600, "ActivityManager", 'I', "Start proc 4321:com.acme.shop/u0a190 for next-top-activity {com.acme.shop/com.acme.shop.MainActivity}\nStart proc 5000:com.other/u0a2 for service");
        let error = "[ERROR:flutter/runtime/dart_vm_initializer.cc(40)] Unhandled Exception: Bad state: No element\n#0      List.first (dart:core-patch/growable_array.dart:344:5)\n#1      _CartState._pay (package:shop/cart.dart:42:17)\n<asynchronous suspension>\n";
        let want = vec![(Kind::Uncaught, "Dart Bad state at _CartState._pay (package:shop/cart.dart:42:17)".to_string())];
        assert_eq!(signatures("", &(started.clone() + &log(4321, "flutter", 'E', error))), want);
        assert_eq!(signatures("", &(started.clone() + &log(5000, "flutter", 'E', error))), [], "another app");
        let caught = "══╡ EXCEPTION CAUGHT BY GESTURE ╞═══════════════════\nThe following StateError was thrown while handling a gesture:\nBad state: No element\n\nWhen the exception was thrown, this was the stack:\n#0      List.first (dart:core-patch/growable_array.dart:344:5)\n#1      _CartState._pay (package:shop/cart.dart:42:17)\n#2      _InkResponseState.handleTap (package:flutter/src/material/ink_well.dart:1185:21)\n\nHandler: \"onTap\"\n════════════════════";
        assert_eq!(signatures("", &(started.clone() + &log(4321, "flutter", 'I', caught)))[0].1, "Dart StateError at _CartState._pay (package:shop/cart.dart:42:17)");
        assert_eq!(signatures("", &(started + &log(4321, "flutter", 'I', "an ordinary line\n#0 is a number"))), []);
    }

    /// After Capacitor 9.2.1 and the web view's own code.
    #[test]
    fn errors_in_a_web_view_come_from_the_log_unless_the_app_handled_them() {
        let started = log(600, "ActivityManager", 'I', "Start proc 4321:com.acme.shop/u0a190 for next-top-activity {com.acme.shop/com.acme.shop.MainActivity}");
        let uncaught = "File: https://localhost/shop.js - Line 8 - Msg: Uncaught TypeError: Cannot read properties of undefined (reading 'price')\nFile: https://localhost/shop.js - Line 13 - Msg: Uncaught (in promise) RangeError: nothing to send";
        let want = ["JavaScript TypeError at shop.js:8", "JavaScript RangeError at shop.js:13"].map(|s| (Kind::Uncaught, s.to_string()));
        assert_eq!(signatures("", &(started.clone() + &log(4321, "Capacitor/Console", 'E', uncaught))), want);
        assert_eq!(signatures("", &(started.clone() + &log(5000, "Capacitor/Console", 'E', uncaught))), [], "another app");
        // A debug build of Capacitor also logs the error that it did not handle, without the `Uncaught`.
        let logged = "File: https://localhost/shop.js - Line 22 - Msg: SyntaxError: handled\nFile: https://localhost/ - Line 1 - Msg: [object Object]";
        assert_eq!(signatures("", &(started.clone() + &log(4321, "Capacitor/Console", 'E', logged))), []);
        let plain = "[INFO:CONSOLE(8)] \"Uncaught TypeError: x\", source: file:///android_asset/shop.js?v=2 (8)\n[INFO:CONSOLE(9)] \"TypeError: handled\", source: file:///android_asset/shop.js (9)";
        assert_eq!(signatures("", &(started.clone() + &log(4321, "chromium", 'I', plain))), want[..1]);
        assert_eq!(signatures("", &log(4321, "chromium", 'I', plain)), [], "no one knows whose it is");
    }
}
