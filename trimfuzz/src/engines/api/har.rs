//! Makes a rough OpenAPI spec from recorded traffic, for an API that has none. A HAR file is what browsers and their test
//! tools save. The result describes what was seen, not what is right, so answers are not compared with it.
use super::steps::scalars;
use crate::files::matching;
use crate::service::Address;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

/// More examples of one field add nothing.
const MAX_EXAMPLES: usize = 5;

#[derive(Deserialize)]
struct Har {
    log: Log,
}

#[derive(Deserialize)]
struct Log {
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    request: Asked,
    response: Answered,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asked {
    method: String,
    url: String,
    post_data: Option<Content>,
}

#[derive(Deserialize)]
struct Answered {
    status: i64,
    content: Option<Content>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Content {
    mime_type: String,
    text: Option<String>,
}

impl Content {
    fn json(&self) -> Option<Value> {
        serde_json::from_str(self.text.as_deref()?).ok()
    }
}

/// The path and the method of an operation.
type Label = (String, String);

/// Everything seen of one operation.
#[derive(Default)]
struct Samples {
    query: BTreeMap<String, Vec<Value>>,
    /// The same, with what was sent together.
    queries: Vec<Map<String, Value>>,
    json: Vec<Value>,
    forms: Vec<Value>,
    answers: BTreeMap<i64, Vec<Value>>,
    /// The values of each part of the path that differs.
    parameters: BTreeMap<String, Vec<Value>>,
}

/// What was recorded of each operation.
pub struct Traffic(BTreeMap<Label, Samples>);

/// Reads the recorded requests to the API at `url`.
pub fn read(root: &Path, patterns: &[String], url: &str) -> Result<Traffic> {
    let mut entries = Vec::new();
    for pattern in patterns {
        for file in matching(root, pattern).context("`har`")? {
            let har: Har = serde_json::from_slice(&std::fs::read(&file)?).with_context(|| format!("{} is not a HAR file", file.display()))?;
            entries.extend(har.log.entries);
        }
    }
    sort(&entries, url)
}

fn sort(entries: &[Entry], url: &str) -> Result<Traffic> {
    let address = Address::of(url)?;
    let base = path_of(url).trim_end_matches('/');
    let ours = |e: &&Entry| Address::of(&e.request.url).is_ok_and(|a| a == address) && path_of(&e.request.url).strip_prefix(base).is_some_and(|p| p.starts_with('/'));
    let entries: Vec<&Entry> = entries.iter().filter(ours).filter(|e| is_api(e)).collect();
    if entries.is_empty() {
        bail!("the recorded traffic has no API request to {url}");
    }
    let ids = known_ids(&entries);
    let mut operations: BTreeMap<Label, Samples> = BTreeMap::new();
    for e in entries {
        let (path, parameters) = template(&path_of(&e.request.url)[base.len()..], &ids);
        let samples = operations.entry((path, e.request.method.to_lowercase())).or_default();
        for (name, value) in parameters {
            samples.parameters.entry(name).or_default().push(typed(&value));
        }
        // A refused request says that the operation is there, and not what it wants.
        if e.response.status < 400 {
            samples.add(e);
        }
    }
    Ok(Traffic(operations))
}

impl Traffic {
    /// A rough OpenAPI spec.
    pub fn spec(&self) -> Value {
        let mut paths: Map<String, Value> = Map::new();
        for ((path, method), samples) in &self.0 {
            let mut operation = samples.operation();
            if method == "post" {
                samples.link(&mut operation, &self.0);
            }
            paths.entry(path.clone()).or_insert_with(|| json!({}))[method] = operation;
        }
        json!({ "openapi": "3.1.0", "info": { "title": "made from recorded traffic", "version": "0" }, "paths": paths })
    }

