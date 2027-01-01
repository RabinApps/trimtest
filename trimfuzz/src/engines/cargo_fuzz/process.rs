//! Runs a built fuzz target within its limits, and listens to what libFuzzer says.
use crate::config::Limits;
use crate::runner::{kill_rest, uses_more_than, MEMORY_EVERY};
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use trimtest_core::proc::Group;

/// The time to start, to read the stored inputs and to describe a failure, on top of the time to fuzz.
const SLACK: Duration = Duration::from_secs(20);
/// The time that a target gets to save its input when we end it.
#[cfg(unix)]
const LAST_WORDS: Duration = Duration::from_secs(10);
/// The memory that it may take for that at least, over its limit. The sanitizer and the tool that looks up places in the
/// code need some, whatever the limit is.
const MEMORY_TO_SAVE: u64 = 512 * 1024 * 1024;

pub struct Fuzzer<'a> {
    pub program: &'a Path,
    pub limits: Limits,
    pub stop: &'a AtomicBool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// It ended by itself, whether it failed or not.
    Itself,
    /// We ended it: it took longer than libFuzzer should have let it.
    TooLong,
    /// We ended it: it went over the memory limit.
    TooMuch,
    /// Someone asked us to stop.
    Stopped,
}

pub struct Ended {
    pub why: Why,
    pub status: ExitStatus,
    pub heard: Heard,
    /// The input that failed.
    pub input: Option<Vec<u8>>,
    pub took: Duration,
}

impl Fuzzer<'_> {
    /// Fuzzes until the first failure, or for `time`. New inputs go to `corpus`.
    pub fn fuzz(&self, corpus: &Path, dictionary: Option<&Path>, seed: u64, time: Duration) -> Result<Ended> {
        // libFuzzer takes 0 as "choose one yourself".
        let seed = (seed % u64::from(u32::MAX)) + 1;
        let mut args: Vec<OsString> = vec![format!("-seed={seed}").into(), format!("-max_total_time={}", time.as_secs_f64().ceil()).into(), format!("-max_len={}", self.limits.max_input).into()];
        if let Some(path) = dictionary {
            args.push(flag("-dict=", path));
        }
        args.push(corpus.into());
        // It looks at the clock only after each five inputs, and can run each of them twice to look for memory leaks.
        self.run(args, time + 10 * self.timeout())
    }

    /// Runs one input, in a process of its own.
    pub fn run_one(&self, input: &[u8]) -> Result<Ended> {
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), input)?;
        self.run(vec![file.path().into()], 3 * self.timeout())
    }

    /// libFuzzer takes only whole seconds.
    fn timeout(&self) -> Duration {
        Duration::from_secs(self.limits.timeout.ceil() as u64)
    }

    /// `time` is how long it may take at most, without the [`SLACK`].
    fn run(&self, args: Vec<OsString>, time: Duration) -> Result<Ended> {
        // Its own folder, also for temporary files: a target that is ended half way leaves them behind.
        let folder = tempfile::Builder::new().prefix("trimfuzz-").tempdir().context("cannot make a temporary folder")?;
        let (inside, failed) = (folder.path().join("run"), folder.path().join("failed"));
        std::fs::create_dir(&inside)?;
        std::fs::create_dir(&failed)?;
        let mut command = Command::new(self.program);
        command.current_dir(&inside).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        command.envs(["TMPDIR", "TMP", "TEMP"].map(|v| (v, &inside)));
        // The first is what `cargo fuzz run` sets. The second gives places in the code where llvm-symbolizer is missing.
        command.env("ASAN_OPTIONS", with("ASAN_OPTIONS", "detect_odr_violation=0:allow_addr2line=1:symbolize=1"));
        // The sanitizer prints the stack already.
        command.env("RUST_BACKTRACE", "0");
        command.args([format!("-timeout={}", self.timeout().as_secs()), format!("-rss_limit_mb={}", self.limits.memory_mb), "-print_final_stats=1".into()]);
        // libFuzzer joins this and the file name as they are.
        command.arg(flag("-artifact_prefix=", &failed.join(""))).args(args);
        let started = Instant::now();
        let mut group = Group::spawn(&mut command).with_context(|| format!("cannot start {}", self.program.display()))?;
        drop(command);
        let heard = Arc::new(Mutex::new(Heard::default()));
        let done = listen(group.take_stderr().context("no output to read")?, heard.clone());
        let why = self.watch(&mut group, &heard, time + SLACK)?;
        let took = started.elapsed();
        let status = group.wait()?;
        kill_rest(group.id());
        // Not for ever: something that it started may hold the pipe.
        let _ = done.recv_timeout(Duration::from_secs(2));
        let heard = std::mem::take(&mut *lock(&heard));
        Ok(Ended { why, status, heard, input: failing_input(&failed)?, took })
    }

    /// Waits for the end, or for a limit. libFuzzer has the same limits, but looks at memory only once a second, and its
    /// time limit has been seen not to work on some systems.
    fn watch(&self, group: &mut Group, heard: &Mutex<Heard>, longest: Duration) -> Result<Why> {
        let limit = self.limits.memory_mb.saturating_mul(1024 * 1024);
        let started = Instant::now();
        let mut memory_due = Duration::ZERO;
        loop {
            if group.try_wait()?.is_some() {
                return Ok(Why::Itself);
            }
            let elapsed = started.elapsed();
            if self.stop.load(Ordering::SeqCst) {
                group.kill_tree();
                return Ok(Why::Stopped);
            }
            if elapsed >= longest {
                end_and_save(group, None)?;
                return Ok(Why::TooLong);
            }
            if elapsed >= memory_due {
                memory_due = elapsed + MEMORY_EVERY;
                // Once it describes a failure, the memory is that of the tool that looks up places in the code.
                if uses_more_than(group.id(), limit) && !lock(heard).failed {
                    end_and_save(group, Some(limit.saturating_add(limit.max(MEMORY_TO_SAVE))))?;
                    return Ok(Why::TooMuch);
                }
            }
            std::thread::sleep((elapsed / 8).clamp(Duration::from_millis(1), Duration::from_millis(20)));
        }
    }
}

