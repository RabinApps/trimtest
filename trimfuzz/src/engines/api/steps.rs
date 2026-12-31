//! A failure as it is saved: the requests that lead to it, and how to send them again to a server that gives other ids.
use super::access::Flow;
use super::host::{Answer, Host, Seen};
use super::http::Request;
use super::secrets::{percent, unpercent, Who};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// More than this is no longer a help to anyone.
const MAX_STEPS: usize = 12;

/// The `input` file of a failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Case {
    Requests(Requests),
    Access(Box<Flow>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Requests {
    /// What the last request does, as the spec calls it.
    pub operation: String,
    /// The last one fails. The ones before it prepare that.
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    #[serde(flatten)]
    pub request: Request,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<Take>,
}

/// A value in a request that came from an earlier answer, such as the id of what was made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Take {
    /// The step, counted from 0.
    pub from: usize,
    /// Where in its answer, as a JSON pointer.
    pub pointer: String,
    /// What it was, to be replaced by what it is this time.
    pub value: String,
}

impl Case {
    pub fn of(operation: &str, steps: Vec<Step>) -> Case {
        Case::Requests(Requests { operation: operation.into(), steps })
    }
}

/// Every text and number in a JSON value, with its pointer.
pub fn scalars(value: &Value) -> Vec<(String, String)> {
    fn walk(value: &Value, at: &str, out: &mut Vec<(String, String)>) {
        match value {
            Value::Object(o) => o.iter().for_each(|(k, v)| walk(v, &format!("{at}/{}", k.replace('~', "~0").replace('/', "~1")), out)),
            Value::Array(a) => a.iter().enumerate().for_each(|(i, v)| walk(v, &format!("{at}/{i}"), out)),
            _ => out.extend(text_of(value).map(|t| (at.to_string(), t))),
        }
    }
    let mut out = Vec::new();
    walk(value, "", &mut out);
    out
}

/// A text or a number as it stands in a path.
pub fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The parts of a request that can name something: pieces of the path, values in the query, and longer values in the body.
fn names(request: &Request) -> BTreeSet<String> {
    let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
    let parts = path.split('/').chain(query.split('&').filter_map(|p| p.split_once('=').map(|(_, v)| v)));
    let mut all: BTreeSet<String> = parts.map(unpercent).filter(|p| !p.is_empty()).collect();
    // A short value in a body is an amount or a word far more often than an id.
    let body = serde_json::from_slice(&request.body).map(|v| scalars(&v)).unwrap_or_default();
    all.extend(body.into_iter().map(|(_, v)| v).filter(|v| v.len() >= 4));
    all
}

/// How far back to look for what a request depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Alone,
    /// The requests whose answers gave a value that it uses, or that is in its answer.
    Makers,
    /// Those, and the ones that changed the same things.
    Changes,
    /// The latest ones that changed anything.
    Recent,
}

/// The request at `at`, after the earlier ones that it may depend on.
pub fn steps_to(past: &[&Seen], at: usize, reach: Reach) -> Vec<Step> {
    let mut chosen = match reach {
        Reach::Alone => BTreeSet::new(),
        Reach::Makers | Reach::Changes => related(past, at, reach == Reach::Changes),
        Reach::Recent => (0..at).filter(|i| changes_something(past[*i])).collect(),
    };
    chosen.insert(at);
    let chosen: Vec<usize> = chosen.into_iter().rev().take(MAX_STEPS).rev().collect();
    let step = |(n, i): (usize, &usize)| {
        let take = |name: String| {
            let find = |(from, j): (usize, &usize)| made(past[*j]).into_iter().find(|(_, v)| *v == name).map(|(pointer, value)| Take { from, pointer, value });
            chosen[..n].iter().enumerate().rev().find_map(find)
        };
        Step { takes: names(&past[*i].request).into_iter().filter_map(take).collect(), request: past[*i].request.clone() }
    };
    chosen.iter().enumerate().map(step).collect()
}

fn changes_something(seen: &Seen) -> bool {
    !seen.request.is_safe() && matches!(&seen.answer, Answer::Got(r) if r.is_ok())
}

