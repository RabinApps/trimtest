//! One function for each fuzz target, each with the bug that its comment names.
use std::sync::atomic::{AtomicU32, Ordering};

/// No bug.
pub fn clean(data: &[u8]) {
    if data.starts_with(b"ok") {
        std::hint::black_box(data.len());
    }
}

/// Two panics. The second can be found only by going on after the first. Their messages hold the input.
pub fn panics(data: &[u8]) {
    match data {
        [b'a', rest @ ..] if rest.contains(&b'!') => panic!("first {data:?}"),
        [b'b', rest @ ..] if rest.contains(&b'?') => panic!("second {data:?}"),
        _ => {}
    }
}

/// Reads after the end of a heap allocation.
pub fn bounds(data: &[u8]) {
    let copy = data.to_vec();
    if let [b'L', length, ..] = copy[..] {
        let mut sum = 0u32;
        for i in 0..usize::from(length) {
            // SAFETY: there is none, on purpose.
            sum += u32::from(unsafe { *copy.as_ptr().add(i) });
        }
        std::hint::black_box(sum);
    }
}

/// Goes as deep as the input says.
pub fn overflow(data: &[u8]) {
    if data.starts_with(b"((") {
        std::hint::black_box(deeper(u64::from(data[data.len() - 1]) * 1_000_000 + 10));
    }
}

fn deeper(n: u64) -> u64 {
    let frame = std::hint::black_box([n; 32]);
    if n == 0 {
        frame[0]
    } else {
        deeper(n - 1) + frame[3]
    }
}

/// Never ends.
pub fn hang(data: &[u8]) {
    while data.starts_with(b"zz") {
        std::hint::black_box(data);
    }
}

/// Takes ever more memory in small parts.
pub fn memory(data: &[u8]) {
    let mut kept = Vec::new();
    while data.starts_with(b"mm") {
        kept.push(vec![1u8; 100_000]);
    }
    std::hint::black_box(kept);
}

/// Fails on every input, also on the empty one that libFuzzer starts with.
pub fn always(data: &[u8]) {
    assert!(data.len() > usize::MAX - 1);
}

/// Ends without a panic.
pub fn aborts(data: &[u8]) {
    if data.starts_with(b"x!") {
        std::process::abort();
    }
}

/// Fails only after many other inputs, so that its input alone is fine.
pub fn state(_: &[u8]) {
    static RUNS: AtomicU32 = AtomicU32::new(0);
    assert!(RUNS.fetch_add(1, Ordering::SeqCst) < 1000);
}

/// Two panics that need words too long to guess.
pub fn seeded(data: &[u8]) {
    let hash = |d: &[u8]| d.iter().fold(7u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
    let found = hash(data);
    assert!(found != hash(b"needle-0123456789"), "one");
    assert!(found != hash(b"Needle-9876543210"), "two");
}

/// Writes its process id beside the fuzz crate, and then does nothing for a long time.
pub fn sleeps(_: &[u8]) {
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../pid"), format!("{}\n", std::process::id())).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1000));
}

/// Never ends, and does not hear the alarm that libFuzzer sets for this.
pub fn deaf(data: &[u8]) {
    extern "C" {
        fn alarm(seconds: u32) -> u32;
        fn signal(number: i32, handler: usize) -> usize;
    }
    const SIGALRM: i32 = 14;
    const IGNORE: usize = 1;
    if data.starts_with(b"zz") {
        // SAFETY: neither call takes a pointer: 1 is the value that means "ignore".
        unsafe {
            signal(SIGALRM, IGNORE);
            alarm(0);
        }
        hang(data);
    }
}