/// Ends a target in the way that makes libFuzzer save the input it is working on, and by force if that does not help.
fn end_and_save(group: &mut Group, most_memory: Option<u64>) -> Result<()> {
    #[cfg(unix)]
    {
        // SAFETY: only sends a signal, to a child that has not been waited for.
        unsafe {
            libc::kill(group.id() as libc::pid_t, libc::SIGABRT);
        }
        let started = Instant::now();
        while started.elapsed() < LAST_WORDS && !most_memory.is_some_and(|m| uses_more_than(group.id(), m)) {
            if group.try_wait()?.is_some() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(not(unix))]
    let _ = most_memory;
    group.kill_tree();
    Ok(())
}

/// An environment variable with more options at its end, where they win.
fn with(name: &str, more: &str) -> OsString {
    let mut all = std::env::var_os(name).unwrap_or_default();
    if !all.is_empty() {
        all.push(":");
    }
    all.push(more);
    all
}

fn flag(name: &str, path: &Path) -> OsString {
    let mut all = OsString::from(name);
    all.push(path);
    all
}

/// The input that libFuzzer saved. It also saves inputs that are only slow, which are no failure.
fn failing_input(folder: &Path) -> Result<Option<Vec<u8>>> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with("slow-unit-") {
            return Ok(Some(std::fs::read(entry.path())?));
        }
    }
    Ok(None)
}

/// What libFuzzer said, as far as we need it.
#[derive(Debug, Default)]
pub struct Heard {
    pub runs: u64,
    pub edges: u64,
    pub edges_at_first: Option<u64>,
    pub edges_reached: u64,
    /// A description of the failure has begun.
    pub failed: bool,
    pub report: String,
    /// The last lines, for when it ends without a report.
    pub last: String,
}

/// Enough for a panic message, and for the longest stack that a sanitizer prints.
const MESSAGE: usize = 8 * 1024;
const REPORT: usize = 64 * 1024;
const LAST: usize = 2000;

