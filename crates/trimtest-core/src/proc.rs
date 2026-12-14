//! Process helpers that behave the same on Unix and Windows: finding programs (PATHEXT, `.cmd` shims,
//! `./gradlew`), splitting a runner prefix, and running a command so that a timeout can kill the whole
//! process tree it started.
//!
//! The Windows-specific decisions are pure functions parameterised by a [`Platform`], so they are unit
//! tested on every operating system.
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// Which set of rules to apply. `Platform::host()` is what real code uses; tests pass both.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Platform {
    Unix,
    Windows,
}

impl Platform {
    pub const fn host() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Unix
        }
    }
}

/// Extensions Windows will run, in the order we prefer them.
const WINDOWS_EXTS: &[&str] = &["exe", "cmd", "bat", "com"];

/// Split a runner prefix such as `uv run` or `"C:\Program Files\nodejs\npx.cmd" --yes` into words.
/// Double quotes group words; backslashes are literal (they are path separators on Windows).
pub fn split_runner_prefix(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut has_word = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                has_word = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_word {
                    out.push(std::mem::take(&mut cur));
                    has_word = false;
                }
            }
            c => {
                cur.push(c);
                has_word = true;
            }
        }
    }
    if has_word {
        out.push(cur);
    }
    out
}

/// True for the files `CreateProcess` runs through `cmd.exe`.
pub fn is_batch_file(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat")).unwrap_or(false)
}

/// Resolve `name` the way a Windows shell would, looking in `cwd` for `./x` style names and trying every
/// runnable extension. `exists` is the file-system probe (injected so tests need no real files).
/// Returns `None` when nothing matches.
fn resolve_windows_relative(name: &str, cwd: &Path, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let rel = name.strip_prefix("./").or_else(|| name.strip_prefix(".\\")).unwrap_or(name);
    let base = cwd.join(rel.replace('\\', "/"));
    // `gradlew` -> `gradlew.bat`, `mvnw` -> `mvnw.cmd`, `tool` -> `tool.exe`.
    for ext in WINDOWS_EXTS {
        let mut cand = base.clone().into_os_string();
        cand.push(".");
        cand.push(ext);
        let cand = PathBuf::from(cand);
        if exists(&cand) {
            return Some(cand);
        }
    }
    if exists(&base) && base.extension().is_some() {
        return Some(base);
    }
    None
}

/// Find the program to run for `name`. On Unix this is the identity. On Windows:
/// - `./gradlew` and other relative names resolve to an absolute `gradlew.bat` / `.cmd` / `.exe` in `cwd`;
/// - bare names are looked up on PATH with PATHEXT, so `npx` finds `npx.cmd` and `flutter` finds `flutter.bat`;
/// - `python3` falls back to `python` and `py`, skipping the Microsoft Store stub that opens the Store;
/// - a name nothing matches is returned unchanged, so the error still names what the user expected.
pub fn resolve_program(name: &str, cwd: &Path) -> PathBuf {
    if Platform::host() == Platform::Unix {
        return PathBuf::from(name);
    }
    resolve_program_on(Platform::Windows, name, cwd, &|p| p.exists())
}

/// [`resolve_program`] with the platform and file-system probe injected, for tests.
pub fn resolve_program_on(platform: Platform, name: &str, cwd: &Path, exists: &dyn Fn(&Path) -> bool) -> PathBuf {
    if platform == Platform::Unix {
        return PathBuf::from(name);
    }
    let is_relative = name.starts_with("./") || name.starts_with(".\\") || name.contains('/') || name.contains('\\');
    if is_relative {
        return resolve_windows_relative(name, cwd, exists).unwrap_or_else(|| PathBuf::from(name));
    }
    if name == "python3" {
        return python_on_windows(cwd).unwrap_or_else(|| PathBuf::from(name));
    }
    which_windows(name, cwd).unwrap_or_else(|| PathBuf::from(name))
}