    /// What the server accepted, to send again as it is or a little different.
    pub fn accepted(&self) -> Value {
        let one = |((path, method), s): (&Label, &Samples)| {
            let bodies: Vec<&Value> = s.json.iter().chain(&s.forms).filter(|b| !has_secret(b)).collect();
            json!({ "path": path, "method": method, "body": bodies, "query": s.queries })
        };
        self.0.iter().map(one).collect()
    }
}

/// Whether a field has a name like that of a password.
fn is_secret(name: &str) -> bool {
    ["password", "passwd", "secret", "token"].iter().any(|s| name.to_lowercase().contains(s))
}

fn has_secret(body: &Value) -> bool {
    scalars(body).iter().any(|(pointer, _)| is_secret(pointer))
}

/// The path of a URL, without its query.
fn path_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = rest.find('/').map_or("/", |at| &rest[at..]);
    path.split(['?', '#']).next().unwrap_or(path)
}

/// Leaves out pages, scripts and pictures, and what the server does not have.
fn is_api(e: &Entry) -> bool {
    let mime = e.response.content.as_ref().map(|c| c.mime_type.to_lowercase()).unwrap_or_default();
    let file = ["html", "css", "javascript", "image/", "font", "video/", "audio/", "wasm"].iter().any(|m| mime.contains(m));
    let method = matches!(e.request.method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE");
    method && !matches!(e.response.status, 0 | 404 | 405) && !(e.request.method == "GET" && file)
}

/// Values that the API itself calls an id or a name, which in a path are data and not part of the address.
fn known_ids(entries: &[&Entry]) -> HashSet<String> {
    let is_name = |pointer: &str| {
        let key = pointer.rsplit('/').next().unwrap_or_default();
        key.ends_with("id") || key.ends_with("Id") || ["slug", "key", "code", "name", "username", "handle", "number"].contains(&key)
    };
    let answers = entries.iter().filter_map(|e| e.response.content.as_ref()?.json());
    answers.flat_map(|a| scalars(&a)).filter(|(p, v)| is_name(p) && v.len() >= 2).map(|(_, v)| v).collect()
}

fn looks_like_an_id(part: &str) -> bool {
    let digits = part.bytes().filter(u8::is_ascii_digit).count();
    let plain = part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    digits == part.len() || (plain && digits > 0 && part.len() >= 12)
}

/// `/shops/31/items/ab` as `/shops/{shop_id}/items/{item_id}`, with the values. Schemathesis goes by such names to see
/// which answer gives the id for which path.
fn template(path: &str, ids: &HashSet<String>) -> (String, Vec<(String, String)>) {
    let mut out: Vec<String> = Vec::new();
    let mut parameters: Vec<(String, String)> = Vec::new();
    for part in path.split('/') {
        let value = super::secrets::unpercent(part);
        if part.is_empty() || !(looks_like_an_id(&value) || ids.contains(&value)) {
            out.push(part.into());
            continue;
        }
        let before = out.last().map(|p| p.replace('-', "_")).filter(|p| !p.is_empty() && !p.starts_with('{'));
        let one = before.map_or(String::new(), |p| p.strip_suffix("ies").map_or_else(|| p.strip_suffix('s').unwrap_or(&p).to_string(), |s| format!("{s}y")) + "_");
        let mut name = one + "id";
        while parameters.iter().any(|(n, _)| *n == name) {
            name += "_2";
        }
        out.push(format!("{{{name}}}"));
        parameters.push((name, value));
    }
    (out.join("/"), parameters)
}

/// A value from a path or a form as the type that it looks like.
fn typed(text: &str) -> Value {
    match text {
        "true" => true.into(),
        "false" => false.into(),
        // Not `007`, and not a number too large for one.
        _ => text.parse::<i64>().ok().filter(|n| n.to_string() == text).map_or_else(|| text.into(), Value::from),
    }
}

fn pairs(text: &str) -> impl Iterator<Item = (String, Value)> + '_ {
    let clean = |t: &str| super::secrets::unpercent(&t.replace('+', " "));
    text.split('&').filter(|p| !p.is_empty()).map(move |p| p.split_once('=').unwrap_or((p, ""))).map(move |(k, v)| (clean(k), typed(&clean(v))))
}

impl Samples {
    fn add(&mut self, e: &Entry) {
        let query: Map<String, Value> = e.request.url.split_once('?').map(|(_, q)| q.split('#').next().unwrap_or(q)).into_iter().flat_map(pairs).collect();
        for (name, value) in &query {
            self.query.entry(name.clone()).or_default().push(value.clone());
        }
        if !query.is_empty() && !query.keys().any(|k| is_secret(k)) {
            self.queries.push(query);
        }
        if let Some(sent) = &e.request.post_data {
            if let Some(body) = sent.json() {
                self.json.push(body);
            } else if sent.mime_type.starts_with("application/x-www-form-urlencoded") {
                self.forms.push(Value::Object(pairs(sent.text.as_deref().unwrap_or_default()).collect()));
            }
        }
        self.answers.entry(e.response.status).or_default().extend(e.response.content.as_ref().and_then(Content::json));
    }