impl Heard {
    fn hear(&mut self, line: &str) {
        let number = |text: &str| text.trim_start().split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse::<u64>().ok());
        let after = |mark: &str| line.split_once(mark).and_then(|(_, rest)| number(rest));
        // Like `#1374	NEW    cov: 21 ft: 21 corp: 2/3b`
        if let Some(runs) = line.strip_prefix('#').and_then(|rest| rest.split_once('\t')).and_then(|(n, _)| n.parse().ok()) {
            self.runs = self.runs.max(runs);
            let reached = after(" cov: ").unwrap_or(0);
            self.edges_reached = self.edges_reached.max(reached);
            if line.contains("\tINITED") {
                self.edges_at_first = Some(reached);
            }
        } else if let Some(runs) = line.strip_prefix("stat::number_of_executed_units:").and_then(number) {
            self.runs = self.runs.max(runs);
        } else if line.starts_with("INFO: Loaded ") && line.contains(" inline 8-bit counters") {
            self.edges = after("(").unwrap_or(0);
        }
        self.describe(line);
        if self.last.len() > 2 * LAST {
            let from = (self.last.len() - LAST..).find(|i| self.last.is_char_boundary(*i)).unwrap_or(0);
            self.last.drain(..from);
        }
        self.last.push_str(line);
    }

    fn describe(&mut self, line: &str) {
        if !self.failed {
            // A target may catch its panics. Only the last one before the end counts.
            if line.contains("panicked at ") || line.starts_with("memory allocation of ") {
                self.report.clear();
                self.report.push_str(line);
                return;
            }
            self.failed = ["ERROR: ", "WARNING: "]
                .iter()
                .any(|level| line.split_once(level).is_some_and(|(_, what)| what.starts_with("libFuzzer: ") || what.split(':').next().is_some_and(|w| w.ends_with("Sanitizer"))));
        }
        let room = if self.failed { REPORT } else { MESSAGE };
        if (self.failed || !self.report.is_empty()) && self.report.len() + line.len() <= room {
            self.report.push_str(line);
        }
    }
}

/// Reads on a thread, line by line. The receiver hears when all is read.
fn listen(stream: impl Read + Send + 'static, heard: Arc<Mutex<Heard>>) -> Receiver<()> {
    const LONGEST_LINE: u64 = 64 * 1024;
    let (send, receive) = channel();
    std::thread::spawn(move || {
        let mut stream = BufReader::new(stream);
        let mut line = Vec::new();
        // A target can print its input, so a line can have any length and any bytes.
        while let Ok(1..) = stream.by_ref().take(LONGEST_LINE).read_until(b'\n', &mut line) {
            lock(&heard).hear(&String::from_utf8_lossy(&line));
            line.clear();
        }
        let _ = send.send(());
    });
    receive
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(text: &str) -> Heard {
        let mut h = Heard::default();
        text.split_inclusive('\n').for_each(|l| h.hear(l));
        h
    }

    #[test]
    fn knows_how_far_it_got() {
        let h = heard("INFO: Loaded 1 modules   (414 inline 8-bit counters): 414 [0x55, 0x56), \n#2\tINITED cov: 21 ft: 21 corp: 1/1b exec/s: 0 rss: 33Mb\n#8\tNEW    cov: 24 ft: 24 corp: 2/3b lim: 4 exec/s: 0\nstat::number_of_executed_units: 1374\n");
        assert_eq!((h.edges, h.edges_at_first, h.edges_reached, h.runs), (414, Some(21), 24, 1374));
        assert!(!h.failed && h.report.is_empty());
    }

    #[test]
    fn a_panic_that_the_target_caught_is_not_the_failure() {
        let chatter = "nothing\n".repeat(5000);
        let h = heard(&format!("thread 'a' panicked at src/a.rs:1:1:\nfirst\n{chatter}thread 'a' panicked at src/a.rs:2:2:\nsecond\n==1== ERROR: libFuzzer: deadly signal\n    #0 0x1 in f\n"));
        assert!(h.failed && !h.report.contains("first") && h.report.contains("second") && h.report.ends_with("in f\n"), "{}", h.report);
        assert!(h.last.len() <= 3 * LAST);
    }
}