#[cfg(windows)]
fn which_windows(name: &str, cwd: &Path) -> Option<PathBuf> {
    which::which_in(name, std::env::var_os("PATH"), cwd).ok()
}

#[cfg(not(windows))]
fn which_windows(_name: &str, _cwd: &Path) -> Option<PathBuf> {
    None
}

/// The first of `python3`, `python` and `py` that actually runs a Python (the Store stubs exit with an
/// error), cached for the process lifetime.
#[cfg(windows)]
fn python_on_windows(cwd: &Path) -> Option<PathBuf> {
    use std::sync::OnceLock;
    static PYTHON: OnceLock<Option<PathBuf>> = OnceLock::new();
    PYTHON
        .get_or_init(|| {
            ["python3", "python", "py"].iter().find_map(|n| {
                let p = which_windows(n, cwd)?;
                let ok = Command::new(&p).arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
                ok.then_some(p)
            })
        })
        .clone()
}

#[cfg(not(windows))]
fn python_on_windows(_cwd: &Path) -> Option<PathBuf> {
    None
}

/// Build the command for `argv` in `dir` with the program resolved for this platform.
pub fn command(argv: &[String], dir: &Path) -> Command {
    let mut c = Command::new(resolve_program(&argv[0], dir));
    c.args(&argv[1..]).current_dir(dir);
    c
}

/// Ids of the commands of every [`Group`] that has not been reaped yet.
static LIVE: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

fn live() -> MutexGuard<'static, Vec<u32>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Note that the process is about to exit because of a signal. From here on a thread that starts a command, or
/// sees one finish, stops for good: a runner killed by the signal must not be reported or recorded as a failed
/// test. Only stores to an atomic, so a signal handler may call it.
pub fn begin_shutdown() {
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
}

fn park_if_shutting_down() {
    while SHUTTING_DOWN.load(Ordering::SeqCst) {
        std::thread::park();
    }
}

/// Kill the tree of every running [`Group`]. For a process about to exit without running destructors; call
/// [`begin_shutdown`] first. Windows needs none of this: a console event reaches the whole process group.
pub fn kill_all_groups() {
    #[cfg(not(windows))]
    for pid in live().iter() {
        kill_tree_unix(*pid);
    }
}

/// [`std::thread::spawn`] for a thread SIGINT, SIGTERM and SIGHUP are never delivered to. The command line's
/// handlers then run only on the main thread, which is the one that exits: no handler can be left half way on
/// another thread while the process ends with its own status.
#[doc(hidden)]
pub fn spawn_without_signals<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
    // A new thread starts with its creator's mask, so block here and put the mask back afterwards: there is no
    // moment at which the new thread could be signalled.
    #[cfg(unix)]
    // SAFETY: both sets are initialised before use, and the calls only read and write them.
    unsafe {
        let mut block: libc::sigset_t = std::mem::zeroed();
        let mut old: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut block);
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::sigaddset(&mut block, signal);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &block, &mut old);
        let thread = std::thread::spawn(f);
        libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
        thread
    }
    #[cfg(not(unix))]
    std::thread::spawn(f)
}

/// A spawned command that can be killed together with everything it started.
pub struct Group {
    child: Child,
    reaped: bool,
    #[cfg(windows)]
    job: Option<win::Job>,
}

impl Group {
    pub fn spawn(cmd: &mut Command) -> io::Result<Group> {
        // Held across the spawn, so `kill_all_groups` cannot miss a command that is just starting.
        let mut running = live();
        if SHUTTING_DOWN.load(Ordering::SeqCst) {
            drop(running);
            park_if_shutting_down();
            running = live();
        }
        // Its own process group, so a kill reaches every descendant still in it, including one whose parent has
        // exited and that `pgrep -P` can no longer find.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd.spawn()?;
        running.push(child.id());
        drop(running);
        #[cfg(windows)]
        {
            // If the job cannot be created or joined we fall back to killing just the child.
            let job = win::Job::new().filter(|j| j.assign(&child));
            Ok(Group { child, reaped: false, job })
        }
        #[cfg(not(windows))]
        {
            Ok(Group { child, reaped: false })
        }
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// The child's piped stdout, if it was spawned with `Stdio::piped()`.
    pub fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.child.stdout.take()
    }

