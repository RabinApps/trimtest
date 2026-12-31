//! Whether someone else can read or change what a user made.
//!
//! An answer of 200 alone proves nothing: many servers give one and do nothing, or show something else. So the first user
//! makes something new, the other one tries to read or change it, and the first user looks at it before and after. The same
//! is done first with only the first user, to know what a success looks like.
use super::host::{Answer, Host, Seen};
use super::http::{Request, Response};
use super::proxy::{show, Candidate, Operation, Record};
use super::secrets::{percent, Who};
use super::steps::{scalars, text_of, Case};
use crate::oracle::{Failure, Kind};
use crate::store::id_of;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// Stands for the id of the thing in a path. A real path has no braces.
const ID: &str = "{id}";
/// Time in which what changes by itself, such as a clock, shows that it does.
const PAUSE: Duration = Duration::from_millis(300);

/// One check, which is also what is saved when it fails.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flow {
    pub operation: String,
    pub who: Who,
    /// Requests that make the thing. The next one is used when the server refuses one, for example as a duplicate.
    make: Vec<Request>,
    /// Where the answer has its id, as a JSON pointer.
    id: String,
    /// What the other one tries.
    act: Request,
    /// How the first user looks at the thing.
    view: Request,
    /// The list that the thing is in, if there is one.
    list: Option<Request>,
}

/// The answer to an act, and the fields that it changed.
type Effect = (Seen, BTreeSet<String>);

enum Verdict {
    Fails(Box<Seen>, &'static str),
    Refused,
    /// Everyone may see it, by design.
    Public,
    /// It could not be checked, and why.
    Unknown(&'static str),
}

/// What the checks gave.
#[derive(Default)]
pub struct Checked {
    pub found: Vec<Candidate>,
    pub notes: Vec<String>,
}

/// Runs every check that the spec and the accepted requests allow, until `deadline`.
pub fn check_all(host: &mut Host, record: &Record, whos: &[Who], deadline: Instant) -> Result<Checked> {
    let mut checked = Checked::default();
    let (mut done, mut unknown) = (0, BTreeSet::new());
    for (make, items) in groups(&record.spec.operations) {
        let Some(bodies) = record.accepted.get(&make.label) else {
            unknown.insert(format!("{}: no request to make one was accepted", make.label));
            continue;
        };
        let group = Group { make, items: &items, bodies, record };
        for item in &items {
            for who in whos.iter().filter(|w| **w != Who::Nobody || item.secured) {
                if Instant::now() >= deadline || host.stopped() {
                    unknown.insert("the rest: the time was over".into());
                    break;
                }
                match group.check(host, item, *who)? {
                    Checks::Unknown(why) => drop(unknown.insert(format!("{}: {why}", item.label))),
                    Checks::Fine => done += 1,
                    Checks::Fails(candidate) => {
                        done += 1;
                        checked.found.push(*candidate);
                        // The other user is one of those who can do it without signing in. That is one bug.
                        break;
                    }
                }
            }
        }
    }
    checked.notes.push(format!("{done} checks of what others can read or change"));
    checked.notes.extend(unknown.into_iter().map(|u| format!("access not checked for {u}")));
    if whos.contains(&Who::OtherUser) && !is_signed_in(host, record)? {
        checked.notes.push("the server refused every request of `other_user` with 401 or 403, so the checks with that user prove nothing".into());
    }
    Ok(checked)
}

/// Operations that make something, each with those that work on one such thing: `POST /items`, and all at `/items/{id}`.
fn groups(operations: &[Operation]) -> Vec<(&Operation, Vec<&Operation>)> {
    let makers = operations.iter().filter(|o| o.method == "POST");
    let with_items = makers.map(|m| (m, operations.iter().filter(|o| rest_of(m, o).is_some()).collect::<Vec<_>>()));
    with_items.filter(|(_, items)| !items.is_empty()).collect()
}

/// What follows the id in the path of an operation on one thing: nothing for `/items/{id}`, `/pay` for `/items/{id}/pay`.
fn rest_of<'o>(make: &Operation, item: &'o Operation) -> Option<&'o str> {
    let after = item.path.strip_prefix(make.path.trim_end_matches('/'))?.strip_prefix("/{")?;
    let (_, rest) = after.split_once('}')?;
    ((rest.is_empty() || rest.starts_with('/')) && !rest.contains('{')).then_some(rest)
}

