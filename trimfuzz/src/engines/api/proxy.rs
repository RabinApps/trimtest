//! Stands between Schemathesis and the server. So Schemathesis never sees a secret, every request is known in its order,
//! and a server that breaks is started again while the run goes on.
use super::host::{Answer, Host, Seen};
use super::http::{from_hex, header, receive, Request, Response};
use super::secrets::Who;
use super::steps::{steps_to, Case, Reach};
use crate::oracle::{Failure, Kind};
use crate::store::{hash, id_of};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::net::{TcpListener, TcpStream};
use std::process::ExitStatus;
use std::time::{Duration, Instant};
use trimtest_core::proc::Group;

/// The requests that a failure is searched for what it depends on.
const MAX_PAST: usize = 2000;
/// After this many crashes or hangs an operation is left out, or the rest of the run would go into starting the server.
pub const MAX_BROKEN: u32 = 3;
/// How many accepted requests of an operation are kept for the checks with a second user.
const MAX_ACCEPTED: usize = 8;
/// Headers that belong to one connection, or to Schemathesis.
const OWN_HEADERS: [&str; 8] = ["host", "connection", "content-length", "transfer-encoding", "accept-encoding", "user-agent", CASE, OPERATION];
const CASE: &str = "x-schemathesis-testcaseid";
const OPERATION: &str = "x-trimfuzz-operation";

/// One operation of the spec.
#[derive(Debug, Clone, Deserialize)]
pub struct Operation {
    /// Such as `GET /items/{id}`, or `Query.item` in GraphQL.
    pub label: String,
    pub method: String,
    pub path: String,
    /// The spec asks for sign-in.
    pub secured: bool,
}

/// What Schemathesis read in the spec.
#[derive(Debug, Default, Deserialize)]
pub struct Described {
    pub operations: Vec<Operation>,
    /// Why it could not use the others.
    pub invalid: Vec<String>,
}

/// A failure seen in the run, not confirmed yet.
pub struct Candidate {
    pub failure: Failure,
    /// Ways to make it happen again, the shortest first.
    pub cases: Vec<Case>,
    pub size: usize,
    /// The size of all requests that it seems to need.
    pub effort: usize,
    pub ms: u64,
    pub output: String,
    pub times: u64,
}

/// A failure that Schemathesis found in an answer.
#[derive(Debug, Deserialize)]
pub struct Reported {
    code: String,
    title: String,
    text: String,
    /// The part of the spec that the answer breaks.
    schema: Option<String>,
    keyword: String,
}

#[derive(Deserialize)]
struct Failed {
    case: String,
    failures: Vec<Reported>,
}

/// One line of the log.
#[derive(Serialize)]
struct Line<'a> {
    input: String,
    operation: &'a str,
    method: &'a str,
    path: String,
    body: String,
    size: usize,
    result: String,
    ms: u64,
}

/// What a run gathers.
#[derive(Default)]
pub struct Record {
    pub spec: Described,
    pub found: BTreeMap<String, Candidate>,
    /// Requests that each operation accepted, the smallest first.
    pub accepted: HashMap<String, Vec<Request>>,
    /// Crashes, hangs and the like, for each operation.
    pub broken: BTreeMap<String, u32>,
    pub sent: u64,
    /// Answers that asked for a (better) sign-in.
    pub denied: u64,
    pub refused: u64,
    /// The server ended, and the config does not say how to start it.
    pub lost: bool,
    /// No request used an earlier answer, because the spec shows no way to.
    pub alone: bool,
    past: VecDeque<(String, String, Seen)>,
}

pub struct Proxy<'h, 'a> {
    host: &'h mut Host<'a>,
    listener: TcpListener,
    log: Option<BufWriter<File>>,
    pub record: Record,
}

impl<'h, 'a> Proxy<'h, 'a> {
    pub fn new(host: &'h mut Host<'a>, log: Option<BufWriter<File>>) -> Result<Proxy<'h, 'a>> {
        let listener = TcpListener::bind("127.0.0.1:0").context("cannot listen on this computer")?;
        listener.set_nonblocking(true)?;
        Ok(Proxy { host, listener, log, record: Record::default() })
    }

    pub fn url(&self) -> Result<String> {
        Ok(format!("http://{}", self.listener.local_addr()?))
    }

    pub fn is_stopped(&self) -> bool {
        self.host.stopped()
    }

