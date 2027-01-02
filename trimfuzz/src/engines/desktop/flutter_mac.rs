//! Makes a Flutter app on a Mac say what it shows.
//!
//! It does so only once `AXEnhancedUserInterface` is set on it, as VoiceOver does (`onAccessibilityStatusChanged` in
//! `FlutterEngine.mm`). xa11y leaves that to others on purpose, because it changes how other apps behave.
use std::ffi::{c_char, c_void, CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const UTF_8: u32 = 0x0800_0100;
/// How long the app gets to draw the frames with which its description comes. Until then only the buttons of the window are
/// there, and the first step would close it.
const DESCRIBED: Duration = Duration::from_millis(500);

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: *const c_void;
    fn CFStringCreateWithCString(allocator: *const c_void, text: *const c_char, encoding: u32) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(process: i32) -> *const c_void;
    fn AXUIElementSetAttributeValue(element: *const c_void, attribute: *const c_void, value: *const c_void) -> i32;
}

/// Does nothing when the app of this process is not made with Flutter. Whether it worked shows when the app is looked at.
pub fn describe(process: u32) {
    let Ok(process) = i32::try_from(process) else { return };
    if !program(process).is_some_and(|p| is_flutter(&p)) {
        return;
    }
    // SAFETY: both functions that create something may give null, which is checked before it is used, and each object is
    // released once.
    unsafe {
        let attribute = CFStringCreateWithCString(std::ptr::null(), c"AXEnhancedUserInterface".as_ptr(), UTF_8);
        let app = AXUIElementCreateApplication(process);
        if !attribute.is_null() && !app.is_null() {
            AXUIElementSetAttributeValue(app, attribute, kCFBooleanTrue);
        }
        [attribute, app].into_iter().filter(|o| !o.is_null()).for_each(|o| CFRelease(o));
    }
    std::thread::sleep(DESCRIBED);
}

fn program(process: i32) -> Option<PathBuf> {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: it writes no more than the size that it is given.
    let length = unsafe { libc::proc_pidpath(process, path.as_mut_ptr().cast(), path.len() as u32) };
    let text = CStr::from_bytes_until_nul(&path).ok().filter(|_| length > 0)?;
    Some(Path::new(OsStr::from_bytes(text.to_bytes())).to_path_buf())
}

/// Whether the app around this program, in `Contents/MacOS`, has Flutter in it.
fn is_flutter(program: &Path) -> bool {
    program.ancestors().nth(2).is_some_and(|contents| contents.join("Frameworks/FlutterMacOS.framework").exists())
}
