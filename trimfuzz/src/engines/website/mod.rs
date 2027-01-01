//! Fuzzes a website: starts it, clicks and types in it like a very impatient person, and watches for what breaks.
use super::{Engine, Found, Options, Replayed, Summary};
use crate::config::{Config, LimitOverrides, Limits};
use crate::minimize::minimize;
use crate::oracle::{last_line, steady, uncaught, Failure, Kind};
use crate::service::{check_local, Address, Running, Service};
use crate::store::{id_of, Entry, Saved, Store};
use anyhow::{bail, Context, Result};
use bombadil::{Action, Browser, End, Pace, Plan, Walk};
use judge::{path_of, Finding, Judge, Verdict};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

mod bombadil;
pub use bombadil::browser;
mod discover;
mod judge;

pub use discover::discover;

/// How long one session lasts. Each one starts on the first page in a new browser. A longer one gets deeper into the
/// site, and takes longer to replay.
const WALK: Duration = Duration::from_secs(20);
/// A server that starts within this time is started again for every session, so that each finds the same data.
const QUICK_START: Duration = Duration::from_secs(2);
/// A replay first tries only the last of the actions, because most bugs need few.
const LAST_ACTIONS: [usize; 2] = [8, 60];
/// How a failure is tried again before it counts as gone. A page that moves while it loads can make a click miss, so
/// one that was too fast is followed by slower ones.
const TRIES: [Pace; 5] = [Pace::Normal, Pace::Careful, Pace::Normal, Pace::Careful, Pace::Careful];
/// Bombadil itself may fail this many times in a row.
const BROKEN: usize = 3;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Website {
    pub name: String,
    /// The page that every session starts on.
    pub url: String,
    /// How to start the site.
    pub server: Option<Service>,
    #[serde(default)]
    pub allow_remote: bool,
    /// Other hosts that the browser may reach. It can reach no others.
    #[serde(default)]
    pub allow_hosts: Vec<String>,
    /// The environment variable that holds a cookie to sign in with, as `name=value`.
    pub cookie_env: Option<String>,
    /// The one that holds a header, as `Name: value`.
    pub header_env: Option<String>,
    /// The one that holds the path of a storage-state file, as Playwright saves it.
    pub storage_state_env: Option<String>,
    /// A Bombadil specification whose rules must hold too.
    pub rules: Option<PathBuf>,
    /// Text on a page that means a failure, as regular expressions.
    #[serde(default)]
    pub fail_text: Vec<String>,
    /// Elements that must not be clicked, as regular expressions for their text, without regard to case.
    #[serde(default)]
    pub avoid: Vec<String>,
    pub limits: Option<LimitOverrides>,
}

impl Website {
    fn limits(&self, config: &Config) -> Limits {
        config.limits_with(self.limits.as_ref())
    }
}

impl Engine for Website {
    fn name(&self) -> &str {
        &self.name
    }

    fn check(&self, config: &Config) -> Result<()> {
        check_local(&self.url, self.allow_remote)?;
        if let Some(server) = &self.server {
            server.check()?;
        }
        if let Some(h) = self.allow_hosts.iter().find(|h| h.is_empty() || h.contains(|c: char| !c.is_ascii_alphanumeric() && !".-*".contains(c))) {
            bail!("`allow_hosts` holds {h:?}, which is not the name of a host");
        }
        for (key, patterns) in [("fail_text", &self.fail_text), ("avoid", &self.avoid)] {
            for r in patterns {
                regex::Regex::new(r).with_context(|| format!("`{key}` {r:?}"))?;
            }
        }
        self.limits(config).check()
    }

    fn prepare(&self, _config: &Config) -> Result<()> {
        bombadil::browser()?;
        bombadil::install()
    }

