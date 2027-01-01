//! Asks the pages of an Electron app whether they still work. The main process answers for them when a screen reader asks, also
//! for one that is stuck or that crashed.
//!
//! It talks to Chromium through the DevTools protocol, which the option `--remote-debugging-port=0` switches on. See
//! https://chromedevtools.github.io/devtools-protocol.
use super::socket::Socket;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

static LISTENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^DevTools listening on ws://127\.0\.0\.1:(\d+)(/\S+)").expect("a valid pattern"));

/// How long Chromium itself may take for an answer.
const ANSWER: Duration = Duration::from_secs(2);
const MOMENT: Duration = Duration::from_millis(2);
pub struct Pages {
    socket: Socket,
    /// The number of the last message that was sent.
    sent: u64,
    /// The pages by the name of their session, and the question that each still has to answer.
    pages: BTreeMap<String, Option<u64>>,
    /// The session of each page that has loaded nothing so far, by its target. Such a page never answers.
    empty: HashMap<String, String>,
    /// Questions that a page answers only while its code runs, and whether one did.
    interrupts: HashSet<u64>,
    works: bool,
    crashed: bool,
    /// The last question that Chromium itself answered.
    answered: u64,
}

impl Pages {
    /// From what the app wrote to stderr. `None` when it does not have the option, or not yet.
    pub fn of(stderr: &str) -> Option<Pages> {
        let found = LISTENS.captures(stderr)?;
        let socket = Socket::open(found[1].parse().ok()?, &found[2])?;
        let mut pages = Pages { socket, sent: 0, pages: BTreeMap::new(), empty: HashMap::new(), interrupts: HashSet::new(), works: false, crashed: false, answered: 0 };
        // The first tells of every page there is and will be, the second of those that crash.
        pages.send("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true}), None);
        pages.send("Target.setDiscoverTargets", json!({"discover": true}), None);
        Some(pages)
    }

    /// Whether a page has crashed.
    pub fn crashed(&mut self) -> bool {
        self.listen();
        self.crashed
    }

    /// Asks every page for an answer, unless it still owes one.
    pub fn ask(&mut self) {
        self.listen();
        let free: Vec<String> = self.pages.iter().filter(|(_, question)| question.is_none()).map(|(session, _)| session.clone()).collect();
        for session in free {
            let question = self.send("Runtime.evaluate", json!({"expression": "1"}), Some(&session));
            self.pages.insert(session, Some(question));
        }
    }

    /// Whether every page has answered, which may take this long.
    pub fn answered(&mut self, within: Duration) -> bool {
        self.wait(within, |pages| pages.pages.values().all(Option::is_none).then_some(())).is_some()
    }

    /// Whether Chromium itself answers, which is the main process of the app.
    pub fn alive(&mut self) -> bool {
        let question = self.send("Browser.getVersion", json!({}), None);
        self.wait(ANSWER, |pages| (pages.answered >= question).then_some(())).is_some()
    }

    /// Whether a page that owes an answer is at work. Chromium interrupts the code of a page for this question, so one in an
    /// endless loop answers it. One that waits, for a dialog or for the main process, does not.
    pub fn at_work(&mut self) -> bool {
        self.works = false;
        let owing: Vec<String> = self.pages.iter().filter(|(_, question)| question.is_some()).map(|(session, _)| session.clone()).collect();
        self.interrupts = owing.iter().map(|session| self.send("Performance.getMetrics", json!({}), Some(session))).collect();
        self.wait(ANSWER, |pages| pages.works.then_some(())).is_some()
    }

    /// Goes on listening until there is what is wanted.
    fn wait<T>(&mut self, within: Duration, wanted: impl Fn(&mut Pages) -> Option<T>) -> Option<T> {
        let limit = Instant::now() + within;
        loop {
            self.listen();
            if let Some(found) = wanted(self) {
                return Some(found);
            }
            if Instant::now() >= limit {
                return None;
            }
            std::thread::sleep(MOMENT);
        }
    }

    fn send(&mut self, method: &str, params: Value, session: Option<&str>) -> u64 {
        self.sent += 1;
        let mut message = json!({"id": self.sent, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        self.socket.send(&message);
        self.sent
    }

    /// Takes in what has come, without waiting for more.
    fn listen(&mut self) {
        for message in self.socket.received() {
            self.heard(&message);
        }
        if self.socket.closed() {
            // No page can answer any more.
            self.pages.clear();
        }
    }

    fn heard(&mut self, message: &Value) {
        let params = &message["params"];
        let session = message["sessionId"].as_str().or(params["sessionId"].as_str()).unwrap_or_default().to_string();
        let target = params["targetInfo"]["targetId"].as_str().unwrap_or_default().to_string();
        match message["method"].as_str() {
            // Others are workers, which no person sees.
            Some("Target.attachedToTarget") if matches!(params["targetInfo"]["type"].as_str(), Some("page" | "webview")) => {
                self.send("Page.enable", json!({}), Some(&session));
                match params["targetInfo"]["url"].as_str() {
                    None | Some("") => drop(self.empty.insert(target, session)),
                    Some(_) => drop(self.pages.insert(session, None)),
                }
            }
            Some("Target.targetInfoChanged") if params["targetInfo"]["url"] != "" => {
                if let Some(session) = self.empty.remove(&target) {
                    self.pages.insert(session, None);
                }
            }
            Some("Target.detachedFromTarget") => drop(self.pages.remove(&session)),
            // It stands in a window that assistive technology does not see, and the page does nothing until someone closes it.
            Some("Page.javascriptDialogOpening") => drop(self.send("Page.handleJavaScriptDialog", json!({"accept": true}), Some(&session))),
            Some("Target.targetCrashed") => self.crashed = true,
            Some(_) => {}
            None => {
                let Some(id) = message["id"].as_u64() else { return };
                // An error is an answer too. It comes when the page goes to another address, for example.
                match self.pages.get_mut(&session) {
                    Some(question) if *question == Some(id) => *question = None,
                    // The answer of a page that is gone comes here too, and its number says nothing about Chromium.
                    None if session.is_empty() => self.answered = id,
                    _ => self.works |= self.interrupts.contains(&id),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    /// As Electron 45 sent them.
    const ATTACHED: &str = r#"{"method":"Target.attachedToTarget","params":{"sessionId":"7BD7","targetInfo":{"targetId":"92D6","type":"page","title":"","url":"file:///a/index.html","attached":true,"canAccessOpener":false,"browserContextId":"41E8"},"waitingForDebugger":false}}"#;
    const DIALOG: &str = r#"{"method":"Page.javascriptDialogOpening","params":{"url":"file:///a/index.html","frameId":"92D6","message":"hi","type":"alert","hasBrowserHandler":true,"defaultPrompt":""},"sessionId":"7BD7"}"#;
    const CRASHED: &str = r#"{"method":"Target.targetCrashed","params":{"targetId":"92D6","status":"crashed","errorCode":11}}"#;

    /// A Chromium that says what the test wants.
    struct Chromium(TcpStream);

    impl Chromium {
        fn start() -> (Chromium, Pages) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let line = format!("[1:0101/1:ERROR:a.cc:1] x\n\nDevTools listening on ws://{}/devtools/browser/ee2e\n", listener.local_addr().unwrap());
            let pages = std::thread::spawn(move || Pages::of(&line).unwrap());
            let mut stream = listener.accept().unwrap().0;
            let (mut head, mut byte) = (Vec::new(), [0]);
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            assert!(head.starts_with(b"GET /devtools/browser/ee2e HTTP/1.1\r\n"));
            stream.write_all(b"HTTP/1.1 101 WebSocket Protocol Handshake\r\nUpgrade: WebSocket\r\n\r\n").unwrap();
            let mut chromium = Chromium(stream);
            assert_eq!([chromium.hears()["method"].take(), chromium.hears()["method"].take()], ["Target.setAutoAttach", "Target.setDiscoverTargets"]);
            (chromium, pages.join().unwrap())
        }

        /// Without the mask, which only a client has.
        fn says(&mut self, text: &str) {
            let length = (text.len() as u16).to_be_bytes();
            self.0.write_all(&[&[0x81, 126], &length[..], text.as_bytes()].concat()).unwrap();
        }

        fn hears(&mut self) -> Value {
            let mut head = [0; 2];
            self.0.read_exact(&mut head).unwrap();
            let mut long = [0; 2];
            if head[1] == 0x80 | 126 {
                self.0.read_exact(&mut long).unwrap();
            }
            let length = if head[1] == 0x80 | 126 { u16::from_be_bytes(long) } else { (head[1] & 0x7f).into() };
            let mut text = vec![0; 4 + usize::from(length)];
            self.0.read_exact(&mut text).unwrap();
            serde_json::from_slice(&text[4..]).unwrap()
        }
    }

    const SOON: Duration = Duration::from_millis(50);
    const LATER: Duration = Duration::from_secs(5);

    #[test]
    fn a_page_owes_an_answer_until_it_gives_one() {
        let (mut chromium, mut pages) = Chromium::start();
        chromium.says(ATTACHED);
        assert!(pages.wait(LATER, |p| (!p.pages.is_empty()).then_some(())).is_some());
        assert_eq!(chromium.hears()["method"], "Page.enable");
        pages.ask();
        let question = chromium.hears();
        assert_eq!((&question["method"], &question["sessionId"]), (&json!("Runtime.evaluate"), &json!("7BD7")));
        chromium.says(r#"{"id":3,"result":{},"sessionId":"7BD7"}"#);
        assert!(!pages.answered(SOON), "the answer to another question");
        // It is not asked twice, but a dialog that holds it up is closed.
        pages.ask();
        chromium.says(DIALOG);
        assert!(!pages.answered(SOON));
        assert_eq!(chromium.hears()["method"], "Page.handleJavaScriptDialog");
        chromium.says(&format!(r#"{{"id":{},"result":{{"result":{{"type":"number","value":1,"description":"1"}}}},"sessionId":"7BD7"}}"#, question["id"]));
        assert!(pages.answered(LATER));
        assert!(!pages.crashed());
        chromium.says(CRASHED);
        assert!(pages.wait(LATER, |p| p.crashed.then_some(())).is_some());
    }

    #[test]
    fn nobody_waits_for_a_page_that_is_gone() {
        let (mut chromium, mut pages) = Chromium::start();
        chromium.says(ATTACHED);
        assert!(pages.wait(LATER, |p| (!p.pages.is_empty()).then_some(())).is_some());
        pages.ask();
        drop(chromium);
        assert!(pages.answered(LATER) && !pages.crashed());
        assert!(Pages::of("DevTools listening on ws://127.0.0.1:1/devtools/browser/ee2e\n").is_none());
        assert!(Pages::of("[1:0101/1:INFO:CONSOLE:1] \"hi\"").is_none());
    }

    #[test]
    fn a_page_without_an_address_is_not_asked() {
        let (mut chromium, mut pages) = Chromium::start();
        chromium.says(&ATTACHED.replace("file:///a/index.html", ""));
        assert!(pages.wait(LATER, |p| (!p.empty.is_empty()).then_some(())).is_some());
        pages.ask();
        assert!(pages.answered(SOON));
        chromium.says(r#"{"method":"Target.targetInfoChanged","params":{"targetInfo":{"targetId":"92D6","type":"page","title":"","url":"file:///a/index.html"}}}"#);
        assert!(pages.wait(LATER, |p| (!p.pages.is_empty()).then_some(())).is_some());
    }

    #[test]
    fn only_a_page_at_work_answers_an_interrupt() {
        let (mut chromium, mut pages) = Chromium::start();
        chromium.says(ATTACHED);
        assert!(pages.wait(LATER, |p| (!p.pages.is_empty()).then_some(())).is_some());
        pages.ask();
        assert!(!pages.at_work());
        // The questions before: two for Chromium, `Page.enable`, one for the page and the last interrupt.
        chromium.says(r#"{"id":6,"result":{"metrics":[]},"sessionId":"7BD7"}"#);
        assert!(pages.at_work());
        assert!(!pages.answered(SOON));
    }
}
