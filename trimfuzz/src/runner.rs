//! Runs a program once on one input, within its limits.
use crate::config::{Config, Input, Limits, Target, PLACEHOLDER};
use crate::sandbox::argv_from;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};
use trimtest_core::proc::{self, Group};

/// How much of each output stream is kept: this much of its start and this much of its end.
const KEEP: usize = 32 * 1024;
/// Linux allows 128 KB for one argument or variable, and Windows about 32 KB for a whole command line.
const MAX_ARG: usize = if cfg!(windows) { 8 * 1024 } else { 100 * 1024 };
const MAX_ARGS: usize = if cfg!(windows) { 24 * 1024 } else { 1024 * 1024 };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Exited(ExitStatus),
    TimedOut,
    /// It went over its memory limit.
    OutOfMemory,
}

#[derive(Debug)]
pub struct Run {
    pub end: End,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub took: Duration,
}

pub enum Outcome {
    Ran(Run),
    /// The system cannot pass this input on, for example an argument that is too long.
    Refused(io::Error),
    /// Someone asked us to stop.
    Stopped,
}

pub struct Runner<'a> {
    target: &'a Target,
    limits: Limits,
    argv: Vec<String>,
    stop: &'a AtomicBool,
}

impl<'a> Runner<'a> {
    pub fn new(config: &Config, target: &'a Target, stop: &'a AtomicBool) -> Runner<'a> {
        Runner { target, limits: config.limits_of(target), argv: argv_from(&config.root, &target.command), stop }
    }

    pub fn run(&self, folder: &Path, input: &[u8]) -> io::Result<Outcome> {
        let (mut command, stdin) = self.command(folder, input)?;
        command.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped());
        let started = Instant::now();
        let mut group = match Group::spawn(&mut command) {
            Ok(g) => g,
            Err(e) if matches!(e.kind(), io::ErrorKind::ArgumentListTooLong | io::ErrorKind::InvalidInput | io::ErrorKind::InvalidFilename) => return Ok(Outcome::Refused(e)),
            Err(e) => return Err(io::Error::new(e.kind(), format!("cannot start `{}`: {e}", self.argv[0]))),
        };
        // Its own copy of the pipes would keep them open after the program ends.
        drop(command);
        let (out, err) = (drain(group.take_stdout()), drain(group.take_stderr()));
        let Some(end) = self.watch(&mut group, started)? else {
            return Ok(Outcome::Stopped);
        };
        let took = started.elapsed();
        // What it left running would slow down every later run.
        kill_rest(group.id());
        let grace = Duration::from_secs(2);
        Ok(Outcome::Ran(Run { end, stdout: out.recv_timeout(grace).unwrap_or_default(), stderr: err.recv_timeout(grace).unwrap_or_default(), took }))
    }

    /// Waits for the end, or for a limit. `None` when asked to stop.
    fn watch(&self, group: &mut Group, started: Instant) -> io::Result<Option<End>> {
        let timeout = Duration::from_secs_f64(self.limits.timeout);
        let mut memory_due = MEMORY_EVERY;
        loop {
            if let Some(status) = group.try_wait()? {
                return Ok(Some(End::Exited(status)));
            }
            let elapsed = started.elapsed();
            let end = if self.stop.load(Ordering::SeqCst) {
                None
            } else if elapsed >= timeout {
                Some(End::TimedOut)
            } else if elapsed >= memory_due {
                memory_due = elapsed + MEMORY_EVERY;
                if !uses_more_than(group.id(), self.limits.memory_mb.saturating_mul(1024 * 1024)) {
                    continue;
                }
                Some(End::OutOfMemory)
            } else {
                // Short at first, because most runs are.
                std::thread::sleep((elapsed / 8).clamp(Duration::from_micros(200), Duration::from_millis(10)));
                continue;
            };
            group.kill_tree();
            return Ok(end);
        }
    }

    fn command(&self, folder: &Path, input: &[u8]) -> io::Result<(Command, Stdio)> {
        let mut args: Vec<OsString> = Vec::new();
        let mut stdin = Stdio::null();
        let rest = self.argv[1..].iter();
        match self.target.input {
            Input::Stdin => {
                // A file rather than a pipe: a program that never reads its input cannot block us.
                let mut file = tempfile::tempfile()?;
                file.write_all(input)?;
                io::Seek::rewind(&mut file)?;
                stdin = Stdio::from(file);
                args.extend(rest.map(OsString::from));
            }
            Input::File => {
                let path = folder.join(self.target.file.as_deref().unwrap_or(Path::new("input")));
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&path, input)?;
                let path = path.to_string_lossy();
                args.extend(rest.map(|a| OsString::from(a.replace(PLACEHOLDER, &path))));
            }
            Input::Args => {
                let made = arguments(input);
                let placed = self.argv.iter().any(|a| a == PLACEHOLDER);
                for a in rest {
                    if a == PLACEHOLDER {
                        args.extend(made.iter().cloned());
                    } else {
                        args.push(OsString::from(a));
                    }
                }
                if !placed {
                    args.extend(made);
                }
            }
            Input::Env => args.extend(rest.map(OsString::from)),
        }
        let mut command = Command::new(proc::resolve_program(&self.argv[0], folder));
        command.args(args).current_dir(folder).envs(&self.target.env);
        if let Some(name) = &self.target.variable {
            command.env(name, text(input));
        }
        Ok((command, stdin))
    }
}

