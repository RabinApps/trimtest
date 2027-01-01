//! Reads the errors in the pages of an app that is made with WebKitGTK, such as one of Tauri on Linux. WebKitGTK writes them nowhere,
//! but tells them to its inspector.
//!
//! The variable `WEBKIT_INSPECTOR_HTTP_SERVER` makes it offer the inspector on a port. WebKitGTK 2.52 does so
//! also for an app that does not switch on its developer tools, such as a Tauri app without debug assertions. The messages are in `Source/JavaScriptCore/inspector/protocol` of WebKit.
use super::socket::{connect, Socket};
use crate::engines::app_errors::{webkit_error, Seen};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub const VARIABLE: &str = "WEBKIT_INSPECTOR_HTTP_SERVER";

static PAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/socket/\d+/\d+/WebPage\b").expect("a valid pattern"));

/// How long a page may take to tell what went wrong in the last step. One that is stuck is found in another way.
const ANSWER: Duration = Duration::from_millis(250);
const MOMENT: Duration = Duration::from_millis(1);

pub struct Webkit {
    port: u16,
    /// By the path of each page on the server.
    pages: BTreeMap<String, Page>,
    errors: Vec<Seen>,
}

struct Page {
    socket: Socket,
    /// The number of the last message that was sent.
    sent: u64,
    /// The name of what runs the page. It has another one after the page went to another site.
    target: Option<String>,
    /// The last question that was answered.
    answered: u64,
}

impl Webkit {
    /// On a port that is free now.
    pub fn new() -> Option<Webkit> {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?.local_addr().ok()?.port();
        Some(Webkit { port, pages: BTreeMap::new(), errors: Vec::new() })
    }

    /// The value for `VARIABLE`.
    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// Takes in the errors of every page up to now.
    pub fn listen(&mut self) {
        let Some(list) = self.list() else { return };
        for path in PAGE.find_iter(&list).map(|m| m.as_str()) {
            if !self.pages.contains_key(path) {
                let Some(socket) = Socket::open(self.port, path) else { continue };
                self.pages.insert(path.into(), Page { socket, sent: 0, target: None, answered: 0 });
            }
        }
        for page in self.pages.values_mut() {
            page.listen(&mut self.errors);
        }
        self.pages.retain(|_, page| !page.socket.closed());
    }

    /// Every error, also those that came just before the app ended.
    pub fn into_errors(mut self) -> Vec<Seen> {
        for page in self.pages.values_mut() {
            page.take_in(&mut self.errors);
        }
        self.errors
    }

    /// The server shows a page with a link to each page of the app. Nothing listens there when the app does not use WebKitGTK.
    fn list(&self) -> Option<String> {
        let mut stream = connect(self.port)?;
        stream.write_all(format!("GET / HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", self.address()).as_bytes()).ok()?;
        let mut list = Vec::new();
        stream.read_to_end(&mut list).ok()?;
        Some(String::from_utf8_lossy(&list).into_owned())
    }
}

impl Page {
    /// Asks for an answer, before which every error so far has to come.
    fn listen(&mut self, errors: &mut Vec<Seen>) {
        let limit = Instant::now() + ANSWER;
        let mut question = None;
        loop {
            self.take_in(errors);
            if question.is_none() && self.target.is_some() {
                question = Some(self.send("Runtime.evaluate", json!({"expression": "1"})));
            }
            if question.is_some_and(|q| self.answered >= q) || self.socket.closed() || Instant::now() >= limit {
                return;
            }
            std::thread::sleep(MOMENT);
        }
    }

    fn take_in(&mut self, errors: &mut Vec<Seen>) {
        for message in self.socket.received() {
            self.heard(&message, errors);
        }
    }

    fn heard(&mut self, message: &Value, errors: &mut Vec<Seen>) {
        let params = &message["params"];
        match message["method"].as_str() {
            Some("Target.targetCreated") if params["targetInfo"]["type"] == "page" => {
                self.target = params["targetInfo"]["targetId"].as_str().map(String::from);
                // It then also tells the errors from before.
                self.send("Console.enable", json!({}));
            }
            Some("Target.dispatchMessageFromTarget") => {
                let inner: Value = params["message"].as_str().and_then(|m| serde_json::from_str(m).ok()).unwrap_or_default();
                self.answered = inner["id"].as_u64().unwrap_or(0).max(self.answered);
                if inner["method"] == "Console.messageAdded" {
                    errors.extend(webkit_error(&inner["params"]["message"]));
                }
            }
            _ => {}
        }
    }

    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.sent += 1;
        let inner = json!({"id": self.sent, "method": method, "params": params}).to_string();
        self.socket.send(&json!({"id": self.sent, "method": "Target.sendMessageToTarget", "params": {"targetId": self.target, "message": inner}}));
        self.sent
    }
}
