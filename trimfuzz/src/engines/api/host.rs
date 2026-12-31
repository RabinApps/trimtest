//! The server under test: started, given one request at a time, watched, and started again when it breaks.
use super::http::{exchange, Broken, Request, Response};
use super::secrets::{Secrets, Who};
use super::Api;
use crate::config::{Config, Limits};
use crate::oracle::{Failure, Kind};
use crate::service::{check_local, Address, Running};
use anyhow::{bail, Result};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// How often memory is measured.
const MEASURE_EVERY: Duration = Duration::from_millis(50);
/// How long a server that hung up may take to be there again, before it counts as ended.
const BACK_IN: Duration = Duration::from_millis(1500);
/// How long to wait for what the server writes about an error, which can come after its answer.
const LAST_WORDS: Duration = Duration::from_millis(500);
/// The same for a server that has written nothing about this many errors in a row.
const SILENT: (u32, Duration) = (3, Duration::from_millis(60));

pub struct Host<'a> {
    api: &'a Api,
    root: PathBuf,
    address: Address,
    limits: Limits,
    pub secrets: Secrets,
    stop: &'a AtomicBool,
    running: Option<Running>,
    /// How much of the server's output was seen.
    read: u64,
    /// Errors in a row about which it wrote nothing.
    silent: u32,
    measured: Instant,
    slot: Instant,
}

/// One request and what came of it. It never holds a secret.
#[derive(Debug, Clone)]
pub struct Seen {
    pub request: Request,
    pub answer: Answer,
    pub took: Duration,
    /// What the server wrote meanwhile, when something went wrong.
    pub said: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Got(Response),
    /// The connection was closed without an answer, and the server is still there.
    Nothing,
    Late,
    TooMuchMemory,
    /// The server is gone.
    Ended,
    /// It was already gone when this request came, so another one is to blame.
    WasGone,
}

impl<'a> Host<'a> {
    pub fn new(config: &Config, api: &'a Api, stop: &'a AtomicBool) -> Result<Host<'a>> {
        let address = check_local(&api.url, api.allow_remote)?;
        let secrets = Secrets::read(&api.user, &api.other_user)?;
        let limits = config.limits_with(api.limits.as_ref());
        Ok(Host { api, root: config.root.clone(), address, limits, secrets, stop, running: None, read: 0, silent: 0, measured: Instant::now(), slot: Instant::now() })
    }

    /// Whether we can start it, and so also start it again.
    pub fn is_ours(&self) -> bool {
        self.api.server.is_some()
    }

    /// Starts the server, or starts it again. Without a `server` in the config it must be there already.
    pub fn start(&mut self) -> Result<()> {
        self.running = None;
        let Some(service) = &self.api.server else {
            if !self.address.connects() {
                bail!(
                    "nothing answers at {}. Say in `server` how to start it. A server that you started yourself can be reached only with network access, because trimfuzz otherwise runs in a network of its own",
                    self.api.url
                );
            }
            return Ok(());
        };
        // The one that was just ended can take a moment to give up its port.
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.address.connects() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.running = Some(service.start(&self.root, &self.address, self.stop)?);
        self.read = 0;
        Ok(())
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs_f64(self.limits.timeout)
    }

    pub fn max_input(&self) -> usize {
        self.limits.max_input
    }

    /// Sends one request as one user. After an answer that is not [`Answer::Got`], the server may need a new start.
    pub fn send(&mut self, request: &Request, who: Who) -> Result<Seen> {
        self.wait_for_slot();
        self.read = self.running.as_ref().map_or(Ok(0), Running::written)?;
        let started = Instant::now();
        let signed = self.secrets.sign_in(request, who);
        let (host, port, deadline) = (self.address.host.clone(), self.address.port, started + self.timeout());
        let mut full = false;
        let result = exchange(&host, port, &signed, deadline, &mut || {
            full = full || self.uses_too_much();
            !full && !self.stopped()
        });
        let took = started.elapsed();
        let answer = match result {
            Ok(response) => Answer::Got(self.secrets.clean(response)),
            Err(Broken::Quit) if !full => bail!("stopped"),
            Err(Broken::Quit) => Answer::TooMuchMemory,
            Err(Broken::TimedOut) => Answer::Late,
            Err(Broken::Refused) => Answer::WasGone,
            Err(Broken::Closed) if self.is_gone()? => Answer::Ended,
            Err(Broken::Closed) => Answer::Nothing,
        };
        let went_wrong = !matches!(&answer, Answer::Got(r) if r.status < 500);
        let said = if went_wrong { self.last_words()? } else { String::new() };
        Ok(Seen { request: request.clone(), answer, took, said })
    }

    fn wait_for_slot(&mut self) {
        let now = Instant::now();
        std::thread::sleep(self.slot.saturating_duration_since(now));
        self.slot = self.slot.max(now) + Duration::from_secs_f64(1.0 / f64::from(self.limits.runs_per_second));
    }

    fn uses_too_much(&mut self) -> bool {
        if self.measured.elapsed() < MEASURE_EVERY {
            return false;
        }
        self.measured = Instant::now();
        self.running.as_ref().is_some_and(|r| r.memory() > self.limits.memory_mb.saturating_mul(1024 * 1024))
    }

    /// A program that starts the server can still be there when the server is not, so the port counts too.
    fn is_gone(&mut self) -> Result<bool> {
        let deadline = Instant::now() + BACK_IN;
        loop {
            // A process that just crashed takes a moment to end, and its port is still open until then.
            std::thread::sleep(Duration::from_millis(50));
            if self.running.as_mut().is_some_and(|r| !r.alive().unwrap_or(false)) {
                return Ok(true);
            }
            if self.address.connects() {
                return Ok(false);
            }
            if Instant::now() >= deadline || self.stopped() {
                return Ok(true);
            }
        }
    }

    /// What the server wrote since the last request was sent. Waits until it names a place, or nothing more comes.
    fn last_words(&mut self) -> Result<String> {
        let Some(running) = &self.running else { return Ok(String::new()) };
        let deadline = Instant::now() + if self.silent >= SILENT.0 { SILENT.1 } else { LAST_WORDS };
        let mut before = String::new();
        loop {
            let text = running.output_since(self.read)?;
            if (text == before && self.place(&text).is_some()) || Instant::now() >= deadline {
                let text = self.secrets.hide_all(&text);
                self.silent = if text.trim().is_empty() { self.silent + 1 } else { 0 };
                return Ok(text);
            }
            before = text;
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// Where in the project an error came from, by what the server wrote.
    fn place(&self, said: &str) -> Option<String> {
        let folder = self.api.server.as_ref()?.folder.as_ref().map_or_else(|| self.root.clone(), |f| self.root.join(f));
        place_in(said, &self.root, &folder)
    }

    /// The failure that this request shows by itself, whatever the spec says.
    pub fn judge(&self, operation: &str, seen: &Seen) -> Option<Failure> {
        let fail = |kind, signature| Some(Failure { kind, signature });
        // The same line of code is the same bug, whichever operation reaches it.
        let at = |otherwise: String| self.place(&seen.said).map_or(otherwise, |p| format!("error at {p}"));
        match &seen.answer {
            Answer::Got(r) if r.status >= 500 => fail(Kind::Server, at(format!("{operation} answered {}", r.status))),
            Answer::Got(_) | Answer::WasGone => None,
            Answer::Nothing => fail(Kind::Server, at(format!("{operation} got no answer, only a closed connection"))),
            Answer::Late => fail(Kind::Hang, format!("{operation} was not answered in time")),
            Answer::TooMuchMemory => fail(Kind::Memory, format!("the server used too much memory during {operation}")),
            Answer::Ended => fail(Kind::Crash, at(format!("the server ended during {operation}"))),
        }
    }
}

/// A file and a line, as tracebacks of most languages write them: `a.py", line 3`, `/x/a.js:3:9` or `src/a.rs:3:9`.
static PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"((?:\b[A-Za-z]:)?[^\s"'(){}:]+\.\w{1,5})(?:", line |:)(\d+)"#).expect("a valid pattern"));
static ERROR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)error|exception|panic|traceback|fatal").expect("a valid pattern"));