/// Ends what is left of a process group whose leader has just ended. On Windows such a process stays.
pub fn kill_rest(leader: u32) {
    #[cfg(unix)]
    // SAFETY: only sends a signal. With nothing left in the group it does nothing.
    unsafe {
        libc::killpg(leader as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = leader;
}

/// One argument for each line. No program can be given a NUL, so those are left out.
fn arguments(input: &[u8]) -> Vec<OsString> {
    let mut room = MAX_ARGS;
    let mut args = Vec::new();
    for line in input.split(|b| *b == b'\n') {
        let arg = text(line);
        // Each one also costs the system a pointer.
        let size = arg.len() + 9;
        if size > room {
            break;
        }
        room -= size;
        args.push(arg);
    }
    // An empty input means no arguments, and not one empty argument.
    if input.is_empty() {
        args.clear();
    }
    args
}

fn text(bytes: &[u8]) -> OsString {
    let clean: Vec<u8> = bytes.iter().copied().filter(|b| *b != 0).take(MAX_ARG).collect();
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStringExt::from_vec(clean)
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(&clean).into_owned().into()
    }
}

/// Reads a stream to its end on a thread, and keeps its start and its end.
fn drain<R: Read + Send + 'static>(stream: Option<R>) -> Receiver<Vec<u8>> {
    let (send, receive) = channel();
    std::thread::spawn(move || {
        let (mut head, mut tail, mut chunk) = (Vec::new(), Vec::new(), [0u8; 8192]);
        if let Some(mut stream) = stream {
            while let Ok(n @ 1..) = stream.read(&mut chunk) {
                let to_head = n.min(KEEP - head.len());
                head.extend_from_slice(&chunk[..to_head]);
                tail.extend_from_slice(&chunk[to_head..n]);
                if tail.len() > 2 * KEEP {
                    tail.drain(..tail.len() - KEEP);
                }
            }
        }
        let skip = tail.len().saturating_sub(KEEP);
        head.extend_from_slice(&tail[skip..]);
        let _ = send.send(head);
    });
    receive
}

/// How often memory is measured. A program can go over its limit for this long.
pub const MEMORY_EVERY: Duration = Duration::from_millis(if cfg!(target_os = "macos") { 250 } else { 50 });

/// Memory in use, in bytes, by a process and all it started. 0 when it cannot be read, as when it has just ended.
#[cfg(target_os = "linux")]
pub fn memory_of(pid: u32) -> u64 {
    // SAFETY: only asks for a number.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
    let of_one = |pid: u32| {
        let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).unwrap_or_default();
        statm.split(' ').nth(1).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0) * page
    };
    tree_of(pid).into_iter().map(of_one).sum()
}

/// A process and all it started.
#[cfg(target_os = "linux")]
pub fn tree_of(pid: u32) -> Vec<u32> {
    let mut all = vec![pid];
    let mut next = 0;
    while let Some(pid) = all.get(next) {
        // Any thread may have started a child.
        for thread in std::fs::read_dir(format!("/proc/{pid}/task")).into_iter().flatten().flatten() {
            let children = std::fs::read_to_string(thread.path().join("children")).unwrap_or_default();
            all.extend(children.split_whitespace().filter_map(|p| p.parse::<u32>().ok()));
        }
        next += 1;
    }
    all
}

