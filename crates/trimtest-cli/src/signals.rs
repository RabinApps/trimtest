//! SIGINT, SIGTERM and SIGHUP sent to `trimtest` alone must not leave the runners it started alive: kill
//! their trees, then end. Elsewhere than Unix this does nothing.

#[cfg(unix)]
mod unix {
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Once, OnceLock};

    /// 0, the signal that arrived, or [`EXITING`]: one value, so a signal and a normal exit cannot both win.
    static RECEIVED: AtomicI32 = AtomicI32::new(0);
    const EXITING: i32 = -1;
    static CLEANUP: OnceLock<fn() -> i32> = OnceLock::new();

    extern "C" fn on_signal(signal: libc::c_int) {
        if !publish(signal, &RECEIVED, trimtest_core::proc::begin_shutdown) {
            // The process is already exiting and nothing will act on a record: let the signal end it.
            // SAFETY: both calls are async-signal-safe.
            unsafe {
                libc::signal(signal, libc::SIG_DFL);
                libc::raise(signal);
            }
        }
    }

    /// False if a normal exit was decided first.
    fn publish(signal: libc::c_int, received: &AtomicI32, begin_shutdown: impl FnOnce()) -> bool {
        // This order: the handler may run on any thread, and be overtaken by the watcher between the two.
        begin_shutdown();
        // A loop rather than `fetch_update`, which newer toolchains deprecate and the minimum one cannot replace.
        let mut now = received.load(Ordering::SeqCst);
        while now != EXITING {
            match received.compare_exchange(now, signal, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return true,
                Err(changed) => now = changed,
            }
        }
        false
    }

    /// Claim the end of the process for a normal exit; false if a signal has arrived.
    pub(crate) fn claim_exit() -> bool {
        matches!(RECEIVED.compare_exchange(0, EXITING, Ordering::SeqCst, Ordering::SeqCst), Ok(_) | Err(EXITING))
    }

    fn handle(signal: libc::c_int) {
        // SAFETY: the handler only stores to atomics, which is async-signal-safe.
        unsafe {
            libc::signal(signal, on_signal as *const () as usize as libc::sighandler_t);
        }
    }

    fn ignored(signal: libc::c_int) -> bool {
        // SAFETY: a null new action only reads the current one into `old`.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &mut old) == 0 && old.sa_sigaction == libc::SIG_IGN
        }
    }

    /// A watcher thread does the work (the handler only sets flags), so it happens even when the main thread
    /// is blocked waiting for a runner.
    fn watch() {
        static WATCHER: Once = Once::new();
        WATCHER.call_once(|| {
            trimtest_core::proc::spawn_without_signals(|| loop {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let signal = RECEIVED.load(Ordering::SeqCst);
                if signal <= 0 {
                    continue;
                }
                trimtest_core::proc::kill_all_groups();
                if let Some(cleanup) = CLEANUP.get() {
                    std::process::exit(cleanup());
                }
                // Die by the signal, as without a handler, so the caller can tell.
                // SAFETY: restoring the default action, unblocking in this thread and raising have no preconditions;
                // `set` is initialised before use.
                unsafe {
                    libc::signal(signal, libc::SIG_DFL);
                    let mut set: libc::sigset_t = std::mem::zeroed();
                    libc::sigemptyset(&mut set);
                    libc::sigaddset(&mut set, signal);
                    libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
                    libc::raise(signal);
                }
                std::process::exit(128 + signal);
            });
        });
    }

    /// For every command. A signal the caller ignores (`nohup`, a shell's background job) stays ignored.
    pub(crate) fn install() {
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            if !ignored(signal) {
                handle(signal);
            }
        }
        watch();
    }

    /// For a command that has something to put back: run `cleanup` after the runners are gone and exit with
    /// what it returns. SIGINT and SIGTERM are caught even if the caller ignores them.
    pub(crate) fn exit_through(cleanup: fn() -> i32) {
        let _ = CLEANUP.set(cleanup);
        handle(libc::SIGINT);
        handle(libc::SIGTERM);
        watch();
    }

    pub(crate) fn received() -> bool {
        RECEIVED.load(Ordering::SeqCst) > 0
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Runs again in a process of its own, which sends itself SIGTERM once it has decided to exit.
        #[test]
        fn a_signal_after_the_decision_to_exit_still_ends_the_process() {
            use std::os::unix::process::ExitStatusExt;
            if std::env::var_os("TRIMTEST_EXIT_RACE").is_some() {
                // SAFETY: SIG_DFL is a valid disposition; the caller of the tests may have ignored SIGTERM.
                unsafe { libc::signal(libc::SIGTERM, libc::SIG_DFL) };
                install();
                // SAFETY: raising a signal this process handles.
                crate::signals::exit_after(0, || unsafe {
                    libc::raise(libc::SIGTERM);
                });
            }
            let name = "signals::unix::tests::a_signal_after_the_decision_to_exit_still_ends_the_process";
            let status = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", name]).env("TRIMTEST_EXIT_RACE", "1").output().unwrap().status;
            assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
        }

        /// A handler on a second thread could be overtaken by the exit it has to stop. The cleanup runs on the
        /// watcher, so it can report that thread's mask, in a process of its own.
        #[test]
        fn the_watcher_never_receives_a_signal_to_end() {
            fn report() -> i32 {
                // SAFETY: a null new set only reads the current mask into `now`.
                unsafe {
                    let mut now: libc::sigset_t = std::mem::zeroed();
                    libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut now);
                    let all = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP].iter().all(|s| libc::sigismember(&now, *s) == 1);
                    if all {
                        42
                    } else {
                        43
                    }
                }
            }
            if std::env::var_os("TRIMTEST_WATCHER_MASK").is_some() {
                exit_through(report);
                // SAFETY: raising a signal this process handles.
                unsafe { libc::raise(libc::SIGTERM) };
                loop {
                    std::thread::park();
                }
            }
            let name = "signals::unix::tests::the_watcher_never_receives_a_signal_to_end";
            let status = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", name]).env("TRIMTEST_WATCHER_MASK", "1").output().unwrap().status;
            assert_eq!(status.code(), Some(42), "{status}");
        }

        /// The watcher acts on `received`: a command started after its sweep must already be refused.
        #[test]
        fn shutdown_begins_before_the_signal_is_published() {
            let received = AtomicI32::new(0);
            let mut published_first = true;
            assert!(publish(libc::SIGTERM, &received, || published_first = received.load(Ordering::SeqCst) != 0));
            assert!(!published_first);
            assert_eq!(received.load(Ordering::SeqCst), libc::SIGTERM);
        }
    }
}