    /// Passes requests on until the program that sends them ends. `None` when it had to be ended.
    pub fn serve(&mut self, program: &mut Group, deadline: Instant) -> Result<Option<ExitStatus>> {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => self.handle(stream)?,
                Err(_) => {
                    if let Some(status) = program.try_wait()? {
                        return Ok(Some(status));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            if self.record.lost || self.host.stopped() || Instant::now() >= deadline {
                program.kill_tree();
                return Ok(None);
            }
        }
    }

    fn handle(&mut self, mut stream: TcpStream) -> Result<()> {
        stream.set_nonblocking(false)?;
        let host = &*self.host;
        let Ok(mut request) = receive(&stream, Instant::now() + Duration::from_secs(10), &mut || !host.stopped()) else { return Ok(()) };
        if let Some(what) = request.path.strip_prefix("/.trimfuzz/") {
            match what {
                "operations" => self.record.spec = serde_json::from_slice(&request.body)?,
                _ => self.reported(&serde_json::from_slice(&request.body)?),
            }
            Response::new(200, "").send(&mut stream);
            return Ok(());
        }
        let take = |name| header(&request.headers, name).map(str::to_string);
        let (case, operation) = (take(CASE).unwrap_or_default(), take(OPERATION));
        request.headers.retain(|(n, _)| !OWN_HEADERS.iter().any(|o| n.eq_ignore_ascii_case(o)));
        match operation.and_then(|o| String::from_utf8(from_hex(&o)?).ok()) {
            Some(operation) => self.fuzzed(&operation, case, request)?,
            // Schemathesis reads the spec.
            None => match self.host.send(&request, Who::User)?.answer {
                Answer::Got(response) => response,
                other => Response::new(502, &format!("the server gave no answer: {other:?}")),
            },
        }
        .send(&mut stream);
        Ok(())
    }

    /// Sends a made-up request on, and gives what Schemathesis gets for it.
    fn fuzzed(&mut self, operation: &str, case: String, request: Request) -> Result<Response> {
        if request.size() > self.host.max_input() {
            self.record.refused += 1;
            return Ok(Response::new(413, "larger than `max_input`"));
        }
        if self.record.broken.get(operation).is_some_and(|n| *n >= MAX_BROKEN) {
            return Ok(Response::new(503, "trimfuzz leaves this operation out"));
        }
        let mut seen = match self.host.send(&request, Who::User) {
            Err(_) if self.host.stopped() => return Ok(Response::new(503, "stopped")),
            seen => seen?,
        };
        if seen.answer == Answer::WasGone {
            self.blame_the_last()?;
            if self.record.lost {
                return Ok(Response::new(503, "the server ended"));
            }
            seen = self.host.send(&request, Who::User)?;
        }
        self.record.sent += 1;
        let failure = self.host.judge(operation, &seen);
        self.note(operation, &seen, failure.as_ref())?;
        let answer = seen.answer.clone();
        self.remember(operation, case, seen);
        if let Some(failure) = failure {
            self.record.add(failure, operation, self.record.past.len() - 1, None);
        }
        match answer {
            Answer::Got(response) => Ok(response),
            // It answers other requests, so it needs no new start.
            Answer::Nothing => Ok(Response::new(502, "the server closed the connection")),
            _ => {
                self.broke(operation)?;
                Ok(Response::new(503, "the server broke"))
            }
        }
    }

    fn remember(&mut self, operation: &str, case: String, seen: Seen) {
        if let Answer::Got(r) = &seen.answer {
            self.record.denied += u64::from(matches!(r.status, 401 | 403));
            if r.is_ok() {
                let accepted = self.record.accepted.entry(operation.into()).or_default();
                if !accepted.contains(&seen.request) {
                    accepted.push(seen.request.clone());
                    accepted.sort_by_key(Request::size);
                    accepted.truncate(MAX_ACCEPTED);
                }
            }
        }
        self.record.past.push_back((operation.into(), case, seen));
        if self.record.past.len() > MAX_PAST {
            self.record.past.pop_front();
        }
    }

    /// The server was already gone when a request came. The one before it is what ended it.
    fn blame_the_last(&mut self) -> Result<()> {
        let last = self.record.past.len().checked_sub(1).context("the server went away before the first request")?;
        let (operation, seen) = (self.record.past[last].0.clone(), &mut self.record.past[last].2);
        seen.answer = Answer::Ended;
        if let Some(failure) = self.host.judge(&operation, &self.record.past[last].2) {
            self.record.add(failure, &operation, last, None);
        }
        self.broke(&operation)
    }

    fn broke(&mut self, operation: &str) -> Result<()> {
        *self.record.broken.entry(operation.into()).or_default() += 1;
        if self.host.is_ours() {
            return self.host.start();
        }
        self.record.lost = self.host.start().is_err();
        Ok(())
    }

    fn reported(&mut self, failed: &Failed) {
        let Some(at) = self.record.past.iter().rposition(|(_, case, _)| *case == failed.case) else { return };
        let (operation, _, seen) = &self.record.past[at];
        let operation = operation.clone();
        let Answer::Got(response) = &seen.answer else { return };
        let status = response.status;
        for r in &failed.failures {
            if let Some(failure) = r.failure(&operation, status) {
                self.record.add(failure, &operation, at, Some(&r.text));
            }
        }
    }

    fn note(&mut self, operation: &str, seen: &Seen, failure: Option<&Failure>) -> Result<()> {
        let Some(log) = &mut self.log else { return Ok(()) };
        let request = &seen.request;
        let status = if let Answer::Got(r) = &seen.answer { r.status.to_string() } else { String::new() };
        let body: String = String::from_utf8_lossy(&request.body).chars().take(1000).collect();
        let line = Line {
            input: hash(&serde_json::to_vec(request)?),
            operation,
            method: &request.method,
            path: self.host.secrets.hide(&request.path),
            body: self.host.secrets.hide_all(&body),
            size: request.size(),
            result: failure.map_or(status, id_of),
            ms: seen.took.as_millis() as u64,
        };
        serde_json::to_writer(&mut *log, &line)?;
        log.write_all(b"\n")?;
        Ok(())
    }
}

impl Reported {
    /// A failure with a signature that is the same for every request that shows it. `None` when it is reported otherwise.
    pub fn failure(&self, operation: &str, status: u16) -> Option<Failure> {
        // GraphQL answers its errors with 200.
        if self.code == "ST113" {
            return Some(Failure { kind: Kind::Server, signature: format!("{operation} answered with a GraphQL error") });
        }
        if status >= 500 || self.code == "ST101" {
            return None;
        }
        let shared = self.schema.as_deref().filter(|s| s.starts_with("/components/") || s.starts_with("/definitions/"));
        let signature = match (shared, &self.schema) {
            // One wrong field of a shared schema is one bug, however many operations answer with it.
            (Some(schema), _) => format!("answer breaks {schema}"),
            (None, Some(schema)) => format!("{operation} answered {status}, which breaks {schema}"),
            // A field too many and a missing one are two bugs. For one field, `format` and `pattern` are the same bug.
            (None, None) if !self.keyword.is_empty() => format!("{operation} answered {status}, which breaks `{}` of the spec", self.keyword),
            (None, None) => format!("{operation} answered {status}: {}", self.title.to_lowercase()),
        };
        Some(Failure { kind: Kind::Spec, signature })
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

impl Record {
    /// Counts a failure, and keeps the smallest way to it, with the requests that it needs.
    fn add(&mut self, failure: Failure, operation: &str, at: usize, why: Option<&str>) {
        let id = id_of(&failure);
        let known = self.found.get_mut(&id).map(|c| {
            c.times += 1;
            (c.times, c.effort)
        });
        let seen = &self.past[at].2;
        let size = seen.request.size();
        if known.is_some_and(|(_, effort)| effort <= size) {
            return;
        }
        let past: Vec<&Seen> = self.past.iter().map(|(_, _, s)| s).collect();
        let makers = steps_to(&past, at, Reach::Makers);
        let effort = makers.iter().map(|s| s.request.size()).sum();
        if known.is_some_and(|(_, least)| least <= effort) {
            return;
        }
        let mut cases = vec![Case::of(operation, steps_to(&past, at, Reach::Alone)), Case::of(operation, makers)];
        cases.extend([Reach::Changes, Reach::Recent].map(|r| Case::of(operation, steps_to(&past, at, r))));
        cases.dedup();
        let ms = seen.took.as_millis() as u64;
        self.found.insert(id, Candidate { failure, cases, size, effort, ms, output: show(seen, why), times: known.map_or(1, |(times, _)| times) });
    }
}

/// A request and its answer, for a person to read.
pub fn show(seen: &Seen, why: Option<&str>) -> String {
    let short = |b: &[u8]| {
        let text = String::from_utf8_lossy(b);
        let cut: String = text.chars().take(1000).collect();
        if cut.len() < text.len() {
            cut + " ..."
        } else {
            cut
        }
    };
    let mut out = format!("{} {}\n{}\n\n", seen.request.method, short(seen.request.path.as_bytes()), short(&seen.request.body));
    out += &match &seen.answer {
        Answer::Got(r) => format!("answer: {}\n{}\n", r.status, short(&r.body)),
        Answer::Nothing => "the connection was closed without an answer\n".into(),
        Answer::Late => format!("no answer in {:.1} s\n", seen.took.as_secs_f64()),
        Answer::TooMuchMemory => "the server used too much memory, and was ended\n".into(),
        Answer::Ended | Answer::WasGone => "the server ended\n".into(),
    };
    if let Some(why) = why {
        out += &format!("\n{why}\n");
    }
    if !seen.said.trim().is_empty() {
        let skip = seen.said.chars().count().saturating_sub(2000);
        out += &format!("\nthe server wrote:\n{}\n", seen.said.chars().skip(skip).collect::<String>().trim());
    }
    out
}