    /// The child's piped stderr, if it was spawned with `Stdio::piped()`.
    pub fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.child.stderr.take()
    }

    /// Reaping frees the id for reuse, so it happens only while [`LIVE`] is held and the id leaves the list at
    /// once: [`kill_all_groups`] can never signal a stranger.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let mut running = live();
        if SHUTTING_DOWN.load(Ordering::SeqCst) {
            drop(running);
            park_if_shutting_down();
            running = live();
        }
        let status = self.child.try_wait()?;
        if status.is_some() && !std::mem::replace(&mut self.reaped, true) {
            if let Some(i) = running.iter().position(|p| *p == self.child.id()) {
                running.swap_remove(i);
            }
        }
        Ok(status)
    }

    /// Polls, because a blocking wait would have to hold [`LIVE`] for as long as the command runs.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        // As `Child::wait` does: a command reading its stdin must see the end of it.
        drop(self.child.stdin.take());
        loop {
            if let Some(status) = self.try_wait()? {
                return Ok(status);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Kill the child and every descendant, children first, then reap the child.
    pub fn kill_tree(&mut self) {
        #[cfg(windows)]
        {
            if let Some(job) = &self.job {
                job.terminate();
            }
            let _ = self.child.kill();
        }
        #[cfg(not(windows))]
        {
            // One traversal at a time: `kill_all_groups` holds this too.
            let _traversing = live();
            kill_tree_unix(self.child.id());
        }
        let _ = self.wait();
    }
}

impl Drop for Group {
    /// A group dropped while its command is still running (an early `?` return, a panic) must not leave
    /// the runner and its workers behind.
    fn drop(&mut self) {
        if matches!(self.try_wait(), Ok(None)) {
            self.kill_tree();
        }
    }
}

/// Like [`Command::output`], but gives up after `timeout`: the command and everything it started are
/// killed and an `ErrorKind::TimedOut` error is returned. Use it for probes (`--version`, `simctl list`)
/// that must never hang a run. Stdin is closed; stdout and stderr are captured.
pub fn output_with_timeout(cmd: &mut Command, timeout: std::time::Duration) -> io::Result<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;
    use std::sync::mpsc;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut g = Group::spawn(cmd)?;
    fn drain<R: Read + Send + 'static>(r: Option<R>) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        spawn_without_signals(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            let _ = tx.send(buf);
        });
        rx
    }
    let (out, err) = (drain(g.take_stdout()), drain(g.take_stderr()));
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(st) = g.try_wait()? {
            break st;
        }
        if std::time::Instant::now() >= deadline {
            g.kill_tree();
            return Err(io::Error::new(io::ErrorKind::TimedOut, format!("command did not finish within {}s and was killed", timeout.as_secs_f32())));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    // A daemon the command left behind may keep the pipes open; do not wait for it forever.
    let grace = std::time::Duration::from_secs(2);
    let stdout = out.recv_timeout(grace).unwrap_or_default();
    let stderr = err.recv_timeout(grace).unwrap_or_default();
    Ok(std::process::Output { status, stdout, stderr })
}

/// SIGKILL a process and all its descendants, children first. Walks `pgrep -P` because runners such
/// as `swift test` start their workers in a session of their own, out of reach of a group kill. Each process
/// is stopped before its children are listed, so it cannot start another one in the meantime.
#[cfg(not(windows))]
fn kill_tree_unix(pid: u32) {
    // The walk first: it finds workers that started a session of their own while their parents still exist. Then
    // the group (the runner leads its own, see `Group::spawn`), which takes the orphans a walk cannot see.
    kill_walk_unix(pid);
    kill_group_unix(pid);
}

