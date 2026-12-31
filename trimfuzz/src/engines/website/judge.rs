//! Decides what in a walk is the site's fault, and gives the same bug the same signature whatever path led to it.
use super::bombadil::{describe, Action, End, Frame, Page, PageError, Walk};
use crate::oracle::{steady, Failure, Kind};
use crate::service::Address;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// Something wrong, seen after this many actions.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub failure: Failure,
    pub actions: usize,
    pub details: String,
}

pub struct Judge<'a> {
    pub site: Address,
    pub fail_text: &'a [String],
}

#[derive(Debug, Default, PartialEq)]
pub struct Verdict {
    pub findings: Vec<Finding>,
    /// Errors that trimfuzz itself may have caused, because it blocks other hosts.
    pub left_out: u64,
}

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
// What Chromium says when a request got no answer at all, and what common libraries make of it.
pattern!(NO_NETWORK, r"(?i)failed to fetch|network ?error|err_network|err_name_not_resolved|err_internet_disconnected|load failed");
// How an error looks when a script that should have defined something is missing.
pattern!(NOT_DEFINED, r"is not defined|is not a function|is not a constructor");
// The browser says this when a page is slow to settle. The specification calls it harmless.
pattern!(HARMLESS, r"^ResizeObserver loop");
pattern!(PROPERTY, r"\((?:reading|setting) '[^']*'\)");
pattern!(WEB_ADDRESS, r"\w+://\S+");

impl Judge<'_> {
    pub fn judge(&self, walk: &Walk) -> Verdict {
        let mut verdict = Verdict::default();
        let mut before: Option<&Page> = None;
        let pages: HashSet<&str> = walk.steps.iter().map(|s| without_query(&s.page.url)).collect();
        for (actions, step) in walk.steps.iter().enumerate() {
            let page = &step.page;
            let mut add = |kind, signature: String, details: String| {
                verdict.findings.push(Finding { failure: Failure { kind, signature }, actions, details: format!("on {}\n{details}", page.url) });
            };
            let loaded = before.is_none_or(|b| b.load != page.load);
            if loaded && self.is_ours(&page.url) {
                let clicked = step.action.as_ref().and_then(|a| a["Click"]["fingerprint"]["href"].as_str());
                if page.status >= 500 || clicked.is_some() && matches!(page.status, 404 | 410) {
                    add(Kind::Http, format!("{} for the page {}", page.status, path_of(&page.url)), format!("the page answered with status {}", page.status));
                }
            }
            let old = if loaded { &[][..] } else { before.map_or(&[][..], |b| &b.requests) };
            for r in page.requests.iter().filter(|r| self.is_ours(&r.url) && !old.iter().any(|o| o.at == r.at && o.url == r.url)) {
                // An answer to `fetch` can be 404 on purpose. A file that the page itself names must be there.
                let needed = matches!(r.by.as_str(), "script" | "link" | "css") && matches!(r.status, 404 | 410);
                if r.status >= 500 || needed {
                    let what = if needed { format!("{} for the {} {}", r.status, r.by, path_of(&r.url)) } else { format!("{} for {}", r.status, path_of(&r.url)) };
                    add(Kind::Http, what, format!("{} answered with status {}", r.url, r.status));
                }
            }
            for e in &page.errors {
                match self.whose(e, page) {
                    Whose::Site => add(Kind::Uncaught, sign(e, &pages), text_of(e)),
                    Whose::Ours => verdict.left_out += 1,
                    Whose::Nobody => {}
                }
            }
            for i in &page.fail_text {
                let rule = &self.fail_text[*i];
                add(Kind::Rule, format!("the page's text matches {rule}"), String::new());
            }
            for name in &step.broken {
                add(Kind::Rule, format!("the rule {name}"), rule_text(name, &walk.log));
            }
            before = Some(page);
        }
        verdict.findings.extend(self.last(walk));
        verdict
    }

    /// Why the walk ended, when that was the site's doing.
    fn last(&self, walk: &Walk) -> Option<Finding> {
        let (kind, what) = match walk.end {
            End::NoAnswer => (Kind::Hang, "the page did not answer"),
            End::PageCrashed => (Kind::Crash, "the page crashed"),
            End::OutOfMemory => (Kind::Memory, "the browser used too much memory"),
            End::Done | End::Failed(_) | End::Stopped => return None,
        };
        let page = &walk.steps.last()?.page;
        let place = match &walk.pending {
            None => format!("on {}", path_of(&page.url)),
            Some(action) => match self.leads_to(action) {
                // Whichever link was used, it is the page behind it that has the bug.
                Some(path) => format!("when opening {path}"),
                None => format!("after {} on {}", steady_name(&describe(action)), path_of(&page.url)),
            },
        };
        let last = walk.pending.as_ref().map_or("nothing".into(), describe);
        let actions = walk.steps.len() - 1 + usize::from(walk.pending.is_some());
        Some(Finding { failure: Failure { kind, signature: format!("{what} {place}") }, actions, details: format!("on {}\nthe last action: {last}", page.url) })
    }

    fn leads_to(&self, action: &Action) -> Option<String> {
        let href = action["Click"]["fingerprint"]["href"].as_str()?;
        let ours = href.starts_with('/') && !href.starts_with("//") || self.is_ours(href);
        // A link to a place on the same page, or one that only runs a script, opens nothing.
        ours.then(|| path_of(href))
    }

    fn is_ours(&self, url: &str) -> bool {
        Address::of(url).is_ok_and(|a| a.host == self.site.host || a.is_local() && self.site.is_local())
    }

    fn whose(&self, e: &PageError, page: &Page) -> Whose {
        let line = first_line(&e.text);
        if HARMLESS.is_match(line) {
            return Whose::Nobody;
        }
        let outside = |url: &str| Address::of(url).is_ok() && !self.is_ours(url);
        // An error in the code of someone else is not one of the site.
        if e.frames.first().is_some_and(|f| outside(&f.url)) {
            return Whose::Ours;
        }
        // The message about a missing part of the site's own code names its address.
        let names_ours = WEB_ADDRESS.find_iter(line).any(|m| self.is_ours(m.as_str()));
        let script_missing = page.requests.iter().any(|r| r.by == "script" && r.status == 0 && outside(&r.url));
        if NO_NETWORK.is_match(line) && !names_ours || script_missing && NOT_DEFINED.is_match(line) {
            return Whose::Ours;
        }
        Whose::Site
    }
}