/// What is known about one kind of thing.
struct Group<'r> {
    make: &'r Operation,
    items: &'r [&'r Operation],
    /// Accepted requests that make one.
    bodies: &'r [Request],
    record: &'r Record,
}

enum Checks {
    Fine,
    Fails(Box<Candidate>),
    Unknown(&'static str),
}

const NO_EFFECT: &str = "its effect cannot be seen";

impl Group<'_> {
    /// Tries the requests that the operation accepted, until one has an effect to go by. One can set what is there already.
    fn check(&self, host: &mut Host, item: &Operation, who: Who) -> Result<Checks> {
        let mut result = Checks::Unknown("no request to it was accepted");
        for act in self.acts(item) {
            let flow = match self.plan(host, item, act, who)? {
                Ok(flow) => flow,
                Err(why) => return Ok(Checks::Unknown(why)),
            };
            result = match flow.run(host)? {
                Verdict::Unknown(why) => Checks::Unknown(why),
                Verdict::Refused | Verdict::Public => Checks::Fine,
                Verdict::Fails(seen, why) => Checks::Fails(Box::new(flow.candidate(&seen, why))),
            };
            if !matches!(result, Checks::Unknown(NO_EFFECT)) {
                break;
            }
        }
        Ok(result)
    }

    /// The path of the things, as it was sent, and that of an operation on one of them.
    fn path(&self, item: Option<&Operation>) -> String {
        let base = path_of(&self.bodies[0]);
        item.map_or(base.to_string(), |o| format!("{base}/{ID}{}", rest_of(self.make, o).unwrap_or_default()))
    }

    fn acts(&self, item: &Operation) -> Vec<Request> {
        let path = self.path(Some(item));
        if matches!(item.method.as_str(), "GET" | "DELETE") {
            return vec![Request { method: item.method.clone(), ..Request::get(&path) }];
        }
        let accepted = self.record.accepted.get(&item.label).into_iter().flatten();
        let moved = |r: &Request| Request { path: path.clone() + r.path.find('?').map_or("", |at| &r.path[at..]), ..r.clone() };
        accepted.map(moved).collect()
    }

    fn plan(&self, host: &mut Host, item: &Operation, act: Request, who: Who) -> Result<Result<Flow, &'static str>> {
        let own_view = self.items.iter().find(|o| o.method == "GET" && rest_of(self.make, o) == Some(""));
        let list = self.record.spec.operations.iter().find(|o| o.method == "GET" && o.path == self.make.path).map(|_| Request::get(&self.path(None)));
        let view = match (own_view, &list) {
            _ if item.method == "GET" => act.clone(),
            (Some(o), _) => Request::get(&self.path(Some(o))),
            (None, Some(list)) => list.clone(),
            _ => return Ok(Err("the spec has no way to look at the result")),
        };
        // Requests to the same place only: another path makes something in another place.
        let make = self.bodies.iter().filter(|b| path_of(b) == self.path(None)).cloned().collect();
        let mut flow = Flow { operation: item.label.clone(), who, make, id: String::new(), act, view, list };
        let Some(answer) = flow.made(host)? else { return Ok(Err("nothing could be made")) };
        let name = item.path[..item.path.find('}').unwrap_or(0)].rsplit('{').next().unwrap_or_default();
        for (pointer, value) in ids(&answer, name) {
            // One that the server does not know must look different, or any text would pass for an id.
            if succeeds(host, &flow.view, &value)?.is_some() && (!flow.view.path.contains(ID) || succeeds(host, &flow.view, "0000trimfuzz0000")?.is_none()) {
                flow.id = pointer;
                return Ok(Ok(flow));
            }
        }
        Ok(Err("the user who made one cannot get it with an id from the answer"))
    }
}