/// The values in the answer of a request that made or changed something.
fn made(seen: &Seen) -> Vec<(String, String)> {
    match &seen.answer {
        Answer::Got(r) if changes_something(seen) => r.json().map(|v| scalars(&v)).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn related(past: &[&Seen], at: usize, with_changes: bool) -> BTreeSet<usize> {
    let mut chosen = BTreeSet::new();
    let mut open = vec![at];
    while let Some(i) = open.pop() {
        let mut names = names(&past[i].request);
        if let Answer::Got(r) = &past[i].answer {
            // A list shows what was made before. Short values are in too many answers to mean anything.
            let shown = r.json().filter(|_| past[i].request.is_safe()).map(|v| scalars(&v)).unwrap_or_default();
            names.extend(shown.into_iter().map(|(_, v)| v).filter(|v| v.len() >= 8));
        }
        for name in names {
            let Some(maker) = (0..i).rev().find(|j| made(past[*j]).iter().any(|(_, v)| *v == name)) else { continue };
            if chosen.insert(maker) {
                open.push(maker);
            }
            if with_changes {
                let same = |j: &usize| changes_something(past[*j]) && past[*j].request.path.split(['/', '?']).any(|p| unpercent(p) == name);
                chosen.extend((maker + 1..i).filter(same));
            }
        }
    }
    chosen
}

impl Requests {
    /// Sends every request, and gives what came of the last one, or of an earlier one that already broke the server.
    pub fn run(&self, host: &mut Host) -> Result<Seen> {
        let mut answers: Vec<Option<Value>> = Vec::new();
        let last = self.steps.len() - 1;
        for step in &self.steps {
            let mut request = step.request.clone();
            for take in &step.takes {
                let now = answers.get(take.from).and_then(Option::as_ref).and_then(|a| a.pointer(&take.pointer)).and_then(text_of);
                if let Some(now) = now.filter(|now| *now != take.value) {
                    replace(&mut request, &take.value, &now);
                }
            }
            let seen = host.send(&request, Who::User)?;
            match &seen.answer {
                Answer::Got(r) if answers.len() < last => answers.push(r.json()),
                _ => return Ok(seen),
            }
        }
        unreachable!("the last step returns")
    }
}

/// Puts another value wherever the old one stands by itself.
fn replace(request: &mut Request, old: &str, new: &str) {
    let swap = |part: &str| if unpercent(part) == old { percent(new) } else { part.to_string() };
    let (path, query) = request.path.split_once('?').map_or((request.path.as_str(), None), |(p, q)| (p, Some(q)));
    let mut changed = path.split('/').map(swap).collect::<Vec<_>>().join("/");
    if let Some(query) = query {
        let pair = |p: &str| p.split_once('=').map_or(p.to_string(), |(k, v)| format!("{k}={}", swap(v)));
        changed += &format!("?{}", query.split('&').map(pair).collect::<Vec<_>>().join("&"));
    }
    request.path = changed;
    if let Ok(mut body) = serde_json::from_slice::<Value>(&request.body) {
        if replace_in(&mut body, old, new) {
            request.body = body.to_string().into_bytes();
        }
    }
}

fn replace_in(value: &mut Value, old: &str, new: &str) -> bool {
    match value {
        Value::Object(o) => o.values_mut().map(|v| replace_in(v, old, new)).filter(|changed| *changed).count() > 0,
        Value::Array(a) => a.iter_mut().map(|v| replace_in(v, old, new)).filter(|changed| *changed).count() > 0,
        _ if text_of(value).as_deref() == Some(old) => {
            let number = value.is_number().then(|| new.parse::<serde_json::Number>().ok()).flatten();
            *value = number.map_or_else(|| new.into(), Value::Number);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::http::Response;
    use super::*;
    use std::time::Duration;

    fn seen(method: &str, path: &str, body: &str, answer: &str) -> Seen {
        let request = Request { method: method.into(), path: path.into(), headers: Vec::new(), body: body.into() };
        Seen { request, answer: Answer::Got(Response::new(200, answer)), took: Duration::ZERO, said: String::new() }
    }

    #[test]
    fn finds_the_requests_that_a_failure_depends_on() {
        let past = [
            seen("POST", "/shops", "{}", r#"{"id": 31}"#),
            seen("POST", "/items", r#"{"shop": 1, "name": "other"}"#, r#"{"id": "bb"}"#),
            seen("POST", "/shops/31/items", "{}", r#"{"data": {"id": "a/a"}}"#),
            seen("GET", "/shops/31/items/a%2Fa", "", r#"{"id": "a/a"}"#),
            seen("DELETE", "/shops/31/items/a%2Fa", "", ""),
            seen("POST", "/buy?item=a%2Fa", "{}", "no"),
        ];
        let past: Vec<&Seen> = past.iter().collect();
        let steps = steps_to(&past, 5, Reach::Changes);
        let paths: Vec<&str> = steps.iter().map(|s| s.request.path.as_str()).collect();
        assert_eq!(paths, ["/shops", "/shops/31/items", "/shops/31/items/a%2Fa", "/buy?item=a%2Fa"]);
        let takes: Vec<Vec<(usize, &str)>> = steps.iter().map(|s| s.takes.iter().map(|t| (t.from, t.pointer.as_str())).collect()).collect();
        assert_eq!(takes, [vec![], vec![(0, "/id")], vec![(0, "/id"), (1, "/data/id")], vec![(1, "/data/id")]]);
        assert_eq!([Reach::Alone, Reach::Makers, Reach::Recent].map(|r| steps_to(&past, 5, r).len()), [1, 3, 5]);
    }

    #[test]
    fn a_new_id_goes_where_the_old_one_was() {
        let mut r = seen("PUT", "/items/7/77?after=7&x", r#"{"item": 7, "name": "7", "count": 77}"#, "").request;
        replace(&mut r, "7", "8 9");
        assert_eq!(r.path, "/items/8%209/77?after=8%209&x");
        assert_eq!(serde_json::from_slice::<Value>(&r.body).unwrap(), serde_json::json!({"item": "8 9", "name": "8 9", "count": 77}));
    }
}
