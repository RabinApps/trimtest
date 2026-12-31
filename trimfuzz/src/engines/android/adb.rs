//! Runs `adb`, and keeps its server within reach after trimfuzz has cut itself off the network.
//!
//! `adb` is only a client. It talks to a server on this computer, usually at port 5037 of loopback, and that server talks
//! to the devices (<https://developer.android.com/tools/adb>). After the cut, trimfuzz has a loopback of its own, on which
//! no server listens: a client would start a second server there, which sees no device. A unix socket is a file, and the
//! cut does not touch files. adb can use one, with `ADB_SERVER_SOCKET=localfilesystem:<path>` (AOSP
//! `adb/socket_spec.cpp`). So a small process from before the cut, [`Bridge`], passes the connections on. A second server
//! that listens on such a socket itself would not do: it would compete with the first one for the devices.
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use trimtest_core::proc::{self, Group};

/// The version that the bridge was tried with, without a device.
const TRIED: &str = "36.0.0";
const COMMAND: Duration = Duration::from_secs(60);
/// More than any report of monkey or part of a log that we ask for.
const MAX_OUTPUT: u64 = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct Adb {
    program: String,
    #[cfg(target_os = "linux")]
    bridge: Bridge,
}

/// What a command wrote, whether it worked or not.
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The end of what it wrote, for an error message.
    pub fn end(&self) -> String {
        let all = format!("{}\n{}", self.stdout.trim(), self.stderr.trim());
        let lines: Vec<&str> = all.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(8)..].join("\n")
    }
}

/// A command that runs, writing to files: reading pipes needs threads, and there may be none when the network is cut off.
pub struct Running {
    group: Group,
    stdout: tempfile::NamedTempFile,
    stderr: tempfile::NamedTempFile,
}

impl Running {
    /// Whether it has ended, and well.
    pub fn ended(&mut self) -> Result<Option<bool>> {
        Ok(self.group.try_wait()?.map(|s| s.success()))
    }

    pub fn kill_if_running(&mut self) -> Result<()> {
        if self.ended()?.is_none() {
            self.group.kill_tree();
        }
        Ok(())
    }

    pub fn output(&self, ok: bool) -> Result<Output> {
        let read = |f: &tempfile::NamedTempFile| -> Result<String> {
            let mut bytes = Vec::new();
            File::open(f.path())?.take(MAX_OUTPUT).read_to_end(&mut bytes)?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        };
        Ok(Output { ok, stdout: read(&self.stdout)?, stderr: read(&self.stderr)? })
    }
}

impl Adb {
    /// Finds adb and makes sure that its server runs. To be called while there is still a network.
    pub fn start() -> Result<Adb> {
        let program = find()?;
        #[cfg(target_os = "linux")]
        {
            let port = server_port()?;
            // One that ran before belongs to someone else, and stays.
            let ours = !crate::service::Address { host: "127.0.0.1".into(), port }.connects();
            let started = wait(spawn(&program, &["start-server".into()], None)?, COMMAND)?;
            // Before looking at the result, so that a server which did start is ended in any case.
            let bridge = Bridge::start(port, ours.then(|| program.clone()))?;
            if !started.ok {
                bail!("`{program} start-server` failed:\n{}", started.end());
            }
            Ok(Adb { program, bridge })
        }
        #[cfg(not(target_os = "linux"))]
        {
            // trimfuzz cannot cut off the network here, so the usual server stays within reach.
            let started = wait(spawn(&program, &["start-server".into()], None)?, COMMAND)?;
            if !started.ok {
                bail!("`{program} start-server` failed:\n{}", started.end());
            }
            Ok(Adb { program })
        }
    }

    pub fn spawn(&self, args: &[&str]) -> Result<Running> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        #[cfg(target_os = "linux")]
        let socket = Some(self.bridge.address());
        #[cfg(not(target_os = "linux"))]
        let socket = None;
        spawn(&self.program, &args, socket)
    }

    pub fn run(&self, args: &[&str], timeout: Duration) -> Result<Output> {
        wait(self.spawn(args)?, timeout).with_context(|| format!("`adb {}`", args.join(" ")))
    }
}