fn path_of(request: &Request) -> &str {
    request.path.split('?').next().unwrap_or_default().trim_end_matches('/')
}

/// Values that could be the id of what was made, the likeliest first.
fn ids(answer: &Value, parameter: &str) -> Vec<(String, String)> {
    let mut all: Vec<_> = scalars(answer).into_iter().filter(|(p, v)| p.matches('/').count() <= 2 && v.len() <= 200).collect();
    let unlikely = |pointer: &str| {
        let key = pointer.rsplit('/').next().unwrap_or_default().to_lowercase();
        let rank = [parameter.to_lowercase().as_str(), "id", "_id", "uuid"].iter().position(|n| *n == key);
        rank.unwrap_or(if key.ends_with("id") { 4 } else { 5 }) * 10 + pointer.matches('/').count()
    };
    all.sort_by_key(|(p, _)| unlikely(p));
    all.truncate(6);
    all
}

fn with_id(request: &Request, id: &str) -> Request {
    Request { path: request.path.replace(ID, &percent(id)), ..request.clone() }
}

fn accepted(seen: &Seen) -> Option<&Response> {
    match &seen.answer {
        Answer::Got(r) if r.is_ok() => Some(r),
        _ => None,
    }
}

/// The answer to the first user, when there is one that is a success.
fn succeeds(host: &mut Host, request: &Request, id: &str) -> Result<Option<Response>> {
    send(host, &with_id(request, id), Who::User).map(|s| accepted(&s).cloned())
}

/// Sends a request, and starts the server again when that broke it.
fn send(host: &mut Host, request: &Request, who: Who) -> Result<Seen> {
    let seen = host.send(request, who)?;
    if !matches!(seen.answer, Answer::Got(_) | Answer::Nothing) {
        host.start()?;
    }
    Ok(seen)
}

/// Whether the second user gets anything at all.
fn is_signed_in(host: &mut Host, record: &Record) -> Result<bool> {
    let mut asked = false;
    for request in record.accepted.values().filter_map(|a| a.iter().find(|r| r.is_safe())) {
        asked = true;
        if !matches!(send(host, request, Who::OtherUser)?.answer, Answer::Got(r) if matches!(r.status, 401 | 403)) {
            return Ok(true);
        }
    }
    Ok(!asked)
}

/// What the first user sees of a thing. A missing one is a view too: that is what a deletion looks like.
#[derive(PartialEq)]
struct View(Option<Vec<(String, String)>>);

impl View {
    fn of(response: Option<&Response>, id: &str) -> View {
        let everything = |value: Value| match value {
            // In a list, only the entry of the thing counts. Others can come and go.
            Value::Array(all) => all.into_iter().find(|e| scalars(e).iter().any(|(_, v)| v == id)),
            one => Some(one),
        };
        View(response.and_then(|r| match r.json() {
            Some(value) => everything(value).map(|v| flat(&v)),
            None => Some(vec![(String::new(), String::from_utf8_lossy(&r.body).into_owned())]),
        }))
    }

    /// The fields that differ. A thing that is there only once differs in all of them.
    fn changes(&self, other: &View) -> BTreeSet<String> {
        let (Some(a), Some(b)) = (&self.0, &other.0) else {
            return self.0.iter().chain(&other.0).flatten().map(|(p, _)| p.clone()).collect();
        };
        let missing = |x: &Vec<(String, String)>, y: &Vec<(String, String)>| x.iter().filter(|f| !y.contains(f)).map(|(p, _)| p.clone()).collect::<Vec<_>>();
        missing(a, b).into_iter().chain(missing(b, a)).collect()
    }
}