/// How every command ends the process: with `code`, unless a signal has arrived. Then the watcher ends it, with
/// the exit status the signal promises.
pub(crate) fn exit(code: i32) -> ! {
    exit_after(code, || {})
}

/// [`exit`], with a step between deciding to exit and exiting, so a test can send a signal there.
fn exit_after(code: i32, between: impl FnOnce()) -> ! {
    let code = unless_interrupted(code, !claim_exit());
    between();
    std::process::exit(code)
}

/// `result`, unless a signal has arrived: then this thread waits for the watcher to end the process.
pub(crate) fn unless_interrupted<T>(result: T, interrupted: bool) -> T {
    if interrupted {
        loop {
            std::thread::park();
        }
    }
    result
}

#[cfg(unix)]
use unix::claim_exit;
#[cfg(unix)]
pub(crate) use unix::{exit_through, install, received};

#[cfg(not(unix))]
pub(crate) fn install() {}

#[cfg(not(unix))]
pub(crate) fn exit_through(_cleanup: fn() -> i32) {}

#[cfg(not(unix))]
pub(crate) fn received() -> bool {
    false
}

#[cfg(not(unix))]
fn claim_exit() -> bool {
    true
}

#[cfg(test)]
mod gate {
    use super::unless_interrupted;

    #[test]
    fn a_signal_leaves_the_exit_to_the_watcher() {
        assert_eq!(unless_interrupted(3, false), 3);
        let waiting = std::thread::spawn(|| unless_interrupted(0, true));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!waiting.is_finished());
    }
}

/// A command that ends the process itself would beat the watcher to it, and report success for a signal.
#[cfg(test)]
mod exit_paths {
    #[test]
    fn only_this_module_ends_the_process() {
        let needle = ["process", "::exit("].concat();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut dirs = vec![src];
        let mut found = Vec::new();
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.file_name().is_some_and(|n| n != "signals.rs") && std::fs::read_to_string(&path).unwrap().contains(&needle) {
                    found.push(path);
                }
            }
        }
        assert!(found.is_empty(), "use signals::exit instead: {found:?}");
    }
}