enum Whose {
    Site,
    /// It may come from what trimfuzz blocks.
    Ours,
    Nobody,
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

fn text_of(e: &PageError) -> String {
    // Chromium puts the stack in the text of an error, but not in that of another thrown value.
    let frames = if e.text.contains("\n    at ") { &[][..] } else { &e.frames };
    let frames: String = frames.iter().map(|f| format!("\n    at {} ({}:{}:{})", f.name, f.url, f.line + 1, f.column + 1)).collect();
    format!("{}{}{frames}", if e.rejection { "unhandled rejection: " } else { "" }, e.text)
}

fn sign(e: &PageError, pages: &HashSet<&str>) -> String {
    let how = if e.rejection { "unhandled rejection: " } else { "" };
    let line = first_line(&e.text);
    // Chromium's own words, which it adds only when it has nothing else.
    let line = line.strip_prefix("Uncaught (in promise) ").or(line.strip_prefix("Uncaught ")).unwrap_or(line);
    format!("{how}{}{}", message(line), e.frames.first().map_or(String::new(), |f| format!(" at {}", place(f, pages))))
}

/// The message without what comes from the input. The name of a property stays, because it comes from the code.
fn message(line: &str) -> String {
    let line = WEB_ADDRESS.replace_all(line, "_");
    match PROPERTY.find(&line) {
        Some(m) => format!("{} {}", steady(&line[..m.start()]), m.as_str()),
        None => steady(&line),
    }
}

/// Where in the code. An inline script is part of many pages, so there only the function counts.
fn place(f: &Frame, pages: &HashSet<&str>) -> String {
    if f.url.is_empty() || pages.contains(without_query(&f.url)) {
        return format!("{} (inline script)", f.name).trim_start().to_string();
    }
    // The column tells apart what a bundler has put on one line. Elsewhere it would only add noise.
    let column = if f.column > 500 { format!(":{}", f.column + 1) } else { String::new() };
    format!("{} {}:{}{column}", f.name, path_of(&f.url), f.line + 1).trim_start().to_string()
}

fn without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// The path of a URL without the parts that differ from one page or build to the next.
pub fn path_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest.find('/').map_or("/", |i| &rest[i..]));
    without_query(rest).split('/').map(steady_part).collect::<Vec<_>>().join("/")
}