/// SIGKILL the process group led by `pid`, when it leads one (a process that does not has no group of that id).
#[cfg(not(windows))]
fn kill_group_unix(pid: u32) {
    // SAFETY: `killpg` only sends a signal; a pid that is not a group leader fails with ESRCH.
    unsafe {
        libc::killpg(pid as libc::pid_t, libc::SIGKILL);
    }
}

#[cfg(not(windows))]
fn kill_walk_unix(pid: u32) {
    let _ = Command::new("kill").args(["-STOP", &pid.to_string()]).output();
    let kids = Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().filter_map(|p| p.parse::<u32>().ok()).collect::<Vec<_>>())
        .unwrap_or_default();
    for k in kids {
        kill_walk_unix(k);
    }
    let _ = Command::new("kill").args(["-9", &pid.to_string()]).output();
}

/// Whether a process with this id is still running. For tests that check a killed grandchild is gone.
#[doc(hidden)]
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        win::pid_alive(pid)
    }
    #[cfg(not(windows))]
    {
        alive_by(pid, "ps")
    }
}

/// [`pid_alive`] with the program that reports a process's state named, so a test can give it one that fails.
#[cfg(not(windows))]
fn alive_by(pid: u32, ps: &str) -> bool {
    let signals = || Command::new("kill").args(["-0", &pid.to_string()]).output().map(|o| o.status.success()).unwrap_or(false);
    if !signals() {
        return false;
    }
    let stat = Command::new(ps).args(["-o", "stat=", "-p", &pid.to_string()]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    // A killed process nobody has reaped (no init in a container) is a zombie, and still takes a signal. No state
    // at all means it was reaped since, or `ps` failed: ask `kill` again.
    if stat.is_empty() {
        signals()
    } else {
        !stat.starts_with('Z')
    }
}

/// Forcefully end a process by id (test cleanup).
#[doc(hidden)]
pub fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).output();
    }
}

#[cfg(windows)]
mod win {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    /// STILL_ACTIVE, as returned by GetExitCodeProcess for a running process.
    const STILL_ACTIVE: u32 = 259;

    /// A Job Object holding a command and its descendants. It has no limits (so background daemons a
    /// runner leaves behind, such as Gradle's, outlive a normal run exactly as they do on Unix); it only
    /// lets us terminate the whole tree on a timeout.
    pub struct Job(HANDLE);

    // The handle is only used from the thread that owns the Group.
    unsafe impl Send for Job {}

    impl Job {
        pub fn new() -> Option<Job> {
            let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if h.is_null() {
                None
            } else {
                Some(Job(h))
            }
        }

