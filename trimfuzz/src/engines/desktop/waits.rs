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
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SendMessageTimeoutW, SMTO_BLOCK, WM_NULL};
    const ANSWER: Duration = Duration::from_secs(1);

    let mut windows = windows(process);
    // SAFETY: a window that is gone by now gives an error, and `WM_NULL` does nothing.
    unsafe {
        windows.retain(|w| IsWindowVisible(*w) != 0);
        let answers = |window: &HWND| SendMessageTimeoutW(*window, WM_NULL, 0, 0, SMTO_BLOCK, ANSWER.as_millis() as u32, std::ptr::null_mut()) != 0;
        !windows.is_empty() && windows.iter().all(answers)
    }
}

/// Whether Windows itself has noticed that a window of the process does not answer. After five seconds it hides such a window and shows
/// a picture of it, which belongs to another process. The app then looks as if it had no window any more.
#[cfg(windows)]
pub fn hidden_by_the_system(process: u32) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsHungAppWindow;
    // SAFETY: a window that is gone by now is not one that hangs.
    windows(process).into_iter().any(|w| unsafe { IsHungAppWindow(w) != 0 })
}

/// No other system does that.
#[cfg(not(windows))]
pub fn hidden_by_the_system(_process: u32) -> bool {
    false
}

/// Every window of a process, also those that cannot be seen.
#[cfg(windows)]
fn windows(process: u32) -> Vec<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId};

    struct Windows {
        process: u32,
        all: Vec<HWND>,
    }
    // SAFETY: called by `EnumWindows` below only, which passes on the address of a `Windows` that outlives the call.
    unsafe extern "system" fn add(window: HWND, windows: LPARAM) -> BOOL {
        let windows = &mut *(windows as *mut Windows);
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        if process == windows.process {
            windows.all.push(window);
        }
        1
    }
    let mut windows = Windows { process, all: Vec::new() };
    // SAFETY: `windows` outlives the call, and only `add` uses it.
    unsafe { EnumWindows(Some(add), &mut windows as *mut Windows as LPARAM) };
    windows.all
}

/// Not known on other systems.
#[cfg(not(any(target_os = "linux", windows)))]
pub fn waits(_process: u32) -> bool {
    false
}
