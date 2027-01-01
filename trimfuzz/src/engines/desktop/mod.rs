//! Fuzzes a desktop app by pressing and filling in what it shows, as a screen reader would. Experimental: see README.md.
//!
//! The input is the list of steps, so a failure can be replayed and shortened. Every session starts the app again, in a
//! home folder of its own.
use super::app_errors::{dart_errors, electron_errors, Seen};
use super::tool::{Output, Running};
use super::{Engine, Found, Options, Replayed, Summary};
use crate::config::Config;
use crate::minimize::minimize;
use crate::oracle::{sanitizer, uncaught_while_running, Failure, Kind, Oracle};
use crate::rng::Rng;
use crate::runner::{tree_of, uses_more_than, End, Run, MEMORY_EVERY};
use crate::sandbox::{argv_from, Base};
use crate::store::{id_of, Entry, Saved, Store};
use anyhow::{bail, Context, Result};
use pages::Pages;
use regex::Regex;
use screen::{act, Handle, Look, Screen};
use serde::Deserialize;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use step::{choose, from_lines, to_lines, Element, Step};
use trimtest_core::proc;
use waits::{hidden_by_the_system, waits};
use webkit::Webkit;

pub mod discover;
#[cfg(all(target_os = "linux", feature = "desktop"))]
mod flutter;
#[cfg(all(target_os = "macos", feature = "desktop"))]
mod flutter_mac;
mod pages;
#[cfg_attr(not(feature = "desktop"), path = "no_screen.rs")]
mod screen;
mod socket;
mod step;
mod waits;
mod webkit;

/// Sessions in a row that may end without a step before trimfuzz gives up.
const USELESS: u32 = 3;
/// How often a saved failure is tried again before `replay` says that it is gone.
const TRIES: u32 = 3;
/// How long a page that answers again may take for all it still owes.
const RECOVERY: Duration = Duration::from_secs(1);
/// How much of what the app wrote is saved.
const KEEP: usize = 4000;
/// How long the app may take to show its first window.
const START: Duration = Duration::from_secs(60);
/// How long an app may be without a window, or with nothing to use in it, before the session ends.
const NOTHING: Duration = Duration::from_secs(3);
/// How long the screen may take to come to rest after a step. Some never do, such as one with a clock.
const REST: Duration = Duration::from_secs(1);
const MOMENT: Duration = Duration::from_millis(40);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Desktop {
    pub name: String,
    /// The app and its arguments. It must stay running for as long as its window is open.
    command: Vec<String>,
    /// A folder to copy as the app's folder, for every session. Without it, the app runs in the folder of the config.
    folder: Option<PathBuf>,
    /// Commands that prepare that copy, run once.
    #[serde(default)]
    setup: Vec<Vec<String>>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    /// Steps in one session.
    #[serde(default = "actions")]
    actions: u32,
    /// Elements to leave alone, as regular expressions for their name.
    #[serde(default)]
    avoid: Vec<String>,
    /// Seconds without an answer before the app counts as stuck.
    #[serde(default = "hang")]
    hang: u32,
    /// Exit codes that are fine. Without it, an exit code alone is never a failure.
    ok_exit: Option<Vec<i32>>,
    /// Text in the output that means a failure, as regular expressions.
    #[serde(default)]
    fail_output: Vec<String>,
}

fn actions() -> u32 {
    100
}

fn hang() -> u32 {
    10
}

impl Engine for Desktop {
    fn name(&self) -> &str {
        &self.name
    }

    fn check(&self, _config: &Config) -> Result<()> {
        if self.command.is_empty() {
            bail!("`command` is empty");
        }
        if self.setup.iter().any(Vec::is_empty) {
            bail!("a command in `setup` is empty");
        }
        if self.folder.is_none() && !self.setup.is_empty() {
            bail!("`setup` needs `folder`, a copy of which it prepares");
        }
        if !(1..=10_000).contains(&self.actions) {
            bail!("`actions` must be from 1 to 10000");
        }
        if !(2..=600).contains(&self.hang) {
            bail!("`hang` must be from 2 to 600 seconds");
        }
        self.avoided()?;
        Oracle::with(None, &self.fail_output).context("`fail_output`")?;
        Ok(())
    }