    fn fuzz(&self, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary> {
        let store = Store::open(config, &self.name)?;
        let mut session = Session::open(self, config, stop)?;
        let known: BTreeMap<String, Saved> = store.failures()?.into_iter().map(|f| (f.id.clone(), f)).collect();
        let mut run = Fuzzing { store, known, found: BTreeMap::new(), avoid: Vec::new(), reach: Reach::default(), broken: 0, summary: Summary { target: self.name.clone(), ..Summary::default() } };
        session.open_once()?;
        let started = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            let left = options.time.saturating_sub(started.elapsed());
            if left < Duration::from_secs(1) {
                break;
            }
            match run.walk(&mut session, left.min(WALK)) {
                // Ctrl-C while the server starts again. What was found before is still shown.
                Err(e) if stop.load(Ordering::SeqCst) => {
                    eprintln!("{}: {e:#}", self.name);
                    break;
                }
                other => other?,
            }
        }
        run.finish(started.elapsed())
    }

    fn replay(&self, config: &Config, names: &[String], stop: &AtomicBool) -> Result<Vec<Replayed>> {
        let store = Store::open(config, &self.name)?;
        let mut session = Session::open(self, config, stop)?;
        let (mut all, mut unclear) = (Vec::new(), Vec::new());
        for name in store.names(names)? {
            let saved = store.failures()?.into_iter().find(|f| f.id == name);
            let actions = match &saved {
                Some(_) => bombadil::from_lines(&store.failing_input(&name)?)?,
                None => logged(&store, &name)?,
            };
            match session.again(&actions, saved.as_ref())? {
                Again::Failed(finding) => all.push(Replayed { failure: Some(session.describe(&finding, &actions, true)), name }),
                Again::Fine => all.push(Replayed { name, failure: None }),
                Again::Unclear(why) => unclear.push(format!("{name}: {why}")),
            }
        }
        if !unclear.is_empty() {
            // What was clear would be lost in an error, so it goes with it.
            let clear = all.iter().map(|r| format!("\n{}: {}", r.name, r.failure.as_ref().map_or("no failure", |f| &f.failure.signature)));
            bail!("cannot say whether this still fails:\n{}{}", unclear.join("\n"), clear.collect::<String>());
        }
        Ok(all)
    }

    fn minimize(&self, config: &Config, saved: &Saved, time: Duration, stop: &AtomicBool) -> Result<usize> {
        let store = Store::open(config, &self.name)?;
        let mut session = Session::open(self, config, stop)?;
        let before = bombadil::from_lines(&store.failing_input(&saved.id)?)?;
        let deadline = Instant::now() + time;
        if !matches!(session.again(&before, Some(saved))?, Again::Failed(_)) {
            bail!("{} did not fail this way again", saved.id);
        }
        // Without much patience first, because most parts can go. On a busy computer a page can be too slow for that, and
        // then an action that is not needed seems to be, so what is left is tried again with more.
        let mut least = before;
        for pace in [Pace::Hurried, Pace::Careful] {
            least = minimize(least, deadline, |actions| Ok(session.replay(actions, pace)?.finding(&saved.id).is_some()))?;
        }
        let input = bombadil::to_lines(&least);
        store.save(&Saved { size: input.len(), ..saved.clone() }, &input)?;
        Ok(input.len())
    }
}

/// The actions of a session that the log names.
fn logged(store: &Store, name: &str) -> Result<Vec<Action>> {
    let path = store.corpus()?.into_iter().find(|p| name.len() >= 8 && p.file_name().is_some_and(|f| f.to_string_lossy().starts_with(name)));
    let path = path.with_context(|| format!("`{name}` is neither a failure nor a session in the log"))?;
    bombadil::from_lines(&std::fs::read(path)?)
}

/// What a replay of a saved failure showed.
enum Again {
    Failed(Finding),
    Fine,
    /// The replay says nothing, for this reason.
    Unclear(String),
}

/// A walk with what is wrong in it.
struct Judged {
    walk: Walk,
    verdict: Verdict,
}

impl Judged {
    fn finding(&self, id: &str) -> Option<&Finding> {
        self.verdict.findings.iter().find(|f| id_of(&f.failure) == id)
    }

    /// The finding, and what was really done until then. A recorded action whose element was not there is not part of
    /// it, or a later replay could not tell a site that is fixed from one that has changed.
    fn way_to(&self, id: &str) -> Option<(Vec<Action>, Finding)> {
        let finding = self.finding(id)?;
        let done = self.walk.actions().take(finding.actions).filter(|a| **a != "Wait").cloned().collect();
        Some((done, finding.clone()))
    }
}

