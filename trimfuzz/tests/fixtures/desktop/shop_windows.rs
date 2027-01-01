//! A small shop made with plain Windows controls. Its argument says which bug it has. Built with `rustc` alone.
#![allow(non_snake_case, clippy::upper_case_acronyms)]
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

type Handle = *mut c_void;

#[repr(C)]
struct Class {
    style: u32,
    procedure: unsafe extern "system" fn(Handle, u32, usize, isize) -> isize,
    extra: [i32; 2],
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu: *const u16,
    name: *const u16,
}

#[repr(C)]
struct Message {
    window: Handle,
    message: u32,
    w: usize,
    l: isize,
    time: u32,
    point: [i32; 2],
    private: u32,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(class: *const Class) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Handle, menu: Handle, instance: Handle, data: *const c_void) -> Handle;
    fn DefWindowProcW(window: Handle, message: u32, w: usize, l: isize) -> isize;
    fn GetMessageW(message: *mut Message, window: Handle, from: u32, to: u32) -> i32;
    fn TranslateMessage(message: *const Message) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn PostQuitMessage(code: i32);
    fn MessageBoxW(window: Handle, text: *const u16, title: *const u16, kind: u32) -> i32;
    fn GetWindowTextLengthW(window: Handle) -> i32;
}

static CART: AtomicU32 = AtomicU32::new(0);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn bug() -> String {
    std::env::args().nth(1).unwrap_or_default()
}

fn pay() {
    if CART.load(Ordering::SeqCst) < 2 {
        return;
    }
    match bug().as_str() {
        "crash" => unsafe { null_mut::<u32>().write_volatile(1) },
        "error" => panic!("cannot pay"),
        "hang" => std::thread::sleep(std::time::Duration::from_secs(1000)),
        _ => {}
    }
}

unsafe extern "system" fn procedure(window: Handle, message: u32, w: usize, l: isize) -> isize {
    const COMMAND: u32 = 0x111;
    const DESTROY: u32 = 2;
    const CHANGED: usize = 0x300;
    match (message, w & 0xffff, w >> 16) {
        (COMMAND, 1, 0) => drop(CART.fetch_add(1, Ordering::SeqCst)),
        (COMMAND, 2, 0) => CART.store(0, Ordering::SeqCst),
        (COMMAND, 3, 0) => pay(),
        (COMMAND, 4, 0) => drop(MessageBoxW(window, wide("A shop").as_ptr(), wide("About").as_ptr(), 0)),
        (COMMAND, 5, CHANGED) if bug() == "text" && GetWindowTextLengthW(l as Handle) > 1000 => null_mut::<u32>().write_volatile(1),
        (DESTROY, ..) => PostQuitMessage(0),
        _ => return DefWindowProcW(window, message, w, l),
    }
    0
}

fn main() {
    const SHOWN: u32 = 0x1000_0000;
    const CHILD: u32 = 0x4000_0000 | SHOWN;
    const WINDOW: u32 = 0x00cf_0000 | SHOWN;
    let class = wide("Shop");
    unsafe {
        let window = Class { style: 0, procedure, extra: [0; 2], instance: null_mut(), icon: null_mut(), cursor: null_mut(), background: 6 as Handle, menu: null(), name: class.as_ptr() };
        assert_ne!(RegisterClassW(&window), 0);
        let window = CreateWindowExW(0, class.as_ptr(), wide("Shop").as_ptr(), WINDOW, 100, 100, 400, 300, null_mut(), null_mut(), null_mut(), null());
        assert!(!window.is_null());
        for (i, name) in ["Add", "Empty", "Pay", "About"].iter().enumerate() {
            CreateWindowExW(0, wide("BUTTON").as_ptr(), wide(name).as_ptr(), CHILD, 10, 10 + 40 * i as i32, 100, 30, window, (i + 1) as Handle, null_mut(), null());
        }
        // Scrolls sideways, or it would take no more than what fits.
        CreateWindowExW(0, wide("EDIT").as_ptr(), wide("").as_ptr(), CHILD | 0x80, 10, 180, 200, 30, window, 5 as Handle, null_mut(), null());
        let mut message: Message = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}
