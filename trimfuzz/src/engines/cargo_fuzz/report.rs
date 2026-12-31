//! Turns what libFuzzer and the sanitizer said into a failure. The same bug must give the same signature, whatever the input.
use super::process::{Ended, Why};
use crate::oracle::{steady, uncaught, without_home, Failure, Kind};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
// Like `ERROR: AddressSanitizer: heap-buffer-overflow on address 0x7c0410be0093 at pc ...`
pattern!(SANITIZER, r"(?m)(?:ERROR|WARNING): \w+Sanitizer: (.+?)(?: on | \(|$)");
pattern!(LIBFUZZER, r"(?m)ERROR: libFuzzer: (.+?)(?: \(| after |$)");
pattern!(MEMORY, r"(?m)ERROR: libFuzzer: out-of-memory|ERROR: AddressSanitizer: (?:requested allocation size|allocator is |out of memory|out-of-memory)|^memory allocation of \d+ bytes failed");
// Like `    #0 0x55ad2ea2db65 in mycrate::parse /home/me/mycrate/src/lib.rs:27:39`
pattern!(FRAME, r"(?m)^\s*#\d+ .* ((?:/|[A-Za-z]:[\\/])[^:\n]*):(\d+)(?::\d+)?\s*$");

/// `None` when nothing failed.
pub fn judge(ended: &Ended, root: &Path) -> Option<Failure> {
    let report = &ended.heard.report;
    let fail = |kind, signature: String| Some(Failure { kind, signature });
    // The place differs between inputs for these two: it is only where the program was at that moment.
    if ended.why == Why::TooMuch || (ended.heard.failed && MEMORY.is_match(report)) {
        return fail(Kind::Memory, "used too much memory".into());
    }
    if ended.why == Why::TooLong {
        return fail(Kind::Hang, "did not end in time".into());
    }
    if ended.status.success() {
        return None;
    }
    if let Some(c) = SANITIZER.captures(report) {
        let error = steady(&c[1]);
        // The same recursion can run out of stack in any of its functions.
        let signature = if error == "stack-overflow" { error } else { with_place(error, report, root) };
        return fail(Kind::Sanitizer, signature);
    }
    let how = LIBFUZZER.captures(report).map(|c| steady(&c[1]))?;
    if how == "timeout" {
        return fail(Kind::Hang, "did not end in time".into());
    }
    if let Some(panic) = uncaught(report) {
        // A panic inside Rust's own library says nothing about which code asked for it.
        let panic = panic.strip_prefix("panicked at ").map_or(panic.clone(), |p| format!("panicked at {}", relative(p, root)));
        return fail(Kind::Uncaught, if panic.contains("library/") { with_place(panic, report, root) } else { panic });
    }
    fail(Kind::Crash, with_place(how, report, root))
}

fn with_place(what: String, report: &str, root: &Path) -> String {
    match place(report, root) {
        Some(place) => format!("{what} in {place}"),
        None => what,
    }
}

/// The first place in the stack that is not in Rust's library, the C library, the sanitizer or libFuzzer.
fn place(report: &str, root: &Path) -> Option<String> {
    let elsewhere = ["/rustc/", "/rustlib/src/", "libfuzzer-sys-", "/compiler-rt/", "/llvm-project/"];
    let mut frames = FRAME.captures_iter(report).map(|c| (c[1].replace('\\', "/"), c[2].to_string()));
    let (file, line) = frames.find(|(file, _)| !elsewhere.iter().any(|e| file.contains(e)))?;
    Some(format!("{}:{line}", without_home(relative(&file, root))))
}