fn spawn(program: &str, args: &[String], socket: Option<String>) -> Result<Running> {
    let (stdout, stderr) = (tempfile::NamedTempFile::new()?, tempfile::NamedTempFile::new()?);
    let argv: Vec<String> = std::iter::once(program.to_string()).chain(args.iter().cloned()).collect();
    let mut command = proc::command(&argv, Path::new("."));
    command.stdin(Stdio::null()).stdout(stdout.reopen()?).stderr(stderr.reopen()?);
    if let Some(socket) = socket {
        command.env("ADB_SERVER_SOCKET", socket);
    }
    let group = Group::spawn(&mut command).with_context(|| format!("cannot start `{program}`"))?;
    Ok(Running { group, stdout, stderr })
}

fn wait(mut running: Running, timeout: Duration) -> Result<Output> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(ok) = running.ended()? {
            return running.output(ok);
        }
        if Instant::now() >= deadline {
            running.kill_if_running()?;
            bail!("adb did not answer within {} s:\n{}", timeout.as_secs(), running.output(false)?.end());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// In the Android SDK that the environment names, or on the PATH.
fn find() -> Result<String> {
    let name = format!("adb{}", std::env::consts::EXE_SUFFIX);
    let sdk = ["ANDROID_HOME", "ANDROID_SDK_ROOT"].iter().filter_map(std::env::var_os).map(|sdk| PathBuf::from(sdk).join("platform-tools").join(&name));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::split_paths(&path).map(|folder| folder.join(&name));
    match sdk.chain(path).find(|p| p.is_file()) {
        Some(p) => Ok(std::path::absolute(p)?.to_string_lossy().into_owned()),
        None => bail!(
            "`adb` is not installed. It is part of the Android SDK Platform Tools: https://developer.android.com/tools/releases/platform-tools. \
             Set ANDROID_HOME to the SDK, or put `adb` on the PATH. trimfuzz was tried with {TRIED}"
        ),
    }
}

/// Where the server listens, from the variables that adb itself reads (AOSP `adb/client/commandline.cpp`).
#[cfg(target_os = "linux")]
fn server_port() -> Result<u16> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    port_of(var("ADB_SERVER_SOCKET").as_deref(), var("ANDROID_ADB_SERVER_ADDRESS").as_deref(), var("ANDROID_ADB_SERVER_PORT").as_deref())
}

#[cfg(target_os = "linux")]
fn port_of(socket: Option<&str>, address: Option<&str>, port: Option<&str>) -> Result<u16> {
    let (host, port) = match socket {
        Some(spec) => {
            let rest = spec.strip_prefix("tcp:").with_context(|| format!("trimfuzz cannot use ADB_SERVER_SOCKET={spec}, only `tcp:<port>`"))?;
            rest.rsplit_once(':').unwrap_or(("localhost", rest))
        }
        None => (address.unwrap_or("localhost"), port.unwrap_or("5037")),
    };
    if !["localhost", "127.0.0.1"].contains(&host) {
        bail!("the adb server is on another computer, {host}. trimfuzz uses only devices of this one");
    }
    port.parse().with_context(|| format!("the port of the adb server, {port:?}"))
}

/// A process from before the cut that passes connections from a unix socket to the adb server. It ends with trimfuzz,
/// however that ends.
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct Bridge {
    folder: tempfile::TempDir,
    process: libc::pid_t,
    /// The process ends when this is written to or closed.
    end: std::io::PipeWriter,
}

