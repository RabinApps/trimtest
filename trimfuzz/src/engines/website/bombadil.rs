//! Everything that knows about Bombadil: getting it, running it, and reading what it wrote. The rest of the engine sees
//! only a [`Walk`], so that another tool could take its place.
use crate::runner;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use trimtest_core::proc::{self, Group};

pub const VERSION: &str = "0.9.0";
const HOW_TO_INSTALL: &str = "Websites are fuzzed with Bombadil 0.9.0, which exists for Linux, and for macOS on Apple silicon. Download it from \
    https://github.com/antithesishq/bombadil/releases/tag/v0.9.0, name it `bombadil` and put it on the PATH";
const NO_BROWSER: &str = "found no Chromium or Chrome. Install one, for example with `npx playwright install chromium`, or set the variable CHROME to its path";
/// How long the browser may take to start and to show the first page.
const START: Duration = Duration::from_secs(45);
/// How long Bombadil may take to end when asked to.
const GRACE: Duration = Duration::from_secs(5);
const MEMORY_EVERY: Duration = Duration::from_millis(500);

/// The name of the release for this computer, and its BLAKE3 hash. The files on GitHub and in the npm package are the same.
fn release() -> Result<(&'static str, &'static str)> {
    Ok(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => ("x86_64-linux", "f23a7097a0ce494bb06805b58ba8d950b94390ff1ed8da14046cc82bf6dc30b2"),
        ("linux", "aarch64") => ("aarch64-linux", "038af2aed9a3227db507681fc730d91092a59232b2574931b1b2b4e6b030d8ea"),
        ("macos", "aarch64") => ("aarch64-darwin", "33cfd140a0ba21ceecbab3ab6c3514cf989904257f2cb721835cbc19edd4cd09"),
        _ => bail!("there is no Bombadil for this system. {HOW_TO_INSTALL}"),
    })
}

fn is_release(path: &Path, wanted: &str) -> bool {
    fs::read(path).is_ok_and(|bytes| blake3::hash(&bytes).to_hex().as_str() == wanted)
}

fn cached() -> Result<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| Some(home()?.join(".cache")));
    Ok(cache.context("neither HOME nor XDG_CACHE_HOME is set")?.join("trimfuzz").join(format!("bombadil-{VERSION}")))
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn on_path(names: &[&str]) -> Vec<PathBuf> {
    let folders: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    names.iter().flat_map(|n| folders.iter().map(move |f| f.join(n))).filter(|p| p.is_file()).collect()
}

/// The version that trimfuzz was tested with, and no other: its options and its files change between releases.
fn installed() -> Result<Option<PathBuf>> {
    let (_, wanted) = release()?;
    Ok(std::iter::once(cached()?).chain(on_path(&["bombadil"])).find(|p| is_release(p, wanted)))
}

/// Downloads Bombadil unless it is there. Runs nothing that does not have the expected hash.
pub fn install() -> Result<()> {
    if installed()?.is_some() {
        return Ok(());
    }
    let (name, wanted) = release()?;
    let to = cached()?;
    let folder = to.parent().expect("it is in a folder");
    fs::create_dir_all(folder).with_context(|| format!("cannot make {}", folder.display()))?;
    let part = tempfile::NamedTempFile::new_in(folder)?.into_temp_path();
    let url = format!("https://github.com/antithesishq/bombadil/releases/download/v{VERSION}/bombadil-{name}");
    eprintln!("downloading {url} to {}", to.display());
    let mut curl = Command::new("curl");
    curl.args(["--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--proto-redir", "=https", "--output"]).arg(&part).arg(&url);
    let out = proc::output_with_timeout(&mut curl, Duration::from_secs(300)).with_context(|| format!("cannot run curl. {HOW_TO_INSTALL}"))?;
    if !out.status.success() {
        bail!("cannot download Bombadil: {}. {HOW_TO_INSTALL}", String::from_utf8_lossy(&out.stderr).trim());
    }
    if !is_release(&part, wanted) {
        bail!("{url} is not the file that trimfuzz knows, so it was not used");
    }
    #[cfg(unix)]
    fs::set_permissions(&part, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    part.persist(&to)?;
    Ok(())
}

/// `CHROME`, then what is on the PATH, then what Playwright has installed, then where macOS keeps programs.
pub fn browser() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("CHROME") {
        return Ok(PathBuf::from(path));
    }
    let playwright =
        std::env::var_os("PLAYWRIGHT_BROWSERS_PATH").map(PathBuf::from).or_else(|| Some(home()?.join(if cfg!(target_os = "macos") { "Library/Caches/ms-playwright" } else { ".cache/ms-playwright" })));
    let mut versions: Vec<PathBuf> = playwright.and_then(|p| fs::read_dir(p).ok()).into_iter().flatten().flatten().map(|e| e.path()).collect();
    versions.sort();
    let inside =
        ["chrome-linux64/chrome", "chrome-linux/chrome", "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing", "chrome-mac/Chromium.app/Contents/MacOS/Chromium"];
    let from_playwright = versions.iter().rev().flat_map(|v| inside.iter().map(move |i| v.join(i)));
    let apps = ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Chromium.app/Contents/MacOS/Chromium"].map(PathBuf::from);
    let path = on_path(&["google-chrome-stable", "google-chrome", "chromium-browser", "chromium", "chrome"]);
    path.into_iter().chain(from_playwright).chain(apps).find(|p| p.is_file()).context(NO_BROWSER)
}

