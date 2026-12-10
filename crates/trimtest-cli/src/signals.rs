//! SIGINT, SIGTERM and SIGHUP sent to `trimtest` alone must not leave the runners it started alive: kill
//! their trees, then end. Elsewhere than Unix this does nothing.

#[cfg(unix)]
mod unix {
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Once, OnceLock};

    static RECEIVED: AtomicI32 = AtomicI32::new(0);
    static CLEANUP: OnceLock<fn() -> i32> = OnceLock::new();

    extern "C" fn on_signal(signal: libc::c_int) {
        publish(signal, &RECEIVED, trimtest_core::proc::begin_shutdown);
    }

    fn publish(signal: libc::c_int, received: &AtomicI32, begin_shutdown: impl FnOnce()) {
        // This order: the handler may run on any thread, and be overtaken by the watcher between the two.
        begin_shutdown();
        received.store(signal, Ordering::SeqCst);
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
            std::thread::spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let signal = RECEIVED.load(Ordering::SeqCst);
                if signal == 0 {
                    continue;
                }
                trimtest_core::proc::kill_all_groups();
                if let Some(cleanup) = CLEANUP.get() {
                    std::process::exit(cleanup());
                }
                // Die by the signal, as without a handler, so the caller can tell.
                // SAFETY: restoring the default action and raising have no preconditions.
                unsafe {
                    libc::signal(signal, libc::SIG_DFL);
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
        RECEIVED.load(Ordering::SeqCst) != 0
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The watcher acts on `received`: a command started after its sweep must already be refused.
        #[test]
        fn shutdown_begins_before_the_signal_is_published() {
            let received = AtomicI32::new(0);
            let mut published_first = true;
            publish(libc::SIGTERM, &received, || published_first = received.load(Ordering::SeqCst) != 0);
            assert!(!published_first);
            assert_eq!(received.load(Ordering::SeqCst), libc::SIGTERM);
        }
    }
}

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