    fn prepare(&self, _config: &Config) -> Result<()> {
        screen::ready()
    }

    fn fuzz(&self, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary> {
        let store = Store::open(config, &self.name)?;
        let known = store.failures()?.into_iter().map(|f| f.id).collect();
        let app = App::new(self, config, stop)?;
        Fuzz { app, store, known, found: BTreeMap::new(), sessions: 0, useless: 0, steps: 0, hidden: 0 }.run(options)
    }

    fn replay(&self, config: &Config, names: &[String], stop: &AtomicBool) -> Result<Vec<Replayed>> {
        let store = Store::open(config, &self.name)?;
        let app = App::new(self, config, stop)?;
        let mut all = Vec::new();
        for name in store.names(names)? {
            let saved = store.failures()?.into_iter().find(|f| f.id == name);
            let input = if saved.is_some() { store.failing_input(&name)? } else { store.kept(&name)? };
            let steps = from_lines(&input)?;
            let mut failure = None;
            for _ in 0..if saved.is_some() { TRIES } else { 1 } {
                let played = app.play(&Session::Replay(&steps))?;
                if stop.load(Ordering::SeqCst) && played.seen.is_empty() {
                    bail!("stopped");
                }
                played.useful()?;
                if let (true, Some(first)) = (played.seen.is_empty(), &played.missed) {
                    eprintln!("{name}: {} of {} steps found nothing to act on, the first being: {}", steps.len() - played.steps.len(), steps.len(), first.describe());
                }
                // The one that was asked for, or else the first that did happen.
                let same = saved.as_ref().and_then(|f| played.failure(&f.id));
                let done = same.is_some();
                failure = same.or(played.seen.first()).map(|s| self.describe(s, input.len(), played.took, true)).or(failure);
                if done {
                    break;
                }
            }
            all.push(Replayed { name, failure });
        }
        Ok(all)
    }

    fn minimize(&self, config: &Config, saved: &Saved, time: Duration, stop: &AtomicBool) -> Result<usize> {
        let store = Store::open(config, &self.name)?;
        let app = App::new(self, config, stop)?;
        let before = from_lines(&store.failing_input(&saved.id)?)?;
        let deadline = Instant::now() + time;
        let fails = |steps: &[Step]| -> Result<bool> {
            let played = app.play(&Session::Replay(steps))?;
            if stop.load(Ordering::SeqCst) {
                bail!("stopped");
            }
            Ok(played.failure(&saved.id).is_some())
        };
        if !fails(&before)? {
            bail!("{} did not fail this way again", saved.id);
        }
        let input = to_lines(&minimize(before, deadline, fails)?);
        store.save(&Saved { size: input.len(), ..saved.clone() }, &input)?;
        Ok(input.len())
    }
}

impl Desktop {
    fn avoided(&self) -> Result<Vec<Regex>> {
        self.avoid.iter().map(|r| Regex::new(r).with_context(|| format!("`avoid` {r:?}"))).collect()
    }

    fn describe(&self, seen: &Seen, size: usize, took: Duration, repeats: bool) -> Saved {
        let id = id_of(&seen.failure);
        Saved {
            replay: format!("trimfuzz replay {} {id}", self.name),
            id,
            target: self.name.clone(),
            failure: seen.failure.clone(),
            repeats,
            size,
            ms: took.as_millis() as u64,
            output: seen.text.clone(),
        }
    }
}

/// What one start of the app is for.
enum Session<'a> {
    /// New steps from this seed, until this moment.
    New(u64, Instant),
    Replay(&'a [Step]),
}

/// What one session gave.
#[derive(Default)]
struct Played {
    seen: Vec<Seen>,
    /// The steps that were done.
    steps: Vec<Step>,
    /// The first step of a replay whose element was not there.
    missed: Option<Step>,
    took: Duration,
    /// The app went on, but could not be seen any more.
    hidden: bool,
    /// Why nothing could be tried.
    trouble: Option<String>,
}

impl Played {
    fn failure(&self, id: &str) -> Option<&Seen> {
        self.seen.iter().find(|s| id_of(&s.failure) == id)
    }

