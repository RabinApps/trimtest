//! Small programs with a known bug each. tests/planted.rs checks that trimfuzz finds every one of them.
use std::io::Read;

fn main() {
    // Not `args()`, which panics on bytes that are not UTF-8. trimfuzz found that here.
    let mut args = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    let which = args.next().unwrap_or_default();
    match which.as_str() {
        "clean" => clean(&stdin()),
        "panic" => percent(&stdin()),
        "overflow" => drop(depth(&stdin(), 0)),
        "crash" => crash(&stdin()),
        "slow" => slow(&stdin()),
        "memory" => memory(&stdin()),
        "parent" => parent(),
        "args" => level(&args.collect::<Vec<_>>()),
        "env" => variable(),
        "file" => file(&args.next().expect("a path")),
        "exit" => std::process::exit(if stdin().contains(&b'"') { 3 } else { 1 }),
        "network" => network(&stdin()),
        "leftover" => leftover(),
        "sleep" => std::thread::sleep(std::time::Duration::from_secs(120)),
        "state" => state(),
        _ => panic!("no such program"),
    }
}

fn stdin() -> Vec<u8> {
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data).expect("stdin");
    data
}

/// Handles everything, and is loud about it.
fn clean(data: &[u8]) {
    println!("{} bytes", data.len());
    if data.len() % 2 == 1 {
        eprintln!("error: an odd number of bytes. This is not a crash");
        std::process::exit(2);
    }
}

/// Cuts a string in the middle of a character, as `percent_decode` in trimtest once did.
fn percent(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    for (at, _) in text.match_indices('%') {
        if text.len() > at + 2 {
            println!("{}", &text[at + 1..at + 3]);
        }
    }
}

/// One call for each open bracket.
fn depth(data: &[u8], at: usize) -> usize {
    let room = std::hint::black_box([at as u8; 512]);
    match data.get(at) {
        Some(b'(') => depth(data, at + 1) + room[at % 512] as usize,
        _ => at,
    }
}

fn crash(data: &[u8]) {
    if data.windows(2).any(|w| w == b"\r\n") {
        std::process::abort();
    }
}

/// Work that grows with the square of the number of terms.
fn slow(data: &[u8]) {
    let terms = data.iter().filter(|b| **b == b'+').count() as u64;
    let mut sum = 0u64;
    for i in 0..terms * terms * 40 {
        sum = std::hint::black_box(sum.wrapping_add(i));
    }
    println!("{sum}");
}

/// Believes the size that the input claims.
fn memory(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let size = text.strip_prefix("size=").and_then(|n| n.trim().parse::<usize>().ok()).unwrap_or(0);
    let mut all = Vec::new();
    for _ in 0..size.min(1 << 32) >> 20 {
        all.push(std::hint::black_box(vec![1u8; 1 << 20]));
    }
    println!("{}", all.len());
    if all.len() > 1000 {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// Holds more than half of the memory it may use, and starts a program that shares it for a while.
fn parent() {
    let held = std::hint::black_box(vec![1u8; 250 << 20]);
    let mut child = std::process::Command::new(std::env::current_exe().expect("a path"));
    child.arg("clean").stdin(std::process::Stdio::null());
    #[cfg(unix)]
    // SAFETY: only sleeps between the fork and the start of the program.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut child, || {
            libc::usleep(300_000);
            Ok(())
        });
    }
    assert!(child.status().expect("a child").success());
    drop(held);
}

fn level(args: &[String]) {
    if let Some(i) = args.iter().position(|a| a == "--level") {
        println!("{}", args[i + 1]);
    }
}

fn variable() {
    let value = std::env::var_os("PLANTED").unwrap_or_default();
    assert!(!value.to_string_lossy().contains("${"), "cannot expand");
}

fn file(path: &str) {
    let data = std::fs::read(path).expect("the input file");
    assert!(!data.starts_with(b"\xef\xbb\xbf"), "byte order mark");
}

/// Fails when it can reach the network. The input is the port of a listener on this computer.
fn network(data: &[u8]) {
    let port = String::from_utf8_lossy(data).trim().parse::<u16>().unwrap_or(0);
    if port > 0 && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
        panic!("reached the network");
    }
}

#[allow(clippy::zombie_processes)] // On purpose.
/// Leaves a program running, and writes down which.
fn leftover() {
    let me = std::env::current_exe().expect("a path");
    let child = std::process::Command::new(me).arg("sleep").stdin(std::process::Stdio::null()).spawn().expect("a child");
    std::fs::write(std::env::var("PID_FILE").expect("PID_FILE"), child.id().to_string()).expect("a file");
}

/// Fails when an earlier run left something in its folder.
fn state() {
    assert!(!std::path::Path::new("marker").exists(), "not a new folder");
    std::fs::write("marker", "").expect("a file");
}
