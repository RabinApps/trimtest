//! Whether an app that does not say what it shows is stuck, or only waits for a click.
#[cfg(any(target_os = "linux", windows))]
use std::time::Duration;

/// Whether a process waits for something to happen, such as a click, as an app does that is not stuck. Linux says in which
/// of its functions a process sleeps, and all that wait for events have "poll" in their name.
#[cfg(target_os = "linux")]
pub fn waits(process: u32) -> bool {
    // An app that works in a loop can look at its events in between, and is not stuck either.
    (0..5).any(|_| {
        std::thread::sleep(Duration::from_millis(40));
        std::fs::read_to_string(format!("/proc/{process}/wchan")).is_ok_and(|w| w.contains("poll"))
    })
}

/// The same on Windows: whether every window of the process still takes messages. WinForms, for example, answers nobody who
/// asks what it shows while a message box is open that a button opened.
#[cfg(windows)]
pub fn waits(process: u32) -> bool {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible, SendMessageTimeoutW, SMTO_BLOCK, WM_NULL};
    const ANSWER: Duration = Duration::from_secs(1);

    struct Windows {
        process: u32,
        all: Vec<HWND>,
    }
    // SAFETY: called by `EnumWindows` below only, which passes on the address of a `Windows` that outlives the call.
    unsafe extern "system" fn add(window: HWND, windows: LPARAM) -> BOOL {
        let windows = &mut *(windows as *mut Windows);
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        if process == windows.process && IsWindowVisible(window) != 0 {
            windows.all.push(window);
        }
        1
    }
    let mut windows = Windows { process, all: Vec::new() };
    // SAFETY: a window that is gone by now gives an error, and `WM_NULL` does nothing.
    unsafe {
        EnumWindows(Some(add), &mut windows as *mut Windows as LPARAM);
        let answers = |window: &HWND| SendMessageTimeoutW(*window, WM_NULL, 0, 0, SMTO_BLOCK, ANSWER.as_millis() as u32, std::ptr::null_mut()) != 0;
        !windows.all.is_empty() && windows.all.iter().all(answers)
    }
}

/// Not known on other systems.
#[cfg(not(any(target_os = "linux", windows)))]
pub fn waits(_process: u32) -> bool {
    false
}