    fn useful(&self) -> Result<()> {
        match &self.trouble {
            Some(why) if self.seen.is_empty() => bail!("{why}"),
            _ => Ok(()),
        }
    }
}

/// How a session came to its end.
enum Ending {
    /// The app did.
    App(std::process::ExitStatus),
    Stuck,
    /// A page of an Electron app is, while the app itself goes on.
    PageStuck,
    PageCrashed,
    /// It waits for a click, and does not tell what it shows. WinForms does that while a message box is open, and GTK 3 while it waits for a dialog in `gtk_dialog_run`
    /// that a step opened. Electron shows its page as before while a dialog of its main process is open, but the page does nothing.
    Hidden,
    Memory,
    /// Enough steps, no time left, or nothing to do any more.
    Done,
    /// It never got to a window.
    Trouble(String),
}

/// What is there to use, or why there is nothing.
enum Now {
    Ready(Vec<Element>, Vec<Handle>),
    Over(Ending),
}

struct App<'a> {
    target: &'a Desktop,
    argv: Vec<String>,
    /// The folder of the config.
    root: &'a Path,
    base: Base,
    oracle: Oracle,
    avoid: Vec<Regex>,
    memory: u64,
    /// Role and name of the elements after which a session could not go on.
    ended: RefCell<HashSet<(String, String)>>,
    stop: &'a AtomicBool,
}

impl<'a> App<'a> {
    fn new(target: &'a Desktop, config: &'a Config, stop: &'a AtomicBool) -> Result<App<'a>> {
        Ok(App {
            target,
            argv: argv_from(&config.root, &target.command),
            root: &config.root,
            base: Base::prepare(&config.root, target.folder.as_deref(), &target.setup, &target.env)?,
            oracle: Oracle::with(target.ok_exit.clone(), &target.fail_output)?,
            avoid: target.avoided()?,
            memory: config.limits_with(None).memory_mb * 1024 * 1024,
            ended: RefCell::default(),
            stop,
        })
    }

    /// Starts the app, does the steps, and reads what broke.
    fn play(&self, session: &Session) -> Result<Played> {
        let copy = self.target.folder.is_some().then(|| self.base.copy()).transpose()?;
        let home = tempfile::Builder::new().prefix("trimfuzz-home-").tempdir()?;
        let mut command = proc::command(&self.argv, copy.as_ref().map_or(self.root, |c| c.path()));
        private_home(&mut command, home.path())?;
        if std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty()) {
            only_x11(&mut command);
        }
        let webkit = if cfg!(target_os = "linux") { Webkit::new() } else { None };
        if let Some(webkit) = &webkit {
            command.env(webkit::VARIABLE, webkit.address());
        }
        command.envs(&self.target.env);
        let started = Instant::now();
        let mut live = Live { app: self, process: Running::start(&mut command)?, measured: started, acted: 0, pages: None, webkit };
        let mut played = Played::default();
        let mut ending = live.session(session, &mut played);
        played.seen = live.webkit.take().map(Webkit::into_errors).unwrap_or_default();
        // A crash can take a moment to end the app, when the system writes down its memory.
        if let Ok(Ending::Done) = ending {
            if let Some(status) = live.process.status()? {
                ending = Ok(Ending::App(status));
            }
        }
        // Before anything can fail: it may not go on without us.
        live.process.kill_all()?;
        let wrote = live.process.output(false)?;
        let last = live.process.errors_after(live.acted)?;
        played.took = started.elapsed();
        self.judge(ending?, &wrote, last, &mut played);
        Ok(played)
    }