    fn operation(&self) -> Value {
        let list = |place: &'static str, all: &BTreeMap<String, Vec<Value>>| -> Vec<Value> {
            all.iter().map(|(name, seen)| json!({ "name": name, "in": place, "required": place == "path", "schema": schema(name, &seen.iter().collect::<Vec<_>>()) })).collect()
        };
        let parameters = [list("path", &self.parameters), list("query", &self.query)].concat();
        let mut operation = json!({ "parameters": parameters });
        let mut content = Map::new();
        for (kind, seen) in [("application/json", &self.json), ("application/x-www-form-urlencoded", &self.forms)] {
            if !seen.is_empty() {
                content.insert(kind.into(), json!({ "schema": schema("", &seen.iter().collect::<Vec<_>>()) }));
            }
        }
        if !content.is_empty() {
            operation["requestBody"] = json!({ "required": true, "content": content });
        }
        let mut responses = json!({ "default": { "description": "anything" } });
        for (status, seen) in self.answers.iter().filter(|(_, seen)| !seen.is_empty()) {
            responses[status.to_string()] = json!({ "description": "seen", "content": { "application/json": { "schema": schema("", &seen.iter().collect::<Vec<_>>()) } } });
        }
        operation["responses"] = responses;
        operation
    }

    /// Says which operations took a value from an answer of this one, so that they are also tried with what it makes next.
    fn link(&self, operation: &mut Value, all: &BTreeMap<Label, Samples>) {
        for (status, answers) in &self.answers {
            let mut links = Map::new();
            for (pointer, value) in answers.iter().flat_map(scalars) {
                for ((path, method), other) in all {
                    let took = other.parameters.iter().filter(|(_, seen)| seen.contains(&typed(&value)));
                    for (name, _) in took {
                        let place = path.replace('~', "~0").replace('/', "~1");
                        let link = json!({ "operationRef": format!("#/paths/{place}/{method}"), "parameters": { name: format!("$response.body#{pointer}") } });
                        links.entry(format!("{method} {path} {name}")).or_insert(link);
                    }
                }
            }
            if !links.is_empty() {
                operation["responses"][status.to_string()]["links"] = links.into();
            }
        }
    }
}