/// A site that runs, and what is needed to open a browser on it.
struct Session<'a> {
    site: &'a Website,
    config: &'a Config,
    address: Address,
    browser: Browser<'a>,
    /// Not there when the config does not say how to start the site.
    server: Option<Running>,
    quick: bool,
    /// How long the last walk took.
    took: Duration,
    secrets: Vec<String>,
}

impl<'a> Session<'a> {
    fn open(site: &'a Website, config: &'a Config, stop: &'a AtomicBool) -> Result<Session<'a>> {
        let address = check_local(&site.url, site.allow_remote)?;
        let limits = site.limits(config);
        let mut hosts = site.allow_hosts.clone();
        hosts.push(if address.host.contains(':') { format!("[{}]", address.host) } else { address.host.clone() });
        if address.is_local() {
            hosts.extend(["localhost", "*.localhost", "127.0.0.1", "[::1]"].map(String::from));
        }
        let mut signed_in = SignedIn::read(site)?;
        let browser = Browser {
            url: &site.url,
            hosts,
            cookies: std::mem::take(&mut signed_in.cookies),
            header: signed_in.header.take(),
            storage: signed_in.storage,
            rules: site.rules.as_ref().map(|r| config.root.join(r)),
            fail_text: &site.fail_text,
            avoid_text: &site.avoid,
            timeout: Duration::from_secs_f64(limits.timeout),
            memory: limits.memory_mb.saturating_mul(1024 * 1024),
            actions_per_second: limits.runs_per_second,
            stop,
        };
        if let Some(rules) = browser.rules.as_ref().filter(|r| !r.is_file()) {
            bail!("`rules`: there is no file {}", rules.display());
        }
        let mut session = Session { site, config, address, browser, server: None, quick: true, took: Duration::ZERO, secrets: signed_in.secrets };
        session.start()?;
        Ok(session)
    }

    fn start(&mut self) -> Result<()> {
        let Some(service) = &self.site.server else {
            if !self.address.connects() {
                bail!("nothing answers at {}. Say in `server` how to start the site. One that runs already can only be reached with --allow-network", self.site.url);
            }
            return Ok(());
        };
        // The old one must be gone before a new one can take its port. What it had started can take a moment longer.
        if self.server.take().is_some() {
            let asked = Instant::now();
            while self.address.connects() && asked.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let started = Instant::now();
        self.server = Some(service.start(&self.config.root, &self.address, self.browser.stop)?);
        self.quick = started.elapsed() < QUICK_START;
        Ok(())
    }

    /// The site as it is when it has just started, when that does not take long.
    fn refresh(&mut self) -> Result<()> {
        let ended = match &mut self.server {
            Some(s) => !s.alive()?,
            None => return Ok(()),
        };
        if ended || self.quick {
            self.start()?;
        }
        Ok(())
    }

    fn walk(&mut self, plan: &Plan) -> Result<Judged> {
        self.refresh()?;
        let started = Instant::now();
        let walk = self.browser.walk(plan)?;
        self.took = started.elapsed();
        let judge = Judge { site: self.address.clone(), fail_text: &self.site.fail_text };
        let mut verdict = judge.judge(&walk);
        if walk.end != End::Stopped {
            if let Some(failure) = self.server_failure()? {
                // What the page made of it is not a bug of its own.
                verdict.findings.retain(|f| f.failure.kind != Kind::Hang);
                let actions = walk.steps.len().saturating_sub(1) + usize::from(walk.pending.is_some());
                verdict.findings.push(Finding { failure, actions, details: String::new() });
            }
        }
        Ok(Judged { walk, verdict })
    }

    /// Whether the server still works after a walk.
    fn server_failure(&mut self) -> Result<Option<Failure>> {
        let Some(server) = &mut self.server else { return Ok(None) };
        if !server.alive()? {
            let output = server.output()?;
            let why = uncaught(&output).unwrap_or_else(|| steady(last_line(&output)));
            return Ok(Some(Failure { kind: Kind::Crash, signature: format!("the server ended: {why}") }));
        }
        if crate::runner::shared_memory_of(server.id()) > self.browser.memory {
            return Ok(Some(Failure { kind: Kind::Memory, signature: "the server used too much memory".into() }));
        }
        let answers = answers(&self.site.url, &self.address, self.browser.timeout);
        Ok((!answers).then(|| Failure { kind: Kind::Hang, signature: "the server stopped answering".into() }))
    }

    /// Opens the first page and does nothing there. The start of the browser counts as time for Bombadil, and the first
    /// one on a computer can take longer than a whole run. What is wrong with the page is for the sessions to find.
    fn open_once(&mut self) -> Result<()> {
        self.walk(&Plan::Replay { actions: &[], pace: Pace::Hurried, time: Duration::from_secs(60) }).map(|_| ())
    }

    fn replay(&mut self, actions: &[Action], pace: Pace) -> Result<Judged> {
        // At about 30 actions in a second it is done long before this.
        let time = Duration::from_secs(20) + Duration::from_millis(200) * actions.len() as u32;
        let judged = self.walk(&Plan::Replay { actions, pace, time })?;
        if judged.walk.end == End::Stopped {
            bail!("stopped");
        }
        Ok(judged)
    }

    /// Looks for the fewest of the last actions that fail the same way again.
    fn confirm(&mut self, actions: &[Action], id: &str) -> Result<Option<(Vec<Action>, Finding)>> {
        for count in LAST_ACTIONS.into_iter().filter(|c| *c < actions.len()) {
            let last = &actions[actions.len() - count..];
            if let Some(way) = self.replay(last, Pace::Hurried)?.way_to(id) {
                return Ok(Some(way));
            }
        }
        for pace in TRIES {
            if let Some(way) = self.replay(actions, pace)?.way_to(id) {
                return Ok(Some(way));
            }
        }
        Ok(None)
    }

    /// Replays a saved failure, or a session of the log when there is none.
    fn again(&mut self, actions: &[Action], saved: Option<&Saved>) -> Result<Again> {
        let mut least_missing = usize::MAX;
        for pace in TRIES {
            let judged = self.replay(actions, pace)?;
            let finding = match saved {
                Some(saved) => judged.finding(&saved.id),
                None => judged.verdict.findings.first(),
            };
            if let Some(finding) = finding {
                return Ok(Again::Failed(finding.clone()));
            }
            if judged.walk.steps.is_empty() {
                return Ok(Again::Unclear(format!("the first page did not load.\n{}", self.hide(&judged.walk.log))));
            }
            least_missing = least_missing.min(missing(actions, &judged.walk));
            // Without a failure to look for, one full run is the answer.
            if saved.is_none() && least_missing == 0 {
                break;
            }
        }
        if least_missing > 0 {
            return Ok(Again::Unclear(format!(
                "in {} tries, {least_missing} of its {} actions found nothing to act on, or did not get their turn. The site has changed, or shows something else each time",
                TRIES.len(),
                actions.len()
            )));
        }
        if saved.is_some_and(|s| !s.repeats) {
            return Ok(Again::Unclear(format!("it did not fail in {} tries, but it did not repeat when it was found either. It may depend on time or on chance", TRIES.len())));
        }
        Ok(Again::Fine)
    }

    fn describe(&self, finding: &Finding, actions: &[Action], repeats: bool) -> Saved {
        let id = id_of(&finding.failure);
        let server = self.server.as_ref().and_then(|s| s.output().ok()).filter(|o| !o.is_empty()).map_or(String::new(), |o| format!("\nThe end of what the server wrote:\n{o}"));
        let steps: String = actions.iter().rev().take(20).rev().map(|a| format!("\n  {}", bombadil::describe(a))).collect();
        let output = format!("{}\nThe last actions:{steps}{server}", finding.details);
        Saved {
            replay: format!("trimfuzz replay {} {id}", self.site.name),
            id,
            target: self.site.name.clone(),
            failure: finding.failure.clone(),
            repeats,
            size: self.input(actions).len(),
            ms: self.took.as_millis() as u64,
            output: self.hide(&output),
        }
    }

    /// The actions as they are saved.
    fn input(&self, actions: &[Action]) -> Vec<u8> {
        self.hide(&String::from_utf8_lossy(&bombadil::to_lines(actions))).into_bytes()
    }

    fn hide(&self, text: &str) -> String {
        self.secrets.iter().fold(text.to_string(), |text, secret| text.replace(secret.as_str(), "(hidden)"))
    }
}

/// How many of the actions a replay did not do. Waiting is not worth counting.
fn missing(wanted: &[Action], walk: &Walk) -> usize {
    let count = |actions: &mut dyn Iterator<Item = &Action>| actions.filter(|a| *a != "Wait").count();
    count(&mut wanted.iter()).saturating_sub(count(&mut walk.actions()))
}

/// Whether the server answers a request at all. For HTTPS, whether it accepts a connection.
fn answers(url: &str, address: &Address, timeout: Duration) -> bool {
    if url.starts_with("https:") {
        return address.connects();
    }
    let path = url.split_once("://").and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..])).unwrap_or("/");
    let ask = |to| -> std::io::Result<bool> {
        let mut stream = TcpStream::connect_timeout(&to, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        write!(stream, "GET {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n", address.host, address.port)?;
        Ok(stream.read(&mut [0; 1])? > 0)
    };
    (address.host.as_str(), address.port).to_socket_addrs().into_iter().flatten().any(|to| ask(to).unwrap_or(false))
}