    /// `last` is what it wrote to stderr since the last step. Only that can say why the app ended: it may have gone on after
    /// an earlier error.
    fn judge(&self, ending: Ending, wrote: &Output, last: String, played: &mut Played) {
        let (out, err) = (&wrote.stdout, &wrote.stderr);
        let end = |text: &str| text.chars().rev().take(KEEP).collect::<Vec<_>>().into_iter().rev().collect::<String>();
        // What was going on, for a failure that does not say where it is.
        let after = played.steps.last().map_or_else(|| "at the start".to_string(), |s| format!("after {}", s.describe()));
        if let (Some(last), false) = (played.steps.last(), matches!(ending, Ending::Done)) {
            self.ended.borrow_mut().insert((last.role.clone(), last.name.clone()));
        }
        let mut failures: Vec<Failure> = uncaught_while_running(err).into_iter().map(|signature| Failure { kind: Kind::Uncaught, signature }).collect();
        match &ending {
            Ending::App(status) => {
                let run = Run { end: End::Exited(*status), stdout: out.clone().into_bytes(), stderr: last.into_bytes(), took: played.took };
                failures.extend(self.oracle.judge(&run).map(|f| match f.kind {
                    Kind::Crash => Failure { signature: format!("{} {after}", f.signature.split(':').next().unwrap_or_default()), ..f },
                    _ => f,
                }));
                if played.steps.is_empty() && failures.is_empty() {
                    played.trouble = Some(format!("the app ended ({status}) before it could be used. If it is already open, close it: some apps only show that window again\n{}", wrote.end()));
                }
            }
            Ending::Stuck => failures.push(Failure { kind: Kind::Hang, signature: format!("did not answer {after}") }),
            Ending::PageStuck => failures.push(Failure { kind: Kind::Hang, signature: format!("the page did not answer {after}") }),
            Ending::PageCrashed => failures.push(Failure { kind: Kind::Crash, signature: format!("the page crashed {after}") }),
            Ending::Memory => failures.push(Failure { kind: Kind::Memory, signature: format!("used too much memory {after}") }),
            Ending::Trouble(why) => played.trouble = Some(format!("{why}\n{}", wrote.end())),
            Ending::Hidden => played.hidden = true,
            Ending::Done => {}
        }
        failures.extend(sanitizer(err));
        failures.extend(self.oracle.output(out, err));
        let text = format!("{}{}", end(out), end(err));
        let lines: Vec<&str> = out.lines().chain(err.lines()).collect();
        let all = failures.into_iter().map(|failure| Seen { failure, text: text.clone() }).chain(dart_errors(&lines)).chain(electron_errors(&lines)).chain(std::mem::take(&mut played.seen));
        let mut known = HashSet::new();
        played.seen = all.filter(|s| known.insert(id_of(&s.failure))).collect();
    }
}

/// The app that runs for one session.
struct Live<'a> {
    app: &'a App<'a>,
    process: Running,
    /// When its memory was last measured.
    measured: Instant,
    /// How much it had written to stderr before the last step.
    acted: u64,
    /// The pages of an Electron app that has the option for it.
    pages: Option<Pages>,
    webkit: Option<Webkit>,
}

/// What came of asking the pages.
enum Asked {
    Fine,
    /// The main process does not answer either.
    Nobody,
    Over(Ending),
}