/// All fields, with empty ones too, unlike [`scalars`].
fn flat(value: &Value) -> Vec<(String, String)> {
    match value {
        Value::Object(o) if !o.is_empty() => o.iter().flat_map(|(k, v)| flat(v).into_iter().map(move |(p, t)| (format!("/{k}{p}"), t))).collect(),
        Value::Array(a) if !a.is_empty() => a.iter().enumerate().flat_map(|(i, v)| flat(v).into_iter().map(move |(p, t)| (format!("/{i}{p}"), t))).collect(),
        other => vec![(String::new(), other.to_string())],
    }
}

impl Flow {
    /// Makes a new thing as the first user, and gives the answer.
    fn made(&self, host: &mut Host) -> Result<Option<Value>> {
        for request in &self.make {
            if let Some(answer) = accepted(&send(host, request, Who::User)?).and_then(Response::json) {
                return Ok(Some(answer));
            }
        }
        Ok(None)
    }

    fn new_id(&self, host: &mut Host) -> Result<Option<String>> {
        Ok(self.made(host)?.and_then(|a| a.pointer(&self.id).and_then(text_of)))
    }

    fn look(&self, host: &mut Host, id: &str) -> Result<View> {
        Ok(View::of(succeeds(host, &self.view, id)?.as_ref(), id))
    }

    fn run(&self, host: &mut Host) -> Result<Verdict> {
        if self.act.method == "GET" {
            self.read(host)
        } else {
            self.change(host)
        }
    }

    fn read(&self, host: &mut Host) -> Result<Verdict> {
        let Some(id) = self.new_id(host)? else { return Ok(Verdict::Unknown("nothing could be made")) };
        let first = self.look(host, &id)?;
        std::thread::sleep(PAUSE);
        let second = self.look(host, &id)?;
        let restless = first.changes(&second);
        let steady = |view: View| view.0.map(|fields| fields.into_iter().filter(|(p, _)| !restless.contains(p)).collect::<Vec<_>>());
        let Some(own) = steady(second).filter(|f| !f.is_empty()) else { return Ok(Verdict::Unknown("the first user cannot read it")) };
        if own.iter().all(|(_, v)| v.trim_matches('"') == id) {
            return Ok(Verdict::Unknown("its answer holds nothing but the id"));
        }
        let get = with_id(&self.act, &id);
        let gets_it = |seen: &Seen| steady(View::of(accepted(seen), &id)).as_ref() == Some(&own);
        let seen = send(host, &get, self.who)?;
        if !gets_it(&seen) {
            return Ok(Verdict::Refused);
        }
        if self.who == Who::Nobody {
            return Ok(Verdict::Fails(Box::new(seen), "read"));
        }
        if gets_it(&send(host, &get, Who::Nobody)?) {
            return Ok(Verdict::Public);
        }
        // What the server shows to the other user in a list is shared on purpose.
        if let Some(list) = &self.list {
            let listed = send(host, list, Who::OtherUser)?;
            if accepted(&listed).and_then(Response::json).is_some_and(|l| scalars(&l).iter().any(|(_, v)| *v == id)) {
                return Ok(Verdict::Unknown("the list shows everyone's, so they may be shared on purpose"));
            }
        }
        Ok(Verdict::Fails(Box::new(seen), "read"))
    }

    fn change(&self, host: &mut Host) -> Result<Verdict> {
        let (Some((_, own)), _) = self.attempt(host, Who::User)? else { return Ok(Verdict::Unknown("the first user cannot do it")) };
        if own.is_empty() {
            return Ok(Verdict::Unknown(NO_EFFECT));
        }
        match self.attempt(host, self.who)? {
            (Some((seen, changes)), _) if !changes.is_disjoint(&own) => Ok(Verdict::Fails(Box::new(seen), "change")),
            (_, false) => Ok(Verdict::Unknown("nothing could be made")),
            _ => Ok(Verdict::Refused),
        }
    }