/// What the variables that the config names hold.
#[derive(Default)]
struct SignedIn {
    cookies: Vec<String>,
    header: Option<String>,
    storage: Value,
    /// Text that must not be saved or shown.
    secrets: Vec<String>,
}

impl SignedIn {
    fn read(site: &Website) -> Result<SignedIn> {
        let value = |name: &Option<String>| match name {
            // The error says the name only.
            Some(name) => std::env::var(name).map(Some).with_context(|| format!("the variable {name}")),
            None => Ok(None),
        };
        let mut all = SignedIn { storage: Value::Array(Vec::new()), ..SignedIn::default() };
        if let Some(cookie) = value(&site.cookie_env)? {
            let (_, secret) = cookie.split_once('=').context("the variable in `cookie_env` must hold `name=value`")?;
            all.secrets.push(secret.split(';').next().unwrap_or_default().to_string());
            all.cookies.push(cookie);
        }
        if let Some(header) = value(&site.header_env)? {
            let (name, secret) = header.split_once(':').context("the variable in `header_env` must hold `Name: value`")?;
            let secret = secret.trim();
            all.secrets.push(secret.to_string());
            // A page may show the token without the word before it, as in `Bearer abc`.
            all.secrets.extend(secret.rsplit_once(' ').map(|(_, token)| token.to_string()));
            all.header = Some(format!("{}={secret}", name.trim()));
        }
        if let Some(path) = value(&site.storage_state_env)? {
            all.read_storage(Path::new(&path))?;
        }
        // Hiding a short text would only make the output hard to read.
        all.secrets.retain(|s| s.len() >= 4);
        Ok(all)
    }