impl Live<'_> {
    fn session(&mut self, session: &Session, played: &mut Played) -> Result<Ending> {
        let screen = match self.open()? {
            Ok(screen) => screen,
            Err(ending) => return Ok(ending),
        };
        match session {
            Session::New(seed, until) => {
                let mut rng = Rng::new(*seed);
                while played.steps.len() < self.app.target.actions as usize && Instant::now() < *until {
                    let (elements, handles) = match self.look(&screen, |e| e.iter().any(|e| !self.app.avoid.iter().any(|a| a.is_match(&e.name))))? {
                        Now::Ready(elements, handles) => (elements, handles),
                        Now::Over(ending) => return Ok(ending),
                    };
                    let Some((at, step)) = choose(&elements, &self.app.avoid, &self.app.ended.borrow(), &mut rng) else { break };
                    played.steps.push(step.clone());
                    self.acted = self.process.errors()?;
                    act(&handles[at], &step);
                }
            }
            Session::Replay(steps) => {
                for step in *steps {
                    let (elements, handles) = match self.look(&screen, |e| step.find(e).is_some())? {
                        Now::Ready(elements, handles) => (elements, handles),
                        Now::Over(ending) => return Ok(ending),
                    };
                    let Some(at) = step.find(&elements) else {
                        played.missed.get_or_insert(step.clone());
                        continue;
                    };
                    played.steps.push(step.clone());
                    self.acted = self.process.errors()?;
                    act(&handles[at], step);
                }
            }
        }
        // The last step has to have its effect too.
        Ok(match self.look(&screen, |_| true)? {
            Now::Ready(..) => Ending::Done,
            Now::Over(ending) => ending,
        })
    }

    /// Waits for the first window.
    fn open(&mut self) -> Result<Result<Screen, Ending>> {
        let limit = Instant::now() + START;
        loop {
            if self.pages.is_none() {
                self.pages = Pages::of(&self.process.errors_after(0)?);
            }
            if let Some(ending) = self.over()? {
                return Ok(Err(ending));
            }
            let why = match Screen::open(&tree_of(self.process.id()))? {
                Ok(screen) => return Ok(Ok(screen)),
                Err(why) => why,
            };
            if Instant::now() > limit {
                let why = format!("the app showed no window within {} s that assistive technology can see. {why}", START.as_secs());
                return Ok(Err(Ending::Trouble(why)));
            }
            std::thread::sleep(MOMENT);
        }
    }

    /// What is on the screen once it has come to rest. Waits a little longer for what is `wanted`.
    fn look(&mut self, screen: &Screen, wanted: impl Fn(&[Element]) -> bool) -> Result<Now> {
        let started = Instant::now();
        let mut answered = started;
        let mut before: Option<Vec<Element>> = None;
        let mut nobody = false;
        loop {
            if let Some(ending) = self.over()? {
                return Ok(Now::Over(ending));
            }
            let look = match screen.look() {
                Look::Gone if screen.process().is_some_and(hidden_by_the_system) => Look::Silent,
                look => look,
            };
            match look {
                Look::Silent if screen.process().is_some_and(waits) => return Ok(Now::Over(Ending::Hidden)),
                Look::Silent if answered.elapsed() > Duration::from_secs(self.app.target.hang.into()) => return Ok(Now::Over(Ending::Stuck)),
                Look::Silent => {}
                Look::Gone => {
                    answered = Instant::now();
                    if started.elapsed() > NOTHING {
                        return Ok(Now::Over(Ending::Done));
                    }
                }
                Look::Elements(found) => {
                    answered = Instant::now();
                    let (elements, handles): (Vec<Element>, Vec<Handle>) = found.into_iter().unzip();
                    let rests = before.as_ref() == Some(&elements) || started.elapsed() > REST;
                    if (rests && wanted(&elements)) || started.elapsed() > NOTHING {
                        // Before the next step, or that one would be named as the cause.
                        if self.eats() {
                            return Ok(Now::Over(Ending::Memory));
                        }
                        if let Some(webkit) = &mut self.webkit {
                            webkit.listen();
                        }
                        match self.ask_pages()? {
                            Asked::Fine => return Ok(Now::Ready(elements, handles)),
                            Asked::Over(ending) => return Ok(Now::Over(ending)),
                            Asked::Nobody if nobody => return Ok(Now::Over(Ending::Hidden)),
                            // If the app is stuck as a whole, it does not say what it shows either.
                            Asked::Nobody => nobody = true,
                        }
                    }
                    before = Some(elements);
                }
            }
            std::thread::sleep(MOMENT);
        }
    }

    /// Whether the pages of an Electron app still work, and so have done the last step. The app says what they show also when they
    /// do not.
    fn ask_pages(&mut self) -> Result<Asked> {
        let hang = Duration::from_secs(self.app.target.hang.into());
        let started = Instant::now();
        let mut alive = false;
        loop {
            let Some(pages) = &mut self.pages else { return Ok(Asked::Fine) };
            pages.ask();
            if pages.answered(MOMENT) {
                return Ok(Asked::Fine);
            }
            // Without the main process, no page answers.
            if !alive && started.elapsed() > hang / 2 {
                alive = pages.alive();
                if !alive {
                    return Ok(Asked::Nobody);
                }
            }
            if started.elapsed() > hang {
                let at_work = pages.at_work();
                // One whose wait just ended answers that question first.
                if pages.answered(RECOVERY) {
                    return Ok(Asked::Fine);
                }
                // One that only waits is not stuck.
                return Ok(match (at_work, pages.alive()) {
                    (true, _) => Asked::Over(Ending::PageStuck),
                    (false, true) => Asked::Over(Ending::Hidden),
                    (false, false) => Asked::Nobody,
                });
            }
            if let Some(ending) = self.over()? {
                return Ok(Asked::Over(ending));
            }
        }
    }

    /// Whether the session cannot go on, whatever the screen shows.
    fn over(&mut self) -> Result<Option<Ending>> {
        let status = self.process.status()?;
        // Before the app itself: some end well when a page has crashed.
        if self.pages.as_mut().is_some_and(Pages::crashed) {
            return Ok(Some(Ending::PageCrashed));
        }
        if let Some(status) = status {
            return Ok(Some(Ending::App(status)));
        }
        if self.app.stop.load(Ordering::SeqCst) {
            return Ok(Some(Ending::Done));
        }
        if self.measured.elapsed() > MEMORY_EVERY * 5 {
            self.measured = Instant::now();
            if self.eats() {
                return Ok(Some(Ending::Memory));
            }
        }
        Ok(None)
    }

    fn eats(&self) -> bool {
        uses_more_than(self.process.id(), self.app.memory)
    }
}