/// The first place in the project's own code that an error report names, or the last one for Python, which starts from the
/// other end. Code of a dependency does not count, because different bugs end up there.
fn place_in(said: &str, root: &Path, folder: &Path) -> Option<String> {
    let report = &said[ERROR.find(said)?.start()..];
    // The line with the error itself can begin with the place, as Go's and Rust's do.
    let line_start = said[..said.len() - report.len()].rfind('\n').map_or(0, |n| n + 1);
    let mut places = PLACE.captures_iter(&said[line_start..]).filter_map(|c| {
        let file = Path::new(c[1].strip_prefix("//").unwrap_or(&c[1]));
        let full = [folder, root].iter().map(|f| f.join(file)).find(|f| f.is_file())?;
        let inside = full.strip_prefix(root).ok()?;
        let ours = !inside.components().any(|c| ["node_modules", "site-packages", "vendor", ".venv", "venv"].iter().any(|d| c.as_os_str() == *d));
        ours.then(|| format!("{}:{}", inside.to_string_lossy().replace('\\', "/"), &c[2]))
    });
    if report.contains("Traceback (most recent call last)") {
        places.last()
    } else {
        places.next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_placed_in_the_projects_own_code() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["src/a.py", "src/b.js", "node_modules/x/c.js", "src/d.rs"] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let place = |said: &str| place_in(&said.replace("ROOT", dir.path().to_str().unwrap()), dir.path(), &dir.path().join("src"));
        let python = "Traceback (most recent call last):\n  File \"ROOT/src/a.py\", line 3, in f\n  File \"ROOT/src/a.py\", line 9, in g\n  File \"/usr/lib/python3/json.py\", line 5, in loads\nValueError: x\n";
        assert_eq!(place(python).unwrap(), "src/a.py:9");
        assert_eq!(place("TypeError: x\n    at f (ROOT/node_modules/x/c.js:1:2)\n    at g (file://ROOT/src/b.js:7:2)\n    at h (ROOT/src/b.js:8:2)").unwrap(), "src/b.js:7");
        assert_eq!(place("thread 'x' panicked at src/d.rs:4:5:\nboom").unwrap(), "src/d.rs:4");
        assert_eq!(place("d.rs:4: error: x").unwrap(), "src/d.rs:4", "relative to the server's folder");
        assert_eq!(place("listening, see src/d.rs:4"), None, "not an error");
        assert_eq!(place("error at other.rs:4"), None);
    }
}