    fn read_storage(&mut self, path: &Path) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Cookie {
            name: String,
            value: String,
            domain: String,
            path: String,
            http_only: bool,
            secure: bool,
        }
        #[derive(Deserialize)]
        struct State {
            #[serde(default)]
            cookies: Vec<Cookie>,
            #[serde(default)]
            origins: Vec<Value>,
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read the storage state {}", path.display()))?;
        // The reason could quote the file, which is secret.
        let Ok(state) = serde_json::from_str::<State>(&text) else { bail!("{} is not a storage-state file", path.display()) };
        for c in state.cookies {
            let domain = if c.domain.starts_with('.') { format!("; Domain={}", c.domain) } else { String::new() };
            let (http_only, secure) = (if c.http_only { "; HttpOnly" } else { "" }, if c.secure { "; Secure" } else { "" });
            self.cookies.push(format!("{}={}{domain}; Path={}{http_only}{secure}", c.name, c.value, c.path));
            self.secrets.push(c.value);
        }
        let stored = state.origins.iter().flat_map(|o| o["localStorage"].as_array().into_iter().flatten());
        self.secrets.extend(stored.filter_map(|item| item["value"].as_str().map(String::from)));
        self.storage = Value::Array(state.origins);
        Ok(())
    }
}

/// How much of the site was seen.
#[derive(Default)]
struct Reach {
    pages: BTreeSet<String>,
    /// Where the sessions began, which is somewhere else once the browser is signed out.
    starts: BTreeMap<String, usize>,
    actions: BTreeMap<String, u64>,
    left_out: u64,
    sessions: usize,
}