/// One folder or file name, with numbers and hashes taken out.
fn steady_part(part: &str) -> String {
    let varies = |word: &str| {
        let digits = word.chars().filter(char::is_ascii_digit).count();
        let hex = word.len() >= 4 && word.chars().all(|c| c.is_ascii_hexdigit());
        digits > 0 && (digits == word.len() || hex || word.len() >= 8 && digits > 1)
    };
    part.split('.').map(|p| p.split('-').map(|w| if varies(w) { "_" } else { w }).collect::<Vec<_>>().join("-")).collect::<Vec<_>>().join(".")
}

fn steady_name(name: &str) -> String {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").expect("a valid pattern"));
    NUMBER.replace_all(name, "_").into_owned()
}

/// What Bombadil printed about a rule that the project added.
fn rule_text(name: &str, log: &str) -> String {
    let Some((_, after)) = log.split_once(&format!("\n{name} was violated:\n")) else { return String::new() };
    // The next action starts with its time.
    static ACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\d+:\d\d\.\d{3} |\nTest ").expect("a valid pattern"));
    after[..ACTION.find(after).map_or(after.len(), |m| m.start())].trim().chars().take(1500).collect()
}

#[cfg(test)]
mod tests {
    use super::super::bombadil::{Request, Step};
    use super::*;
    use serde_json::{json, Value};

    const SITE: &str = "http://127.0.0.1:3000";

    fn page(path: &str) -> Page {
        Page { url: format!("{SITE}{path}"), status: 200, ..Page::default() }
    }

    fn error(text: &str, url: &str) -> PageError {
        PageError { rejection: false, text: text.into(), frames: vec![Frame { name: "f".into(), url: url.into(), line: 11, column: 4 }] }
    }

    fn walk(steps: Vec<(Value, Page)>, end: End, pending: Option<Value>) -> Walk {
        let steps = steps.into_iter().map(|(a, page)| Step { action: Some(a).filter(|a| !a.is_null()), page, broken: Vec::new() }).collect();
        Walk { steps, end, pending, log: String::new() }
    }

    fn verdict(steps: Vec<(Value, Page)>) -> Verdict {
        Judge { site: Address::of(SITE).unwrap(), fail_text: &[] }.judge(&walk(steps, End::Done, None))
    }

    fn signatures(v: &Verdict) -> Vec<&str> {
        v.findings.iter().map(|f| f.failure.signature.as_str()).collect()
    }

    fn link(href: &str) -> Value {
        json!({ "Click": { "fingerprint": { "tag": "a", "href": href, "text_content": "Item 12" }, "point": { "x": 1, "y": 2 } } })
    }

    #[test]
    fn an_error_has_one_signature_whatever_the_page_the_input_and_the_build() {
        let of = |path: &str, text: &str, url: String| {
            let v = verdict(vec![(Value::Null, Page { errors: vec![error(text, &url)], ..page(path) })]);
            signatures(&v)[0].to_string()
        };
        let a = of("/items/1", "TypeError: Cannot read properties of null (reading 'name')\n    at f", format!("{SITE}/js/app-4f3a2b1c.js?v=1"));
        assert_eq!(a, of("/", "TypeError: Cannot read properties of null (reading 'name')", format!("{SITE}/js/app-99aabbcc.js")));
        assert_eq!(a, "TypeError: Cannot read properties of null (reading 'name') at f /js/app-_.js:12");
        assert_ne!(a, of("/", "TypeError: Cannot read properties of null (reading 'id')", format!("{SITE}/js/app-99aabbcc.js")));
        // An inline script that every page has.
        let inline = of("/a?x=1", "SyntaxError: Unexpected token 'q', \"qw\" is not valid JSON", format!("{SITE}/a"));
        assert_eq!(inline, of("/b", "SyntaxError: Unexpected token 'z', \"zzz\" is not valid JSON", format!("{SITE}/b")));
        assert_eq!(inline, "SyntaxError: Unexpected token _, _ is not valid JSON at f (inline script)");
    }