/// Keeps the app on the screen that DISPLAY names. `xvfb-run` makes one, but leaves the variables of a Wayland desktop as they
/// are, and an app would rather open its windows there. Without WAYLAND_DISPLAY it still tries the usual name.
fn only_x11(command: &mut Command) {
    command.env_remove("WAYLAND_DISPLAY").env_remove("WAYLAND_SOCKET");
    command.env("XDG_SESSION_TYPE", "x11").env("GDK_BACKEND", "x11").env("QT_QPA_PLATFORM", "xcb");
}

/// Gives the app a home folder of its own: every session starts the same, and nothing reaches the settings and files of
/// the person whose computer this is.
fn private_home(command: &mut Command, home: &Path) -> Result<()> {
    // The key to the screen is looked up in the real home, unless the variable says where it is.
    if let (None, Some(real)) = (std::env::var_os("XAUTHORITY"), std::env::var_os("HOME")) {
        let key = Path::new(&real).join(".Xauthority");
        if key.exists() {
            command.env("XAUTHORITY", key);
        }
    }
    command.env("HOME", home);
    // What a Mac app gets when it asks the system for its home folder.
    if cfg!(target_os = "macos") {
        command.env("CFFIXED_USER_HOME", home);
        std::fs::create_dir_all(home.join("Library/Preferences"))?;
        return Ok(());
    }
    // Many apps on Windows ask the system for these folders instead, and get the real ones.
    if cfg!(windows) {
        command.env("USERPROFILE", home);
        for (name, folder) in [("APPDATA", "AppData\\Roaming"), ("LOCALAPPDATA", "AppData\\Local")] {
            std::fs::create_dir_all(home.join(folder))?;
            command.env(name, home.join(folder));
        }
        return Ok(());
    }
    for (name, folder) in [("XDG_CONFIG_HOME", ".config"), ("XDG_DATA_HOME", ".local/share"), ("XDG_STATE_HOME", ".local/state"), ("XDG_CACHE_HOME", ".cache")] {
        std::fs::create_dir_all(home.join(folder))?;
        command.env(name, home.join(folder));
    }
    // GNOME's settings are kept by a service, which would still change the real ones.
    command.env("GSETTINGS_BACKEND", "memory");
    // Qt and Chromium describe their windows only when something asks for it.
    command.env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1").env("ACCESSIBILITY_ENABLED", "1").env_remove("NO_AT_BRIDGE");
    Ok(())
}

struct Fuzz<'a> {
    app: App<'a>,
    store: Store,
    known: HashSet<String>,
    found: BTreeMap<String, Found>,
    sessions: u32,
    /// Sessions in a row that could not use the app.
    useless: u32,
    steps: u64,
    hidden: u32,
}