impl Reach {
    fn add(&mut self, judged: &Judged) {
        self.sessions += 1;
        self.left_out += judged.verdict.left_out;
        // By the first real action, a page that sends the browser elsewhere has mostly done so.
        let acts = |s: &&bombadil::Step| s.action.as_ref().is_some_and(|a| *a != "Wait");
        if let Some(first) = judged.walk.steps.iter().find(acts) {
            *self.starts.entry(path_of(&first.page.url)).or_default() += 1;
        }
        for step in &judged.walk.steps {
            // The part after `#` is the page in some single-page apps.
            let route = step.page.url.split_once("#/").map_or(String::new(), |(_, r)| format!("#/{}", path_of(r)));
            self.pages.insert(path_of(&step.page.url) + &route);
            if let Some(action) = &step.action {
                let kind = action.as_str().or_else(|| action.as_object()?.keys().next().map(String::as_str)).unwrap_or("other");
                *self.actions.entry(kind.to_string()).or_default() += 1;
            }
        }
    }

    fn acted(&self) -> bool {
        self.count(&["Click", "DoubleClick", "TypeText"]) > 0
    }

    fn count(&self, kinds: &[&str]) -> u64 {
        kinds.iter().filter_map(|k| self.actions.get(*k)).sum()
    }

    fn notes(&self) -> Vec<String> {
        const SHOWN: usize = 15;
        let more = self.pages.len().saturating_sub(SHOWN);
        let pages = self.pages.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() };
        let clicks = self.count(&["Click", "DoubleClick"]);
        let typed = self.count(&["TypeText", "PressKey"]);
        let mut notes = vec![format!("{} pages seen in {} sessions: {pages}", self.pages.len(), self.sessions), format!("{clicks} clicks, and {typed} times something typed")];
        if self.pages.len() == 1 {
            notes.push("WARNING: it never got past the first page. That is right only for a site with a single page".into());
        }
        if self.starts.len() > 1 {
            let starts = self.starts.iter().map(|(page, times)| format!("{page} ({times})")).collect::<Vec<_>>().join(", ");
            notes.push(format!("WARNING: not all sessions began on the same page: {starts}. If one of them signed out, those after it saw less. `avoid` can keep it from clicking there"));
        }
        if self.left_out > 0 {
            notes.push(format!("{} errors left out, because blocking other hosts can cause them", self.left_out));
        }
        notes
    }
}

struct Fuzzing {
    store: Store,
    known: BTreeMap<String, Saved>,
    found: BTreeMap<String, Found>,
    /// Elements that hang or crash the page, or eat the memory. Clicking them again would only end the next session too.
    avoid: Vec<Value>,
    reach: Reach,
    /// How often in a row Bombadil has failed.
    broken: usize,
    summary: Summary,
}

impl Fuzzing {
    fn walk(&mut self, session: &mut Session, time: Duration) -> Result<()> {
        let judged = session.walk(&Plan::Explore { time, avoid: &self.avoid })?;
        if judged.walk.end == End::Stopped {
            return Ok(());
        }
        self.check_start(session, &judged.walk)?;
        let actions: Vec<Action> = judged.walk.actions().cloned().collect();
        self.summary.runs += actions.len() as u64;
        self.reach.add(&judged);
        let ids: Vec<String> = judged.verdict.findings.iter().map(|f| id_of(&f.failure)).collect();
        let input = session.input(&actions);
        self.store.keep(&input)?;
        let result = if ids.is_empty() { "ok".to_string() } else { ids.iter().collect::<BTreeSet<_>>().into_iter().cloned().collect::<Vec<_>>().join(" ") };
        let entry = Entry { input: crate::store::hash(&input), recipe: None, size: input.len(), result, ms: session.took.as_millis() as u64 };
        let mut log = self.store.log()?;
        writeln!(log, "{}", serde_json::to_string(&entry)?)?;
        log.flush()?;
        let mut tried = HashSet::new();
        for (finding, id) in judged.verdict.findings.iter().zip(ids) {
            if let Some(found) = self.found.get_mut(&id) {
                found.times += 1;
            } else if tried.insert(id.clone()) {
                self.failed(session, finding, &actions[..finding.actions.min(actions.len())], id)?;
            }
            if session.browser.stop.load(Ordering::SeqCst) {
                break;
            }
        }
        Ok(())
    }