/// One action, as Bombadil writes it.
pub type Action = Value;

/// What one session in a new browser did and saw.
#[derive(Debug)]
pub struct Walk {
    pub steps: Vec<Step>,
    pub end: End,
    /// The action that no page followed. It is why the walk ended, unless that was its time.
    pub pending: Option<Action>,
    /// What Bombadil printed.
    pub log: String,
}

impl Walk {
    /// All that was done, in order.
    pub fn actions(&self) -> impl Iterator<Item = &Action> {
        self.steps.iter().filter_map(|s| s.action.as_ref()).chain(&self.pending)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Done,
    /// Nothing happened for as long as `timeout`.
    NoAnswer,
    OutOfMemory,
    PageCrashed,
    /// Bombadil itself failed, and says why.
    Failed(String),
    /// Someone asked us to stop.
    Stopped,
}

/// The page after an action.
#[derive(Debug, Clone)]
pub struct Step {
    /// Not there for the first page.
    pub action: Option<Action>,
    pub page: Page,
    /// Rules of the project that the page breaks.
    pub broken: Vec<String>,
}

/// What `spec.js` reads from a page.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub url: String,
    pub load: f64,
    /// The HTTP status of the page itself. 0 when it was not loaded over HTTP.
    pub status: u16,
    /// Since the last action.
    pub errors: Vec<PageError>,
    /// Those since the page was loaded that failed.
    pub requests: Vec<Request>,
    pub fail_text: Vec<usize>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PageError {
    /// A promise that nobody handled, and not an exception.
    pub rejection: bool,
    pub text: String,
    pub frames: Vec<Frame>,
}

/// Lines and columns start at 0.
#[derive(Debug, Clone, Deserialize)]
pub struct Frame {
    pub name: String,
    pub url: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    pub url: String,
    /// What asked for it, such as `script` or `fetch`.
    pub by: String,
    /// 0 when there was no answer that the page may see.
    pub status: u16,
    pub at: f64,
}

/// What a session should do.
pub enum Plan<'a> {
    /// Click and type at random, but leave out clicks on these elements.
    Explore {
        time: Duration,
        avoid: &'a [Value],
    },
    Replay {
        actions: &'a [Action],
        pace: Pace,
        time: Duration,
    },
}

/// How a replay treats a page that is not as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    /// Leaves out what is not there almost at once. For trying many times.
    Hurried,
    Normal,
    /// Also waits until an element has stopped moving before it clicks.
    Careful,
}

/// Settings that stay the same for all sessions of a target.
pub struct Browser<'a> {
    pub url: &'a str,
    /// The only hosts that the browser may reach.
    pub hosts: Vec<String>,
    pub cookies: Vec<String>,
    pub header: Option<String>,
    /// The `origins` of a storage-state file.
    pub storage: Value,
    pub rules: Option<PathBuf>,
    pub fail_text: &'a [String],
    pub avoid_text: &'a [String],
    pub timeout: Duration,
    pub memory: u64,
    pub actions_per_second: u32,
    pub stop: &'a AtomicBool,
}