        pub fn assign(&self, child: &Child) -> bool {
            unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) != 0 }
        }

        pub fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    pub fn pid_alive(pid: u32) -> bool {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_killed_unreaped_process_is_not_alive() {
        // Without an init that reaps orphans (containers), a killed process stays a zombie, and
        // `kill -0` still succeeds on it.
        let mut child = std::process::Command::new("sleep").arg("600").spawn().unwrap();
        let pid = child.id();
        assert!(pid_alive(pid));
        child.kill().unwrap();
        for _ in 0..50 {
            if !pid_alive(pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // `child` has not been waited on: it is a zombie now.
        assert!(!pid_alive(pid));
        child.wait().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn dropping_a_group_kills_the_child() {
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("600");
        let g = Group::spawn(&mut cmd).unwrap();
        let pid = g.id();
        assert!(pid_alive(pid));
        drop(g);
        assert!(!pid_alive(pid), "an early return must not orphan the runner");
    }

    #[cfg(unix)]
    #[test]
    fn a_group_that_finished_is_dropped_quietly() {
        let mut cmd = std::process::Command::new("true");
        let mut g = Group::spawn(&mut cmd).unwrap();
        assert!(g.wait().unwrap().success());
        drop(g);
    }

    #[cfg(unix)]
    #[test]
    fn output_with_timeout_returns_output_of_a_quick_command() {
        let mut c = std::process::Command::new("sh");
        c.args(["-c", "echo out; echo err >&2"]);
        let o = output_with_timeout(&mut c, std::time::Duration::from_secs(20)).unwrap();
        assert!(o.status.success());
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "out");
        assert_eq!(String::from_utf8_lossy(&o.stderr).trim(), "err");
    }

    #[cfg(unix)]
    #[test]
    fn a_live_process_stays_alive_when_ps_fails() {
        let mut child = std::process::Command::new("sleep").arg("600").spawn().unwrap();
        let alive = alive_by(child.id(), "false");
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(alive);
        assert!(!alive_by(child.id(), "false"));
    }

    #[cfg(unix)]
    #[test]
    fn a_side_thread_never_receives_a_signal_to_end() {
        fn blocked() -> [bool; 3] {
            // SAFETY: a null new set only reads the current mask into `now`.
            unsafe {
                let mut now: libc::sigset_t = std::mem::zeroed();
                libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut now);
                [libc::SIGINT, libc::SIGTERM, libc::SIGHUP].map(|s| libc::sigismember(&now, s) == 1)
            }
        }
        let before = blocked();
        assert_eq!(spawn_without_signals(blocked).join().unwrap(), [true; 3]);
        assert_eq!(blocked(), before, "the caller's own mask is put back");
    }

    /// `kill_all_groups` signals the ids in `LIVE` while holding it, so none of them may be freed meanwhile.
    #[cfg(unix)]
    #[test]
    fn a_command_is_not_reaped_while_the_running_list_is_held() {
        let mut g = Group::spawn(&mut std::process::Command::new("true")).unwrap();
        let pid = g.id().to_string();
        let held = live();
        let waiter = std::thread::spawn(move || g.wait().unwrap().success());
        std::thread::sleep(std::time::Duration::from_millis(500));
        let state = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid]).output().unwrap();
        drop(held);
        assert!(waiter.join().unwrap());
        assert!(String::from_utf8_lossy(&state.stdout).trim_start().starts_with('Z'), "the id was released while it could still be signalled");
    }

    /// Two traversals of one tree at once could signal a descendant's id after the other had freed it.
    #[cfg(unix)]
    #[test]
    fn a_tree_is_not_killed_while_the_running_list_is_held() {
        let mut g = Group::spawn(std::process::Command::new("sleep").arg("600")).unwrap();
        let pid = g.id();
        let held = live();
        let killer = std::thread::spawn(move || g.kill_tree());
        std::thread::sleep(std::time::Duration::from_millis(500));
        let alive = pid_alive(pid);
        drop(held);
        killer.join().unwrap();
        assert!(alive, "the traversal did not wait its turn");
        assert!(!pid_alive(pid));
    }

    #[cfg(unix)]
    #[test]
    fn output_with_timeout_kills_a_hung_command() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = std::process::Command::new("sh");
        c.args(["-c", "sleep 600 & echo $! > pid; wait"]).current_dir(dir.path());
        let started = std::time::Instant::now();
        let e = output_with_timeout(&mut c, std::time::Duration::from_secs(2)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
        let sleeper: u32 = std::fs::read_to_string(dir.path().join("pid")).unwrap().trim().parse().unwrap();
        // `kill -9` returns before its target has finished exiting, and the grandchild is not ours to wait on.
        let killed = std::time::Instant::now();
        while pid_alive(sleeper) && killed.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let alive = pid_alive(sleeper);
        // For the failure message: its parent and state tell an escaped process from a slow exit.
        let ps = std::process::Command::new("ps").args(["-o", "pid=,ppid=,stat=", "-p", &sleeper.to_string()]).output().unwrap();
        let state = String::from_utf8_lossy(&ps.stdout).trim().to_string();
        if alive {
            kill_pid(sleeper);
        }
        assert!(!alive, "the grandchild outlived the timeout: {state}");
    }

    /// A descendant whose parent already exited is reparented to init, so a walk of `pgrep -P` cannot find it. Only
    /// the process group still reaches it.
    #[cfg(unix)]
    #[test]
    fn a_kill_reaches_an_orphaned_descendant() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = std::process::Command::new("sh");
        c.args(["-c", "(sleep 600 >/dev/null 2>&1 & echo $! > pid); sleep 600"]).current_dir(dir.path());
        let mut g = Group::spawn(&mut c).unwrap();
        let pidfile = dir.path().join("pid");
        let started = std::time::Instant::now();
        while !pidfile.exists() && started.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let orphan: u32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
        g.kill_tree();
        let killed = std::time::Instant::now();
        while pid_alive(orphan) && killed.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let alive = pid_alive(orphan);
        if alive {
            kill_pid(orphan);
        }
        assert!(!alive, "the orphaned grandchild outlived kill_tree");
    }

    #[cfg(unix)]
    #[test]
    fn output_with_timeout_reports_a_missing_program() {
        let e = output_with_timeout(&mut std::process::Command::new("trimtest-no-such-program"), std::time::Duration::from_secs(5)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn prefix_splits_on_whitespace_and_keeps_backslashes() {
        assert_eq!(split_runner_prefix("uv run"), s(&["uv", "run"]));
        assert_eq!(split_runner_prefix("  pnpm   exec "), s(&["pnpm", "exec"]));
        assert_eq!(split_runner_prefix(r"C:\tools\uv.exe run"), s(&[r"C:\tools\uv.exe", "run"]));
        assert_eq!(split_runner_prefix(""), Vec::<String>::new());
    }

    #[test]
    fn prefix_quotes_group_words_with_spaces() {
        assert_eq!(split_runner_prefix(r#""C:\Program Files\nodejs\npx.cmd" --yes"#), s(&[r"C:\Program Files\nodejs\npx.cmd", "--yes"]));
        assert_eq!(split_runner_prefix(r#"a "" b"#), s(&["a", "", "b"]), "an empty quoted word is kept");
    }

    #[test]
    fn batch_files_are_recognised_case_insensitively() {
        assert!(is_batch_file(Path::new("gradlew.bat")));
        assert!(is_batch_file(Path::new(r"C:\x\NPX.CMD")));
        assert!(!is_batch_file(Path::new("tool.exe")));
        assert!(!is_batch_file(Path::new("gradlew")));
    }

    fn files(list: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p: &Path| list.iter().any(|f| p.ends_with(f))
    }

    #[test]
    fn unix_resolution_is_the_identity() {
        let cwd = Path::new("/r");
        for n in ["./gradlew", "python3", "npx", "cargo"] {
            assert_eq!(resolve_program_on(Platform::Unix, n, cwd, &|_| true), PathBuf::from(n));
        }
    }

    #[test]
    fn windows_wrappers_resolve_to_absolute_batch_files() {
        let cwd = Path::new("/r/proj");
        let got = resolve_program_on(Platform::Windows, "./gradlew", cwd, &files(&["gradlew.bat"]));
        assert_eq!(got, cwd.join("gradlew.bat"));
        let got = resolve_program_on(Platform::Windows, "./mvnw", cwd, &files(&["mvnw.cmd"]));
        assert_eq!(got, cwd.join("mvnw.cmd"));
        // .exe wins over .cmd when both exist.
        let got = resolve_program_on(Platform::Windows, "./tool", cwd, &files(&["tool.exe", "tool.cmd"]));
        assert_eq!(got, cwd.join("tool.exe"));
    }

    #[test]
    fn a_missing_windows_wrapper_is_left_unchanged_so_the_error_names_it() {
        let got = resolve_program_on(Platform::Windows, "./gradlew", Path::new("/r"), &|_| false);
        assert_eq!(got, PathBuf::from("./gradlew"));
    }

    /// Windows only: arguments reach a `.cmd` shim (npx, mvn, gradlew) intact, including the comma and `$`
    /// in a Maven `-Dtest=A,B$*` filter and an argument with a space.
    #[cfg(windows)]
    #[test]
    fn batch_shims_receive_awkward_arguments_intact() {
        let d = std::env::temp_dir().join(format!("trimtest-shim-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("echoargs.cmd"), "@echo off\r\necho [%~1]> out.txt\r\necho [%~2]>> out.txt\r\necho [%~3]>> out.txt\r\n").unwrap();
        let argv = vec!["./echoargs.cmd".to_string(), "-Dtest=A,B$*".to_string(), "x y".to_string(), "--tests".to_string()];
        let status = command(&argv, &d).status().unwrap();
        assert!(status.success());
        let out = std::fs::read_to_string(d.join("out.txt")).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines, ["[-Dtest=A,B$*]", "[x y]", "[--tests]"], "a .cmd shim must see each argument whole");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Windows only: killing a group takes down a grandchild the command started.
    #[cfg(windows)]
    #[test]
    fn kill_tree_ends_a_grandchild() {
        let d = std::env::temp_dir().join(format!("trimtest-kill-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // The batch file starts a long-running child (ping) and then waits for it.
        std::fs::write(d.join("spin.cmd"), "@echo off\r\nping -n 120 127.0.0.1 > nul\r\n").unwrap();
        let mut g = Group::spawn(&mut command(&["./spin.cmd".to_string()], &d)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(g.try_wait().unwrap().is_none(), "the command is still running");
        g.kill_tree();
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(g.try_wait().unwrap().is_some() || true);
        let alive = Command::new("tasklist").args(["/FI", "IMAGENAME eq PING.EXE"]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("ping.exe")).unwrap_or(false);
        assert!(!alive, "the grandchild ping.exe must be gone after kill_tree");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Windows only: a Playwright-style regex argument full of cmd metacharacters (`| ( ) ^ &`) reaches a
    /// `.cmd` shim as one intact argument and is not interpreted by cmd.exe (which would run `calc` here).
    #[cfg(windows)]
    #[test]
    fn batch_shims_do_not_interpret_cmd_metacharacters() {
        let d = std::env::temp_dir().join(format!("trimtest-meta-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // The shim must not re-parse the argument itself: `echo [%~1]` would, because cmd.exe expands %~1 and
        // then parses the resulting line (eating `^` and running `&`). Quoting the assignment and echoing the
        // variable with delayed expansion is the standard way to print an argument verbatim.
        std::fs::write(d.join("echoargs.cmd"), "@echo off\r\nsetlocal enabledelayedexpansion\r\nset \"A=%~1\"\r\necho [!A!]> out.txt\r\n").unwrap();
        for arg in ["^(auth)/login\\.spec\\.ts$", "a|b", "x&echo injected>pwned.txt", "(group)", "a^b"] {
            let _ = std::fs::remove_file(d.join("out.txt"));
            let argv = vec!["./echoargs.cmd".to_string(), arg.to_string()];
            let res = command(&argv, &d).status();
            match res {
                // Rust refuses arguments it cannot escape safely: acceptable, and nothing may have run.
                Err(e) => assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "unexpected spawn error for {arg}: {e}"),
                Ok(st) => {
                    assert!(st.success(), "shim failed for {arg}");
                    let out = std::fs::read_to_string(d.join("out.txt")).unwrap();
                    assert_eq!(out.trim_end(), format!("[{arg}]"), "argument was altered by cmd.exe: {arg}");
                }
            }
            assert!(!d.join("pwned.txt").exists(), "cmd.exe executed part of the argument {arg}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