    /// A run that never saw the site must not look like one that found nothing.
    fn check_start(&mut self, session: &Session, walk: &Walk) -> Result<()> {
        let log = || session.hide(&walk.log);
        if let End::Failed(why) = &walk.end {
            self.broken += 1;
            if self.broken >= BROKEN || walk.steps.is_empty() {
                bail!("Bombadil failed: {}\n{}", session.hide(why), log());
            }
        } else {
            self.broken = 0;
        }
        if self.reach.sessions > 0 {
            return Ok(());
        }
        let server = session.server.as_ref().map_or(Ok(String::new()), Running::output)?;
        let server = session.hide(&server);
        let Some(first) = walk.steps.first() else { bail!("the first page did not load:\n{}\n{server}", log()) };
        if first.page.status >= 400 || first.page.url.starts_with("chrome-error:") {
            bail!(
                "{} cannot be fuzzed: it answers with {}\n{server}",
                session.site.url,
                if first.page.status >= 400 { format!("status {}", first.page.status) } else { "nothing that a browser can show".into() }
            );
        }
        Ok(())
    }

    fn failed(&mut self, session: &mut Session, finding: &Finding, actions: &[Action], id: String) -> Result<()> {
        if matches!(finding.failure.kind, Kind::Hang | Kind::Crash | Kind::Memory) {
            self.avoid.extend(actions.last().map(|a| a["Click"]["fingerprint"].clone()).filter(|f| !f.is_null()));
        }
        if let Some(saved) = self.known.get(&id) {
            self.found.insert(id, Found { saved: saved.clone(), times: 1, new: false });
            return Ok(());
        }
        eprintln!("{}: {}. Trying it again", session.site.name, finding.failure.signature);
        let confirmed = match session.confirm(actions, &id) {
            // What was found before Ctrl-C is still shown.
            Err(_) if session.browser.stop.load(Ordering::SeqCst) => None,
            other => other?,
        };
        let depends_on_load = matches!(finding.failure.kind, Kind::Hang | Kind::Memory);
        let (saved, input) = match confirmed {
            Some((actions, finding)) => (session.describe(&finding, &actions, true), session.input(&actions)),
            None if depends_on_load => {
                self.summary.unconfirmed += 1;
                return Ok(());
            }
            None => (session.describe(finding, actions, false), session.input(actions)),
        };
        self.store.save(&saved, &input)?;
        self.found.insert(id, Found { saved, times: 1, new: true });
        Ok(())
    }

    fn finish(self, took: Duration) -> Result<Summary> {
        if self.reach.sessions > 0 && !self.reach.acted() && self.found.is_empty() {
            bail!("found nothing to click or to type in on {}, so nothing was tested", self.reach.pages.iter().next().map_or("the page", |p| p));
        }
        let notes = if self.reach.sessions > 0 { self.reach.notes() } else { vec!["stopped before the first session ended".into()] };
        Ok(Summary { corpus: self.reach.sessions, seconds: took.as_secs_f64(), notes, failures: self.found.into_values().collect(), ..self.summary })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_when_later_sessions_began_somewhere_else() {
        let mut reach = Reach { starts: [("/account".to_string(), 1)].into(), ..Reach::default() };
        assert!(!reach.notes().join("\n").contains("began"));
        reach.starts.insert("/login".into(), 5);
        assert!(reach.notes().join("\n").contains("not all sessions began on the same page: /account (1), /login (5)"));
    }
}