impl Fuzz<'_> {
    fn run(mut self, options: &Options) -> Result<Summary> {
        let mut rng = Rng::new(options.seed);
        let mut log = self.store.log()?;
        let started = Instant::now();
        let deadline = started + options.time;
        while Instant::now() < deadline && !self.app.stop.load(Ordering::SeqCst) {
            let played = self.play(&Session::New(rng.number(), deadline))?;
            let input = to_lines(&played.steps);
            let name = self.store.keep(&input)?;
            let result = if played.seen.is_empty() { "ok".into() } else { played.seen.iter().map(|s| id_of(&s.failure)).collect::<Vec<_>>().join(" ") };
            serde_json::to_writer(&mut log, &Entry { input: name, recipe: None, size: input.len(), result, ms: played.took.as_millis() as u64 })?;
            log.write_all(b"\n")?;
            log.flush()?;
            self.failed(&played, &input)?;
        }
        self.summary(started)
    }

    /// One session, and what it says about the run as a whole.
    fn play(&mut self, session: &Session) -> Result<Played> {
        let played = self.app.play(session)?;
        self.sessions += 1;
        self.steps += played.steps.len() as u64;
        self.hidden += u32::from(played.hidden);
        match played.useful() {
            Ok(()) => self.useless = 0,
            Err(e) => {
                self.useless += 1;
                if self.useless >= USELESS {
                    return Err(e);
                }
            }
        }
        Ok(played)
    }

    /// Saves every new failure. The steps are done once more first, to say whether it repeats.
    fn failed(&mut self, played: &Played, input: &[u8]) -> Result<()> {
        let mut again = None;
        for seen in &played.seen {
            let id = id_of(&seen.failure);
            if let Some(found) = self.found.get_mut(&id) {
                found.times += 1;
                continue;
            }
            if again.is_none() && !self.app.stop.load(Ordering::SeqCst) {
                again = Some(self.play(&Session::Replay(&played.steps))?);
            }
            let repeats = again.as_ref().is_some_and(|a| a.failure(&id).is_some());
            let saved = self.app.target.describe(seen, input.len(), played.took, repeats);
            let new = !self.known.contains(&id);
            if new {
                self.store.save(&saved, input)?;
            }
            self.found.insert(id, Found { saved, times: 1, new });
        }
        Ok(())
    }

    fn summary(self, started: Instant) -> Result<Summary> {
        let stopped = self.app.stop.load(Ordering::SeqCst);
        if self.steps == 0 && self.found.is_empty() && !stopped {
            bail!("the app showed nothing to use in this time. Give it more with --time");
        }
        let mut notes = vec![format!("{} steps in {} sessions. trimfuzz does not see how much of the app they reached", self.steps, self.sessions)];
        if self.hidden > 0 {
            notes.push(format!("{} sessions ended early, at a dialog through which the app cannot be seen or used", self.hidden));
        }
        if self.found.values().any(|f| !f.saved.repeats) {
            let again = "the same steps do not always give the same result, so a failure that did not repeat can still be real";
            notes.push(if stopped { "it was stopped, so not every failure was tried a second time" } else { again }.into());
        }
        Ok(Summary {
            target: self.app.target.name.clone(),
            runs: self.steps,
            corpus: self.sessions as usize,
            seconds: started.elapsed().as_secs_f64(),
            notes,
            failures: self.found.into_values().collect(),
            ..Summary::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn a_target_that_cannot_work_is_refused() {
        let error = |more: &str| format!("{:#}", Config::parse(&format!("[[desktop]]\nname = 'a'\n{more}"), "/r".into()).unwrap_err());
        for (more, why) in [
            ("command = []", "`command` is empty"),
            ("command = ['a']\nsetup = [[]]", "`setup`"),
            ("command = ['a']\nsetup = [['b']]", "`setup` needs `folder`"),
            ("command = ['a']\nactions = 0", "`actions`"),
            ("command = ['a']\nhang = 1", "`hang`"),
            ("command = ['a']\navoid = ['(']", "`avoid`"),
            ("command = ['a']\nfail_output = ['(']", "`fail_output`"),
        ] {
            assert!(error(more).contains(why), "{more}: {}", error(more));
        }
        assert!(Config::parse("[[desktop]]\nname = 'a'\ncommand = ['./shop']", "/r".into()).is_ok());
    }
}