    #[test]
    fn what_trimfuzz_blocks_is_not_a_bug_of_the_site() {
        let blocked = Request { url: "https://cdn.example.com/a.js".into(), by: "script".into(), status: 0, at: 1.0 };
        let own = format!("{SITE}/app.js");
        let with = |e: PageError, requests: Vec<Request>| verdict(vec![(Value::Null, Page { errors: vec![e], requests, ..page("/") })]);
        for (e, requests) in [
            (error("TypeError: Failed to fetch", &own), vec![]),
            (error("AxiosError: Network Error", &own), vec![]),
            (error("ReferenceError: gtag is not defined", &own), vec![blocked.clone()]),
            (error("TypeError: x is null", "https://cdn.example.com/a.js"), vec![]),
        ] {
            let v = with(e, requests);
            assert_eq!((v.findings.len(), v.left_out), (0, 1), "{v:?}");
        }
        assert_eq!(with(error("ReferenceError: gtag is not defined", &own), vec![]).findings.len(), 1);
        assert_eq!(with(error(&format!("TypeError: Failed to fetch dynamically imported module: {SITE}/a.js"), &own), vec![]).findings.len(), 1);
        assert_eq!(with(error("ResizeObserver loop completed with undelivered notifications.", &own), vec![]), Verdict::default());
    }

    #[test]
    fn a_missing_page_counts_only_behind_a_link_and_a_missing_file_only_when_the_page_names_it() {
        let gone = |path: &str| Page { status: 404, load: 2.0, ..page(path) };
        let v = verdict(vec![(Value::Null, page("/")), (link("/items/7"), gone("/items/7"))]);
        assert_eq!(signatures(&v), ["404 for the page /items/_"]);
        assert_eq!(verdict(vec![(Value::Null, page("/")), (json!("Back"), gone("/x"))]), Verdict::default());
        let request = |by: &str, status| Request { url: format!("{SITE}/x"), by: by.into(), status, at: 1.0 };
        let with = |r: Request| verdict(vec![(Value::Null, Page { requests: vec![r], ..page("/") })]);
        assert_eq!(with(request("fetch", 404)), Verdict::default());
        assert_eq!(with(request("script", 403)), Verdict::default());
        assert_eq!(signatures(&with(request("script", 404))), ["404 for the script /x"]);
        assert_eq!(signatures(&with(request("fetch", 500))), ["500 for /x"]);
    }

    #[test]
    fn a_request_counts_once_although_every_later_page_lists_it() {
        let failed = Page { requests: vec![Request { url: format!("{SITE}/api"), by: "fetch".into(), status: 500, at: 5.0 }], ..page("/") };
        let v = verdict(vec![(Value::Null, page("/")), (json!("Wait"), failed.clone()), (json!("Wait"), failed)]);
        assert_eq!(v.findings.iter().map(|f| f.actions).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn a_hang_is_named_after_the_page_behind_the_link_or_the_element() {
        let of = |pending: Value| {
            let judge = Judge { site: Address::of(SITE).unwrap(), fail_text: &[] };
            judge.judge(&walk(vec![(Value::Null, page("/list/3"))], End::NoAnswer, Some(pending))).findings.remove(0)
        };
        assert_eq!(of(link("/slow/9")).failure.signature, "the page did not answer when opening /slow/_");
        let button = json!({ "Click": { "fingerprint": { "tag": "button", "id": "go" }, "point": { "x": 1, "y": 2 } } });
        assert_eq!(of(button.clone()).failure.signature, "the page did not answer after click on button \"go\" on /list/_");
        assert_eq!(of(button).actions, 1);
    }

    #[test]
    fn paths_lose_numbers_and_hashes_and_keep_words() {
        for (url, path) in [
            ("http://localhost:3000", "/"),
            ("http://localhost/a/12/b?c=1#d", "/a/_/b"),
            ("http://localhost/_next/static/chunks/main-0f1e2d3c4b.js", "/_next/static/chunks/main-_.js"),
            ("/users/550e8400-e29b-41d4-a716-446655440000", "/users/_-_-_-_-_"),
            ("http://localhost/v2/oauth2", "/v2/oauth2"),
        ] {
            assert_eq!(path_of(url), path, "{url}");
        }
    }
}