/// A path without the folder of the project, which differs between computers.
fn relative<'a>(file: &'a str, root: &Path) -> &'a str {
    let inside = |root: &Path| file.strip_prefix(&*root.to_string_lossy()).and_then(|f| f.strip_prefix(['/', '\\']));
    inside(root).or_else(|| inside(&root.canonicalize().ok()?)).unwrap_or(file)
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::process::Heard;
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    fn signature(report: &str) -> (Kind, String) {
        let heard = Heard { failed: true, report: report.into(), ..Heard::default() };
        let ended = Ended { why: Why::Itself, status: std::process::ExitStatus::from_raw(77 << 8), heard, input: None, took: Default::default() };
        let f = judge(&ended, Path::new("/home/me/my app")).unwrap();
        (f.kind, f.signature)
    }

    const LIBRARY: &str = "    #0 0x1 in malloc (/x/target+0x11f424) (BuildId: a5)\n    #1 0x2 in alloc /rustc/528ecff/library/alloc/src/alloc.rs:158:9\n";

    #[test]
    fn a_sanitizer_report_is_known_by_the_first_place_in_the_project() {
        let report = |address: &str| {
            format!(
                "==1==ERROR: AddressSanitizer: heap-buffer-overflow on address {address} at pc 0x1\nREAD of size 1\n{LIBRARY}    #2 0x3 in <a::B as c::D<e, f>>::g /home/me/my app/src/lib.rs:27:39\n"
            )
        };
        let expected = (Kind::Sanitizer, "heap-buffer-overflow in src/lib.rs:27".to_string());
        assert_eq!(signature(&report("0x7c0410be0093")), expected);
        assert_eq!(signature(&report("0x7be640ffca33")), expected);
        let leak =
            format!("==1==ERROR: LeakSanitizer: detected memory leaks\n\nDirect leak of 5 byte(s)\n{LIBRARY}    #2 0x3 in f /root/.cargo/registry/src/index.crates.io-19/zip-1.0.0/src/a.rs:3:1\n");
        assert_eq!(signature(&leak), (Kind::Sanitizer, "detected memory leaks in zip-1.0.0/src/a.rs:3".into()));
        // Without a symbolizer there is no place.
        assert_eq!(signature("==1==ERROR: AddressSanitizer: SEGV on unknown address 0x0 (pc 0x1)\n    #0 0x1  (/x/target+0x1) (BuildId: a5)\n").1, "SEGV");
    }

    #[test]
    fn a_panic_is_known_by_its_place_and_not_its_message() {
        let report =
            |place: &str| format!("thread '<unnamed>' (1) panicked at {place}:14:54:\nbad 0x12\n==1== ERROR: libFuzzer: deadly signal\n{LIBRARY}    #2 0x3 in f /home/me/my app/src/b.rs:9:1\n");
        assert_eq!(signature(&report("/home/me/my app/crates/a/src/lib.rs")), (Kind::Uncaught, "panicked at crates/a/src/lib.rs:14".into()));
        assert_eq!(signature(&report("src/lib.rs")).1, "panicked at src/lib.rs:14");
        assert_eq!(signature(&report("/rustc/528ecff/library/alloc/src/raw_vec/mod.rs")).1, "panicked at library/alloc/src/raw_vec/mod.rs:14 in src/b.rs:9");
    }

    #[test]
    fn hangs_memory_and_deep_recursion_do_not_depend_on_where_it_was() {
        let stack = "    #0 0x3 in f /home/me/my app/src/b.rs:9:1\n";
        assert_eq!(signature(&format!("==1== ERROR: libFuzzer: timeout after 3 seconds\n{stack}")).0, Kind::Hang);
        for memory in [
            "==1== ERROR: libFuzzer: out-of-memory (malloc(3221225472))",
            "==1==ERROR: AddressSanitizer: requested allocation size 0x10000000001 (0x1 after adjustments) exceeds maximum supported size",
            "memory allocation of 9 bytes failed\n==1== ERROR: libFuzzer: deadly signal",
        ] {
            assert_eq!(signature(&format!("{memory}\n{stack}")), (Kind::Memory, "used too much memory".into()));
        }
        assert_eq!(signature(&format!("==1==ERROR: AddressSanitizer: stack-overflow on address 0x7 (pc 0x1)\n{stack}")).1, "stack-overflow");
        assert_eq!(signature(&format!("==1== ERROR: libFuzzer: fuzz target exited\n{stack}")), (Kind::Crash, "fuzz target exited in src/b.rs:9".into()));
    }
}