/// A process and all it started. Windows gives an id again after its process has ended, so a stranger can name one of these
/// ids as its parent. It is older than the process that has the id now.
#[cfg(windows)]
pub fn tree_of(pid: u32) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut pairs = Vec::new();
    // SAFETY: the handle is checked before use and closed once, and `entry` says how large it is, as the call wants.
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if all != INVALID_HANDLE_VALUE {
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(all, &mut entry);
            while more != 0 {
                pairs.push((entry.th32ParentProcessID, entry.th32ProcessID));
                more = Process32NextW(all, &mut entry);
            }
            CloseHandle(all);
        }
    }
    let mut tree = vec![pid];
    let mut next = 0;
    while let Some(parent) = tree.get(next).copied() {
        let since = started(parent);
        let own = |child: u32| matches!((since, started(child)), (Some(parent), Some(child)) if child >= parent);
        let children: Vec<u32> = pairs.iter().filter(|(p, c)| *p == parent && !tree.contains(c) && own(*c)).map(|(_, c)| *c).collect();
        tree.extend(children);
        next += 1;
    }
    tree
}

/// When a process started, in the time of Windows. `None` when it cannot be read.
#[cfg(windows)]
fn started(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is checked before use and closed once, and all four places to write to are valid.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut times: [FILETIME; 4] = std::mem::zeroed();
        let [start, exit, kernel, user] = &mut times;
        let read = GetProcessTimes(process, start, exit, kernel, user) != 0;
        CloseHandle(process);
        read.then(|| (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime))
    }
}

/// The process group, which leaves out a child that started a group of its own.
#[cfg(all(unix, not(target_os = "linux")))]
pub fn tree_of(pid: u32) -> Vec<u32> {
    let out = Command::new("ps").args(["-axo", "pgid=,pid="]).output().map(|o| o.stdout).unwrap_or_default();
    let of_group = |line: &str| {
        let mut n = line.split_whitespace().map(|n| n.parse::<u32>().ok());
        (n.next()?? == pid).then(|| n.next().flatten()).flatten()
    };
    String::from_utf8_lossy(&out).lines().filter_map(of_group).collect()
}

/// Whether a program and all it started use more memory than this. While it starts another program, the two can share all
/// of its memory for a moment, and `memory_of` counts that twice. So the slower way has the last word.
pub fn uses_more_than(pid: u32, bytes: u64) -> bool {
    memory_of(pid) > bytes && shared_memory_of(pid) > bytes
}

/// Like `memory_of`, for a program such as a browser, whose many processes share much of their memory: what they share
/// counts once. Slower to measure.
#[cfg(target_os = "linux")]
pub fn shared_memory_of(pid: u32) -> u64 {
    let of_one = |pid: u32| {
        let rollup = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap_or_default();
        let line = rollup.lines().find_map(|l| l.strip_prefix("Pss:")).unwrap_or_default();
        line.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0) * 1024
    };
    tree_of(pid).into_iter().map(of_one).sum()
}

#[cfg(not(target_os = "linux"))]
pub fn shared_memory_of(pid: u32) -> u64 {
    memory_of(pid)
}

/// The process group, which leaves out a child that started a group of its own.
#[cfg(all(unix, not(target_os = "linux")))]
pub fn memory_of(pid: u32) -> u64 {
    let out = Command::new("ps").args(["-axo", "pgid=,rss="]).output().map(|o| o.stdout).unwrap_or_default();
    let kilobytes: u64 = String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| {
            let mut n = l.split_whitespace().map(|n| n.parse::<u64>().ok());
            (n.next()?? == pid as u64).then(|| n.next().flatten()).flatten()
        })
        .sum();
    kilobytes * 1024
}

/// The program itself, without what it started.
#[cfg(windows)]
pub fn memory_of(pid: u32) -> u64 {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is checked before use and closed once, and `counters` is as large as the size we pass.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return 0;
        }
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let read = K32GetProcessMemoryInfo(process, &mut counters, size) != 0;
        CloseHandle(process);
        if read {
            // Private memory, which also counts what was swapped out.
            counters.PagefileUsage as u64
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_is_an_argument_without_nuls() {
        assert_eq!(arguments(b""), Vec::<OsString>::new());
        assert_eq!(arguments(b"-a\n\nb\0c"), ["-a", "", "bc"].map(OsString::from));
    }

    #[test]
    fn long_output_keeps_its_start_and_its_end() {
        let mut long = b"start".to_vec();
        long.extend(vec![b'.'; 10 * KEEP]);
        long.extend(b"end");
        let kept = drain(Some(io::Cursor::new(long))).recv().unwrap();
        assert_eq!(kept.len(), 2 * KEEP);
        assert!(kept.starts_with(b"start") && kept.ends_with(b"end"));
    }
}