impl Browser<'_> {
    pub fn walk(&self, plan: &Plan) -> Result<Walk> {
        let bombadil = installed()?.with_context(|| format!("Bombadil is missing. {HOW_TO_INSTALL}"))?;
        // Bombadil and Chromium keep their temporary files in it too, so nothing of them stays when they are killed.
        let folder = tempfile::Builder::new().prefix("trimfuzz-").tempdir()?;
        let at = |name: &str| folder.path().join(name);
        fs::write(at("spec.js"), self.spec(plan)?)?;
        self.write_launcher(&folder)?;
        let mut command = Command::new(&bombadil);
        command.args(["browser", "test", self.url, "./spec.js", "--headless", "--no-sandbox", "--no-screenshots", "--instrument-javascript", "", "--output-path", "trace"]);
        let time = match plan {
            Plan::Explore { time, .. } => *time,
            Plan::Replay { time, .. } => {
                command.arg("--exit-on-violation");
                *time
            }
        };
        command.arg("--time-limit").arg(format!("{}s", time.as_secs().max(1)));
        command.args(self.cookies.iter().map(|c| format!("--cookie={c}"))).args(self.header.iter().map(|h| format!("--header={h}")));
        let log = File::options().create(true).append(true).open(at("log"))?;
        command.current_dir(folder.path()).env("TMPDIR", folder.path()).env("CHROME", at("chrome")).env("NO_COLOR", "1");
        command.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
        let mut group = Group::spawn(&mut command).with_context(|| format!("cannot start {}", bombadil.display()))?;
        let cut = self.watch(&mut group, folder.path())?;
        drop(group);
        let log = String::from_utf8_lossy(&fs::read(at("log"))?).into_owned();
        let (steps, pending) = read_trace(&bombadil, folder.path())?;
        let end = cut.unwrap_or_else(|| match log.lines().rev().find_map(|l| l.strip_prefix("Error: ")) {
            Some(e) if e.contains("the page under test crashed") => End::PageCrashed,
            Some(e) => End::Failed(e.to_string()),
            None => End::Done,
        });
        Ok(Walk { steps, end, pending, log })
    }

    fn spec(&self, plan: &Plan) -> Result<String> {
        let (replay, pace, avoid) = match plan {
            Plan::Explore { avoid, .. } => (Value::Null, Pace::Normal, *avoid),
            Plan::Replay { actions, pace, .. } => (json!(actions), *pace, &[][..]),
        };
        // Bombadil makes about 60 steps in a second at most.
        let pause = if self.actions_per_second < 100 { 1000.0 / f64::from(self.actions_per_second) } else { 0.0 };
        let settings = json!({ "storage": self.storage, "failText": self.fail_text, "pause": pause, "replay": replay, "patience": if pace == Pace::Hurried { 300 } else { 1500 }, "careful": pace == Pace::Careful, "settle": 1000, "avoid": avoid, "avoidText": self.avoid_text });
        let rules = match &self.rules {
            Some(path) => format!("export * from {};\n", json!(path.to_str().context("the path of `rules` is not valid text")?)),
            None => String::new(),
        };
        Ok(format!("const SETTINGS = {settings};\n{rules}{}", include_str!("spec.js")))
    }

    /// Bombadil cannot pass options on to Chromium, but it starts any program that `CHROME` names.
    fn write_launcher(&self, folder: &TempDir) -> Result<()> {
        let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
        let rules = std::iter::once("MAP * ~NOTFOUND".to_string()).chain(self.hosts.iter().map(|h| format!("EXCLUDE {h}"))).collect::<Vec<_>>().join(", ");
        let browser = browser()?;
        // A proxy would look up the names itself, and so go around the rules.
        let text = format!(
            "#!/bin/sh\necho $$ > {}\nexec {} \"$@\" --no-proxy-server --host-resolver-rules={}\n",
            quoted(&folder.path().join("pid").to_string_lossy()),
            quoted(browser.to_str().context("the path of the browser is not valid text")?),
            quoted(&rules)
        );
        let path = folder.path().join("chrome");
        fs::write(&path, text)?;
        #[cfg(unix)]
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        Ok(())
    }

    /// Waits until Bombadil ends, and says why it was ended when it did not do so itself.
    fn watch(&self, group: &mut Group, folder: &Path) -> Result<Option<End>> {
        let (mut seen, mut since, mut memory_due) = (0, Instant::now(), Instant::now());
        let end = loop {
            if group.try_wait()?.is_some() {
                return Ok(None);
            }
            if self.stop.load(Ordering::SeqCst) {
                return Ok(Some(End::Stopped));
            }
            // It writes a line for every action.
            let size = fs::metadata(folder.join("log"))?.len();
            if size != seen {
                (seen, since) = (size, Instant::now());
            }
            if since.elapsed() >= if seen == 0 { self.timeout.max(START) } else { self.timeout } {
                break End::NoAnswer;
            }
            if Instant::now() >= memory_due {
                memory_due = Instant::now() + MEMORY_EVERY;
                let pid = fs::read_to_string(folder.join("pid")).ok().and_then(|p| p.trim().parse().ok());
                if pid.is_some_and(|p| runner::shared_memory_of(p) > self.memory) {
                    break End::OutOfMemory;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        // It then still writes its last action to the trace.
        #[cfg(unix)]
        // SAFETY: only sends a signal, to a process that has not been waited for yet.
        unsafe {
            libc::kill(group.id() as libc::pid_t, libc::SIGINT);
        }
        let asked = Instant::now();
        while group.try_wait()?.is_none() && asked.elapsed() < GRACE {
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(Some(end))
    }
}

/// The pages of a trace, and the action that no page followed.
fn read_trace(bombadil: &Path, folder: &Path) -> Result<(Vec<Step>, Option<Action>)> {
    #[derive(Deserialize)]
    struct Line {
        metadata: Option<State>,
        action: Option<Action>,
    }
    #[derive(Deserialize)]
    struct State {
        action: Option<Action>,
        snapshots: Vec<Snapshot>,
        violations: Vec<Violation>,
    }
    #[derive(Deserialize)]
    struct Snapshot {
        name: Option<String>,
        value: Value,
    }
    #[derive(Deserialize)]
    struct Violation {
        name: String,
    }
    let (mut steps, mut pending) = (Vec::new(), None);
    if !folder.join("trace").exists() {
        return Ok((steps, pending));
    }
    let states = folder.join("states");
    let mut command = Command::new(bombadil);
    command.args(["trace", "trace", "--json"]).current_dir(folder).stdin(Stdio::null()).stdout(File::create(&states)?).stderr(Stdio::null());
    // Its status does not matter: a trace that was cut off still has all pages before that.
    Group::spawn(&mut command)?.wait()?;
    for line in BufReader::new(File::open(states)?).lines() {
        let Ok(line) = serde_json::from_str::<Line>(&line?) else { continue };
        let Some(state) = line.metadata else {
            pending = line.action;
            continue;
        };
        let page = state.snapshots.into_iter().find(|s| s.name.as_deref() == Some("trimfuzz")).context("Bombadil's trace has no page in it")?;
        let broken = state.violations.into_iter().map(|v| v.name).filter(|n| n != "trimfuzzGoesOn").collect();
        steps.push(Step { action: state.action, page: serde_json::from_value(page.value)?, broken });
    }
    Ok((steps, pending))
}

/// Actions as they are kept in a file: one on each line.
pub fn to_lines(actions: &[Action]) -> Vec<u8> {
    actions.iter().map(|a| a.to_string() + "\n").collect::<String>().into_bytes()
}

pub fn from_lines(lines: &[u8]) -> Result<Vec<Action>> {
    String::from_utf8_lossy(lines).lines().map(|l| serde_json::from_str(l).with_context(|| format!("not an action: {l}"))).collect()
}

/// The name of an action and the element it is for, for people and for signatures.
pub fn describe(action: &Action) -> String {
    let Some((kind, details)) = action.as_object().and_then(|a| a.iter().next()) else {
        return action.as_str().unwrap_or("an action").to_lowercase();
    };
    match kind.as_str() {
        "TypeText" => return format!("type {}", details["text"]),
        "PressKey" => return format!("press key {}", details["code"]),
        _ => {}
    }
    let element = &details["fingerprint"];
    let part = |name: &str| element[name].as_str().filter(|t| !t.is_empty());
    let Some(tag) = part("tag") else { return kind.to_lowercase() };
    let name = part("test_id").or(part("id")).or(part("accessible_name")).or(part("text_content")).or(part("name_attr")).or(part("href")).unwrap_or("without a name");
    format!("{} on {tag} \"{}\"", kind.to_lowercase(), name.chars().take(60).collect::<String>())
}
