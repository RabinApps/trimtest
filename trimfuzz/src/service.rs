//! Starts a project's own server, waits until it answers, and ends it with everything it started.
use crate::runner::{kill_rest, memory_of};
use crate::sandbox::argv_from;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use trimtest_core::proc::{self, Group};

/// How a config says to start a server.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub command: Vec<String>,
    /// The folder to start it in, relative to the config file. Not a copy, because a server needs what is installed there.
    pub folder: Option<PathBuf>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Seconds until it must answer.
    #[serde(default = "ready_in")]
    pub ready_in: u64,
}

fn ready_in() -> u64 {
    60
}

/// A server that answers. It ends when this is dropped.
pub struct Running {
    group: Group,
    output: tempfile::NamedTempFile,
}

impl Service {
    pub fn check(&self) -> Result<()> {
        if self.command.is_empty() {
            bail!("the server's `command` is empty");
        }
        Ok(())
    }

    /// Starts it and waits until something accepts connections at `address`.
    pub fn start(&self, root: &std::path::Path, address: &Address, stop: &AtomicBool) -> Result<Running> {
        if address.connects() {
            bail!("something else already answers at {}:{}. Stop it first, or its answers would be taken for this server's", address.host, address.port);
        }
        let folder = self.folder.as_ref().map_or_else(|| root.to_path_buf(), |f| root.join(f));
        let output = tempfile::NamedTempFile::new()?;
        // Appending, so that its two streams do not write over each other.
        let writer = std::fs::File::options().append(true).open(output.path())?;
        let mut command = proc::command(&argv_from(root, &self.command), &folder);
        command.envs(&self.env).stdin(Stdio::null()).stdout(writer.try_clone()?).stderr(writer);
        let group = Group::spawn(&mut command).with_context(|| format!("cannot start `{}`", self.command[0]))?;
        let mut running = Running { group, output };
        let deadline = Instant::now() + Duration::from_secs(self.ready_in);
        loop {
            if !running.alive()? {
                bail!("the server ended before it answered:\n{}", running.output()?);
            }
            if address.connects() {
                return Ok(running);
            }
            if stop.load(Ordering::SeqCst) {
                bail!("stopped");
            }
            if Instant::now() >= deadline {
                bail!("the server did not answer at {}:{} within {} s:\n{}", address.host, address.port, self.ready_in, running.output()?);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Running {
    pub fn alive(&mut self) -> Result<bool> {
        let ended = self.group.try_wait()?.is_some();
        if ended {
            // What it started can still hold the port.
            kill_rest(self.group.id());
        }
        Ok(!ended)
    }

    /// Memory in use, in bytes, by it and all it started.
    pub fn memory(&self) -> u64 {
        memory_of(self.group.id())
    }

    /// How many bytes it has written so far.
    pub fn written(&self) -> Result<u64> {
        Ok(self.output.as_file().metadata()?.len())
    }

    /// What it wrote after its first `from` bytes, up to a limit.
    pub fn output_since(&self, from: u64) -> Result<String> {
        const MOST: u64 = 64 * 1024;
        let mut file = std::fs::File::open(self.output.path())?;
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(MOST).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn id(&self) -> u32 {
        self.group.id()
    }

    /// The end of what it has written so far.
    pub fn output(&self) -> Result<String> {
        const KEEP: usize = 4000;
        let all = std::fs::read(self.output.path())?;
        Ok(String::from_utf8_lossy(&all[all.len().saturating_sub(KEEP)..]).trim().to_string())
    }
}

/// Where a server listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub host: String,
    pub port: u16,
}

impl Address {
    /// The host and port of an http(s) URL.
    pub fn of(url: &str) -> Result<Address> {
        let (rest, usual) = match url.split_once("://") {
            Some(("http", rest)) => (rest, 80),
            Some(("https", rest)) => (rest, 443),
            _ => bail!("{url:?} must start with http:// or https://"),
        };
        let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
        if authority.contains('@') {
            bail!("{url:?} must not hold a user name");
        }
        let (host, port) = match authority.rsplit_once(':') {
            // The colons of an IPv6 address are inside its brackets.
            Some((host, port)) if !port.contains(']') => (host, port.parse().with_context(|| format!("the port in {url:?}"))?),
            _ => (authority, usual),
        };
        let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
        if host.is_empty() {
            bail!("{url:?} has no host");
        }
        Ok(Address { host, port })
    }

    /// Whether it is this computer. Decided by the name alone, because a name server could say anything.
    pub fn is_local(&self) -> bool {
        self.host == "localhost" || self.host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }

    pub fn connects(&self) -> bool {
        let addresses = (self.host.as_str(), self.port).to_socket_addrs().into_iter().flatten();
        addresses.into_iter().any(|a| TcpStream::connect_timeout(&a, Duration::from_millis(500)).is_ok())
    }
}

/// Refuses a URL of another computer, unless the config says that it may be fuzzed.
pub fn check_local(url: &str, allow_remote: bool) -> Result<Address> {
    let address = Address::of(url)?;
    if !address.is_local() && !allow_remote {
        bail!("{} is another computer. Set `allow_remote = true` only if you own it or may test it", address.host);
    }
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computer_is_local() {
        for (url, host, port) in [("http://localhost:3000/a", "localhost", 3000), ("https://127.0.0.1", "127.0.0.1", 443), ("http://[::1]:8/?a=:9", "::1", 8), ("http://LOCALHOST", "localhost", 80)] {
            assert_eq!(check_local(url, false).unwrap(), Address { host: host.into(), port }, "{url}");
        }
        for url in ["http://example.com", "http://localhost.example.com", "http://127.0.0.1.example.com:80", "http://10.0.0.1", "http://0.0.0.0", "http://localhost@example.com"] {
            assert!(check_local(url, false).is_err(), "{url}");
        }
        assert!(check_local("http://example.com", true).is_ok());
        for url in ["localhost:3000", "file:///etc", "http://", "http://a:b"] {
            assert!(Address::of(url).is_err(), "{url}");
        }
    }

    #[test]
    fn a_server_that_ends_at_once_says_why() {
        // A port that nothing listens on: it was free a moment ago.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let service = Service { command: vec!["cargo".into(), "no-such-command".into()], folder: None, env: BTreeMap::new(), ready_in: 30 };
        let e = service.start(std::path::Path::new("."), &Address { host: "127.0.0.1".into(), port }, &AtomicBool::new(false)).err().unwrap();
        assert!(e.to_string().contains("no-such-command"), "{e}");
    }
}