    /// Makes something new and does the act on it. Gives the answer and the fields that changed, when the act was accepted,
    /// and whether there was anything to act on.
    fn attempt(&self, host: &mut Host, who: Who) -> Result<(Option<Effect>, bool)> {
        let Some(id) = self.new_id(host)? else { return Ok((None, false)) };
        let first = self.look(host, &id)?;
        std::thread::sleep(PAUSE);
        let before = self.look(host, &id)?;
        let seen = send(host, &with_id(&self.act, &id), who)?;
        if accepted(&seen).is_none() {
            return Ok((None, true));
        }
        let restless = first.changes(&before);
        let changes = before.changes(&self.look(host, &id)?).into_iter().filter(|p| !restless.contains(p)).collect();
        Ok((Some((seen, changes)), true))
    }

    /// Runs a saved check again.
    pub fn again(&self, host: &mut Host) -> Result<Option<Candidate>> {
        Ok(match self.run(host)? {
            Verdict::Fails(seen, why) => Some(self.candidate(&seen, why)),
            _ => None,
        })
    }

    fn candidate(&self, seen: &Seen, what: &str) -> Candidate {
        let who = if self.who == Who::Nobody { "anyone, without signing in," } else { "another user" };
        let failure = Failure { kind: Kind::Access, signature: format!("{}: {who} can {what} what a user made", self.operation) };
        let output = show(seen, Some(&format!("{who} sent this request, for something that the first user had just made.")));
        Candidate { failure, cases: vec![Case::Access(Box::new(self.clone()))], size: seen.request.size(), effort: 0, ms: seen.took.as_millis() as u64, output, times: 1 }
    }
}

impl Candidate {
    pub fn id(&self) -> String {
        id_of(&self.failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn operation(label: &str) -> Operation {
        let (method, path) = label.split_once(' ').unwrap();
        Operation { label: label.into(), method: method.into(), path: path.into(), secured: true }
    }

    #[test]
    fn operations_on_one_thing_belong_to_the_one_that_makes_it() {
        let all = ["POST /a", "GET /a", "GET /a/{id}", "POST /a/{id}/pay", "GET /ab/{id}", "GET /a/{id}/b/{b}", "GET /a/{id}.json", "POST /a/{id}/b"].map(operation);
        let labels: Vec<(&str, Vec<&str>)> = groups(&all).into_iter().map(|(m, i)| (m.label.as_str(), i.iter().map(|o| o.label.as_str()).collect())).collect();
        assert_eq!(labels, [("POST /a", vec!["GET /a/{id}", "POST /a/{id}/pay", "POST /a/{id}/b"]), ("POST /a/{id}/b", vec!["GET /a/{id}/b/{b}"])]);
    }

    #[test]
    fn the_likeliest_id_comes_first() {
        let answer = serde_json::json!({"name": "x", "ownerId": 3, "data": {"id": 9}, "itemKey": "k"});
        let pointers: Vec<String> = ids(&answer, "itemKey").into_iter().map(|(p, _)| p).collect();
        assert_eq!(pointers, ["/itemKey", "/data/id", "/ownerId", "/name"]);
    }

    #[test]
    fn a_view_of_a_list_is_only_the_entry_of_the_thing() {
        let view = |text: &str| View::of(Some(&Response::new(200, text)), "7");
        assert!(view(r#"[{"id":7,"a":""}]"#).changes(&view(r#"[{"id":8},{"id":7,"a":""}]"#)).is_empty());
        assert_eq!(view(r#"[{"id":7,"a":""}]"#).changes(&view(r#"[{"id":7,"a":"b"}]"#)), BTreeSet::from(["/a".to_string()]));
        assert_eq!(view(r#"[{"id":7}]"#).changes(&view("[]")), BTreeSet::from(["/id".to_string()]));
    }
}
