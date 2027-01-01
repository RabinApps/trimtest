//! Keeps the programs we run off the network, so that a fuzz run cannot send mail, spend money or bother a stranger.
use anyhow::{bail, Result};

/// Moves this process, and so everything it starts, into a network of its own that has only loopback. Call it before any
/// thread starts: Linux moves only a process that has a single thread.
#[cfg(target_os = "linux")]
pub fn cut_off() -> Result<()> {
    use anyhow::Context;
    wait_for_threads();
    // Ubuntu, for one, lets anyone make a network namespace and then refuses every step after it.
    closed_network().context(format!("this system does not let trimfuzz block the network. {HOW_TO_ALLOW}"))
}

/// Waits for threads that are just ending. One that has given its result, and even one that was joined, can still count for
/// a moment, and Linux then refuses with "Invalid argument".
#[cfg(target_os = "linux")]
fn wait_for_threads() {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::fs::read_dir("/proc/self/task").is_ok_and(|t| t.count() > 1) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[cfg(target_os = "linux")]
fn closed_network() -> Result<()> {
    use std::io::Error;
    // SAFETY: these calls take no pointers, or pointers to `request`, which outlives them.
    unsafe {
        let (uid, gid) = (libc::getuid(), libc::getgid());
        if libc::unshare(libc::CLONE_NEWNET) != 0 {
            // Without root, a user namespace is what gives the right to make a network namespace.
            if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET) != 0 {
                bail!("{}", Error::last_os_error());
            }
            // Keep our own user, or files we own would look like someone else's.
            std::fs::write("/proc/self/setgroups", "deny")?;
            std::fs::write("/proc/self/uid_map", format!("{uid} {uid} 1"))?;
            std::fs::write("/proc/self/gid_map", format!("{gid} {gid} 1"))?;
        }
        let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        let mut request: libc::ifreq = std::mem::zeroed();
        for (to, from) in request.ifr_name.iter_mut().zip(b"lo") {
            *to = *from as libc::c_char;
        }
        request.ifr_ifru.ifru_flags = (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
        let up = socket >= 0 && libc::ioctl(socket, libc::SIOCSIFFLAGS as _, &request) == 0;
        let error = Error::last_os_error();
        if socket >= 0 {
            libc::close(socket);
        }
        if !up {
            bail!("cannot switch on loopback: {error}");
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn cut_off() -> Result<()> {
    bail!("trimfuzz can block the network only on Linux so far. {HOW_TO_ALLOW}")
}

const HOW_TO_ALLOW: &str = "If the programs in the config are safe to run with network access, pass --allow-network";