/// A JSON Schema that fits all these values of one field.
fn schema(name: &str, seen: &[&Value]) -> Value {
    let types: BTreeSet<&str> = seen.iter().map(|v| type_of(v)).collect();
    // What was a whole number so far may be any number, once one was not whole.
    let types: Vec<&str> = types.iter().copied().filter(|t| *t != "integer" || !types.contains("number")).collect();
    let mut out = json!({ "type": types });
    let objects: Vec<&Map<String, Value>> = seen.iter().filter_map(|v| v.as_object()).collect();
    if !objects.is_empty() {
        let keys: BTreeSet<&String> = objects.iter().flat_map(|o| o.keys()).collect();
        let field = |k: &&String| ((*k).clone(), schema(k, &objects.iter().filter_map(|o| o.get(*k)).collect::<Vec<_>>()));
        out["properties"] = Value::Object(keys.iter().map(field).collect());
        out["required"] = keys.iter().filter(|k| objects.iter().all(|o| o.contains_key(**k))).map(|k| Value::from(k.as_str())).collect();
    }
    let items: Vec<&Value> = seen.iter().filter_map(|v| v.as_array()).flatten().collect();
    if !items.is_empty() {
        out["items"] = schema(name, &items);
    }
    // Real values get further into a program than made-up ones. A password in the recording stays out of it.
    let secret = is_secret(name);
    let mut examples: Vec<&Value> = Vec::new();
    for value in seen.iter().filter(|v| !v.is_object() && !v.is_array() && !v.is_null() && !secret) {
        if examples.len() < MAX_EXAMPLES && !examples.contains(value) {
            examples.push(value);
        }
    }
    if !examples.is_empty() {
        out["examples"] = json!(examples);
    }
    out
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(method: &str, url: &str, sent: Value, status: i64, answer: Value) -> Entry {
        let entry = json!({
            "request": { "method": method, "url": url, "postData": { "mimeType": "application/json", "text": sent.to_string() } },
            "response": { "status": status, "content": { "mimeType": "application/json", "text": answer.to_string() } },
        });
        serde_json::from_value(entry).unwrap()
    }

    #[test]
    fn traffic_becomes_a_spec() {
        let at = |p: &str| format!("http://localhost:8080/api{p}");
        let entries = [
            entry("POST", &at("/shops"), json!({ "name": "Corner", "password": "abc", "size": 1 }), 201, json!({ "id": 31 })),
            entry("POST", &at("/shops"), json!({ "name": null, "password": "abc", "size": 1.5, "tags": ["a"] }), 201, json!({ "id": 32, "slug": "corner-shop" })),
            entry("GET", &at("/shops/31/items/3f0c1a52-6f0e-4a55-9d0e-111111111111?limit=5"), Value::Null, 200, json!([])),
            entry("GET", &at("/shops/corner-shop"), Value::Null, 200, json!({})),
            entry("GET", &at("/shops/none"), Value::Null, 404, json!({})),
            entry("GET", "http://other.example/api/x", Value::Null, 200, json!({})),
            entry("GET", "http://localhost:8080/page", Value::Null, 200, json!({})),
        ];
        let traffic = sort(&entries, "http://localhost:8080/api").unwrap();
        let spec = traffic.spec();
        let paths: Vec<&String> = spec["paths"].as_object().unwrap().keys().collect();
        assert_eq!(paths, ["/shops", "/shops/{shop_id}", "/shops/{shop_id}/items/{item_id}"]);
        let body = &spec["paths"]["/shops"]["post"]["requestBody"]["content"]["application/json"]["schema"];
        assert_eq!(body["required"], json!(["name", "password", "size"]));
        assert_eq!(body["properties"]["name"], json!({ "type": ["null", "string"], "examples": ["Corner"] }));
        assert_eq!(body["properties"]["size"]["type"], json!(["number"]));
        assert!(!format!("{spec}{}", traffic.accepted()).contains("abc"), "a password is not repeated");
        assert_eq!(spec["paths"]["/shops/{shop_id}/items/{item_id}"]["get"]["parameters"][2]["schema"]["examples"], json!([5]));
        let links = &spec["paths"]["/shops"]["post"]["responses"]["201"]["links"];
        let link = json!({ "operationRef": "#/paths/~1shops~1{shop_id}~1items~1{item_id}/get", "parameters": { "shop_id": "$response.body#/id" } });
        assert_eq!(links["get /shops/{shop_id}/items/{item_id} shop_id"], link);
        assert_eq!(links["get /shops/{shop_id} shop_id"]["parameters"]["shop_id"], "$response.body#/slug");
        assert_eq!(traffic.accepted()[2]["query"], json!([{ "limit": 5 }]));
        assert!(sort(&entries, "http://localhost:9/").is_err());
    }
}