#[cfg(target_os = "linux")]
impl Bridge {
    /// `ours` is the adb program when trimfuzz started the server, and so has to end it.
    fn start(port: u16, ours: Option<String>) -> Result<Bridge> {
        // Only we can open what is in it.
        let folder = tempfile::Builder::new().prefix("trimfuzz-adb-").tempdir().context("cannot make a temporary folder")?;
        let listener = std::os::unix::net::UnixListener::bind(folder.path().join("s")).context("cannot listen for adb")?;
        let (ended, end) = std::io::pipe()?;
        // SAFETY: trimfuzz has a single thread until the network is cut off, so the copy is a complete program.
        match unsafe { libc::fork() } {
            -1 => Err(std::io::Error::last_os_error()).context("cannot start the process that reaches the adb server"),
            0 => {
                drop(end);
                bridge(listener, ended, port, ours);
                // SAFETY: ends this process without running what its parent is going to run.
                unsafe { libc::_exit(0) }
            }
            process => Ok(Bridge { folder, process, end }),
        }
    }

    fn address(&self) -> String {
        format!("localfilesystem:{}", self.folder.path().join("s").display())
    }
}

#[cfg(target_os = "linux")]
impl Drop for Bridge {
    fn drop(&mut self) {
        use std::io::Write;
        // Not by closing it: the bridge of another target may hold a copy.
        let _ = self.end.write_all(b".");
        // SAFETY: waits for our own child.
        unsafe {
            libc::waitpid(self.process, std::ptr::null_mut(), 0);
        }
    }
}

/// What the process does. Nothing in it may panic or print.
#[cfg(target_os = "linux")]
fn bridge(listener: std::os::unix::net::UnixListener, mut ended: std::io::PipeReader, port: u16, ours: Option<String>) {
    use std::os::fd::AsRawFd;
    // SAFETY: `null` outlives the calls. A session of its own keeps Ctrl-C away: monkey can be stopped only while this
    // process runs. Without our output, whoever reads it does not wait for this process.
    unsafe {
        libc::setsid();
        if let Ok(null) = File::options().read(true).write(true).open("/dev/null") {
            (0..3).for_each(|fd| {
                libc::dup2(null.as_raw_fd(), fd);
            });
        }
    }
    std::thread::spawn(move || {
        while let Ok((client, _)) = listener.accept() {
            std::thread::spawn(move || pass_on(client, port));
        }
    });
    let _ = ended.read(&mut [0]);
    if let Some(program) = ours {
        let _ = spawn(&program, &["kill-server".into()], None).and_then(|r| wait(r, Duration::from_secs(10)));
    }
}

#[cfg(target_os = "linux")]
fn pass_on(client: std::os::unix::net::UnixStream, port: u16) -> Option<()> {
    use std::net::{Shutdown, TcpStream};
    let server = TcpStream::connect(("127.0.0.1", port)).ok()?;
    // adb does the same for its own connections: most messages are small, and each waits for an answer.
    server.set_nodelay(true).ok()?;
    let (mut from_client, mut to_server) = (client.try_clone().ok()?, server.try_clone().ok()?);
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut from_client, &mut to_server);
        let _ = to_server.shutdown(Shutdown::Write);
    });
    let (mut from_server, mut to_client) = (server, client);
    let _ = std::io::copy(&mut from_server, &mut to_client);
    let _ = to_client.shutdown(Shutdown::Both);
    // The client may have ended while the server would go on.
    let _ = from_server.shutdown(Shutdown::Both);
    Some(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_server_is_where_adb_looks_for_it_and_on_this_computer() {
        assert_eq!(port_of(None, None, None).unwrap(), 5037);
        assert_eq!(port_of(None, None, Some("5038")).unwrap(), 5038);
        assert_eq!(port_of(Some("tcp:5039"), None, Some("5038")).unwrap(), 5039);
        assert_eq!(port_of(Some("tcp:localhost:5039"), None, None).unwrap(), 5039);
        for (socket, address) in [(Some("tcp:10.0.0.5:5037"), None), (None, Some("10.0.0.5")), (Some("vsock:3:5037"), None), (Some("tcp:x"), None)] {
            assert!(port_of(socket, address, None).is_err(), "{socket:?} {address:?}");
        }
    }
}
