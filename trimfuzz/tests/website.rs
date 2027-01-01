//! trimfuzz must find the bug that each site in tests/fixtures/website can be started with, and nothing in the sites
//! without one. It needs Node and Chromium, and downloads Bombadil.
#![cfg(unix)]
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// Whether the tools are there. Without them a test is skipped, unless `TRIMFUZZ_REQUIRE_TOOLS` is 1.
fn ready() -> bool {
    let runs = |program: &str| Command::new(program).arg("--version").output().is_ok_and(|o| o.status.success());
    let missing = if !runs("node") {
        "Node".to_string()
    } else {
        // A site that ends at once: everything before the server has to work.
        let out = Site::with("url = \"http://127.0.0.1:9/\"", "").run(&["replay", "t"]);
        let error = String::from_utf8_lossy(&out.stderr).into_owned();
        if error.contains("nothing answers") {
            return true;
        }
        error
    };
    assert_ne!(std::env::var("TRIMFUZZ_REQUIRE_TOOLS").as_deref(), Ok("1"), "a tool is missing: {missing}");
    eprintln!("skipped, because a tool is missing: {missing}");
    false
}

const JOIN: &str = "TypeError: Cannot read properties of undefined (reading 'join') at /js/menu.js:11";

struct Site(TempDir);

impl Site {
    fn with(config: &str, rest: &str) -> Site {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("trimfuzz.toml"), format!("[limits]\ntimeout = 5\n[[website]]\nname = \"t\"\n{config}\n{rest}\n")).unwrap();
        Site(dir)
    }

    /// One of the fixtures, with one of its bugs or with none.
    fn new(fixture: &str, bug: &str, rest: &str) -> Site {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/website");
        // Free a moment ago.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port().to_string();
        let mut command = if fixture == "rendered" {
            vec![fixtures.join("rendered/server.js").display().to_string()]
        } else {
            vec![fixtures.join("static/server.js").display().to_string(), fixtures.join(fixture).display().to_string()]
        };
        command.insert(0, "node".into());
        command.extend([port.clone()].into_iter().chain((!bug.is_empty()).then(|| bug.to_string())));
        Site::with(&format!("url = \"http://127.0.0.1:{port}/\"\nserver = {{ command = {command:?} }}"), rest)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_trimfuzz"));
        c.current_dir(self.0.path()).args(args);
        if !cfg!(target_os = "linux") {
            c.arg("--allow-network");
        }
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn fuzz(&self, time: &str) -> Value {
        let out = self.run(&["fuzz", "--json", "--time", time]);
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
        let failed = !summary[0]["failures"].as_array().unwrap_or_else(|| panic!("{}", text(&out))).is_empty();
        assert_eq!(out.status.code(), Some(i32::from(failed)), "{}", text(&out));
        summary[0].clone()
    }

    /// Fuzzes until there is a failure, which must be the only one, and replays it. Every round goes another way, and a slow
    /// computer needs many.
    fn finds(&self, kind: &str, signature: &str) -> Value {
        let mut summary = Value::Null;
        for _ in 0..20 {
            summary = self.fuzz("10");
            if !summary["failures"].as_array().unwrap().is_empty() {
                break;
            }
        }
        let failures = summary["failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1, "{summary:#}");
        let failure = failures[0].clone();
        assert_eq!((failure["kind"].as_str(), failure["signature"].as_str()), (Some(kind), Some(signature)), "{summary:#}");
        assert_eq!(failure["repeats"], true, "{summary:#}");
        let replay = self.run(&["replay", "t", failure["id"].as_str().unwrap()]);
        assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
        assert!(String::from_utf8_lossy(&replay.stdout).contains(signature), "{}", text(&replay));
        failure
    }

    fn finds_nothing(&self) -> Value {
        let summary = self.fuzz("15");
        assert_eq!(summary["failures"].as_array().unwrap().len(), 0, "{summary:#}");
        assert!(summary["runs"].as_u64().unwrap() > 30, "{summary:#}");
        summary
    }
}

fn text(o: &Output) -> String {
    format!("{}\n{}\n{}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn notes(summary: &Value) -> String {
    summary["notes"].as_array().unwrap().iter().map(|n| n.as_str().unwrap()).collect::<Vec<_>>().join("\n")
}

#[test]
fn a_static_site_without_bugs_has_no_failures_although_its_analytics_are_blocked() {
    if !ready() {
        return;
    }
    let summary = Site::new("static", "", "").finds_nothing();
    assert!(notes(&summary).contains("errors left out, because blocking other hosts can cause them"), "{summary:#}");
    assert!(notes(&summary).contains("/bread.html"), "{summary:#}");
}

#[test]
fn a_single_page_app_without_bugs_has_no_failures() {
    if ready() {
        let summary = Site::new("spa", "", "").finds_nothing();
        assert!(notes(&summary).contains("/note/_"), "{summary:#}");
    }
}

#[test]
fn a_server_rendered_app_without_bugs_has_no_failures() {
    if ready() {
        Site::new("rendered", "", "").finds_nothing();
    }
}

#[test]
fn finds_an_uncaught_error_behind_a_click_and_shrinks_the_way_to_it() {
    if !ready() {
        return;
    }
    let site = Site::new("static", "click-error", "");
    let failure = site.finds("uncaught", JOIN);
    let id = failure["id"].as_str().unwrap();
    let shrunk = site.run(&["minimize", "t", id]);
    assert!(shrunk.status.success(), "{}", text(&shrunk));
    let input = std::fs::read_to_string(site.0.path().join(".trimfuzz/t/failures").join(id).join("input")).unwrap();
    assert!(input.lines().count() <= 3, "{input}");
    assert_eq!(site.run(&["replay", "t"]).status.code(), Some(1), "it still fails after that");
}

#[test]
fn finds_a_link_and_a_script_that_lead_nowhere() {
    if ready() {
        Site::new("static", "broken-link", "").finds("http", "404 for the page /kontact.html");
        Site::new("static", "missing-script", "").finds("http", "404 for the script /js/menus.js");
    }
}

#[test]
fn finds_an_unhandled_rejection() {
    if ready() {
        Site::new("spa", "rejection", "").finds("uncaught", "unhandled rejection: SyntaxError: Unexpected token _, _ is not valid JSON at (inline script)");
    }
}

#[test]
fn finds_a_page_that_hangs() {
    if ready() {
        Site::new("spa", "hang", "").finds("hang", "the page did not answer after click on button \"count\" on /note/_");
    }
}

#[test]
fn finds_input_in_a_form_that_the_server_cannot_handle() {
    if ready() {
        // Away from the form, only one round in six found it, and a slow Mac could miss it in all of them.
        let failure = Site::new("rendered", "form-500", "avoid = [\"^Tasks$\", \"^Report$\", \"^Add$\"]").finds("http", "500 for the page /search");
        assert!(failure["output"].as_str().unwrap().contains("Invalid regular expression"), "{failure:#}");
    }
}

#[test]
fn finds_a_page_that_never_comes_and_a_server_that_ends() {
    if ready() {
        Site::new("rendered", "no-answer", "").finds("hang", "the page did not answer after click on button \"Print\" on /report");
        Site::new("rendered", "server-crash", "").finds("crash", "the server ended: TypeError at server.js:27:66");
    }
}

#[test]
fn does_not_click_what_the_project_avoids() {
    if ready() {
        let summary = Site::new("rendered", "server-crash", "avoid = [\"^print\"]").finds_nothing();
        assert!(notes(&summary).contains("/report") && !notes(&summary).contains("/report/print"), "{summary:#}");
    }
}

#[test]
fn a_replay_says_when_it_cannot_tell() {
    if !ready() {
        return;
    }
    let site = Site::new("static", "click-error", "");
    let failure = site.finds("uncaught", JOIN);
    let config = std::fs::read_to_string(site.0.path().join("trimfuzz.toml")).unwrap();
    // The bug is fixed, and the button is still there.
    std::fs::write(site.0.path().join("trimfuzz.toml"), config.replace(", \"click-error\"", "")).unwrap();
    let fixed = site.run(&["replay", "t", failure["id"].as_str().unwrap()]);
    assert!(fixed.status.success(), "{}", text(&fixed));
    assert!(String::from_utf8_lossy(&fixed.stdout).contains("no failure"), "{}", text(&fixed));
    // Another site at the same address: nothing that was clicked is there.
    std::fs::write(site.0.path().join("trimfuzz.toml"), config.replace(", \"click-error\"", "").replace("website/static\"", "website/spa\"")).unwrap();
    let changed = site.run(&["replay", "t", failure["id"].as_str().unwrap()]);
    assert_eq!(changed.status.code(), Some(2), "{}", text(&changed));
    assert!(String::from_utf8_lossy(&changed.stderr).contains("found nothing to act on"), "{}", text(&changed));
}

/// As on a computer where the browser was not used since it started.
#[test]
fn a_browser_that_starts_slowly_once_does_not_use_up_the_time() {
    if !ready() {
        return;
    }
    let site = Site::new("static", "", "");
    let at = |name: &str| site.0.path().join(name).display().to_string();
    let browser = trimfuzz::engines::website::browser().unwrap();
    let slow = format!("#!/bin/sh\nif [ ! -e '{0}' ]; then touch '{0}'; sleep 15; fi\nexec '{1}' \"$@\"\n", at("started"), browser.display());
    std::fs::write(at("chrome"), slow).unwrap();
    std::fs::set_permissions(at("chrome"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let out = site.command(&["fuzz", "--time", "10"]).env("CHROME", at("chrome")).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(site.0.path().join("started").exists());
}

#[test]
fn a_project_can_add_rules() {
    if !ready() {
        return;
    }
    let site = Site::new("static", "", "rules = \"rules.ts\"");
    let rule = "import { always } from \"@antithesishq/bombadil\";\nimport { extract } from \"@antithesishq/bombadil/browser\";\n\
        const answer = extract((state) => state.document.querySelector(\"#answer\")?.textContent ?? \"\");\nexport const staysClosedOnFriday = always(() => !answer.current.includes(\"Friday\"));\n";
    std::fs::write(site.0.path().join("rules.ts"), rule).unwrap();
    let failure = site.finds("rule", "the rule staysClosedOnFriday");
    assert!(failure["output"].as_str().unwrap().contains("Tuesday, Friday"), "{failure:#}");
    Site::new("static", "", "fail_text = [\"8 to \\\\d+\"]").finds("rule", "the page's text matches 8 to \\d+");
}

/// The server knows only visitors with the session, and its first page is an error for all others.
#[test]
fn signs_in_with_secrets_that_it_does_not_show() {
    if !ready() {
        return;
    }
    const SECRET: &str = "s3cret-session-value";
    let site = Site::new("rendered", "form-500", "");
    let path = site.0.path().join("trimfuzz.toml");
    let config = std::fs::read_to_string(&path).unwrap().replace(" }", ", env = { SESSION = \"s3cret-session-value\" } }");
    std::fs::write(&path, &config).unwrap();
    let out = site.run(&["fuzz", "--time", "5"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("status 401"), "{}", text(&out));

    let state = serde_json::json!({ "cookies": [{ "name": "session", "value": SECRET, "domain": "127.0.0.1", "path": "/", "expires": -1, "httpOnly": true, "secure": false, "sameSite": "Lax" }], "origins": [] });
    std::fs::write(site.0.path().join("state.json"), state.to_string()).unwrap();
    for (key, value) in [("cookie_env", format!("session={SECRET}")), ("header_env", format!("Cookie: session={SECRET}")), ("storage_state_env", "state.json".to_string())] {
        std::fs::write(&path, format!("{config}{key} = \"SIGN_IN\"\n")).unwrap();
        let out = site.command(&["fuzz", "--time", "8"]).env("SIGN_IN", value).output().unwrap();
        assert_ne!(out.status.code(), Some(2), "{key}: {}", text(&out));
        assert!(!text(&out).contains(SECRET), "{key}: {}", text(&out));
    }
    let left = Command::new("grep").args(["-rl", SECRET, ".trimfuzz"]).current_dir(site.0.path()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&left.stdout), "");
}

#[test]
fn a_site_that_was_not_reached_is_an_error() {
    if !ready() {
        return;
    }
    let error = |site: Site| {
        let out = site.run(&["fuzz", "--time", "5"]);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let site = Site::new("static", "", "");
    let path = site.0.path().join("trimfuzz.toml");
    let config = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, config.replacen("/\"\nserver", "/none.html\"\nserver", 1)).unwrap();
    let said = error(site);
    assert!(said.contains("status 404"), "{said}");
    let empty =
        Site::with("url = \"http://127.0.0.1:18123/\"\nserver = { command = [\"node\", \"-e\", \"require('http').createServer((q, a) => a.end('<p>Hello')).listen(18123, '127.0.0.1')\"] }", "");
    let said = error(empty);
    assert!(said.contains("nothing to click"), "{said}");
}

/// Ctrl-C ends the browser, Bombadil and the server, and removes their temporary files.
#[test]
fn a_signal_stops_everything() {
    if ready() {
        // Into the first session.
        stops(&Site::new("static", "", ""), |_| std::thread::sleep(std::time::Duration::from_secs(3)));
    }
}

/// Ctrl-C can also come between two sessions, while the server starts again. What was found until then is still shown.
#[test]
fn a_signal_while_the_server_starts_again_stops_everything() {
    if ready() {
        let site = Site::new("static", "", "");
        let config = site.0.path().join("trimfuzz.toml");
        // A start that is long enough to come in between, and still quick enough to be repeated for every session.
        let slow = std::fs::read_to_string(&config).unwrap().replace(r#"["node""#, r#"["sh", "-c", "sleep 1; exec \"$@\"", "sh", "node""#);
        std::fs::write(&config, slow).unwrap();
        stops(&site, |walks| {
            while walks() {}
            std::thread::sleep(std::time::Duration::from_millis(400));
        });
    }
}

/// Starts a run, waits for Bombadil and then for the moment, and presses Ctrl-C.
fn stops(site: &Site, moment: impl Fn(&dyn Fn() -> bool)) {
    let temp = site.0.path().join("temp");
    std::fs::create_dir(&temp).unwrap();
    let child = site.command(&["fuzz", "--time", "60"]).env("TMPDIR", &temp).stdout(Stdio::piped()).spawn().unwrap();
    // Everything that was started has the folder in its environment or in its arguments.
    let running = || {
        let out = Command::new("ps").args(["axeww", "-o", "pid=,stat=,command="]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(temp.to_str().unwrap()) && !l.contains(" Z")).map(String::from).collect::<Vec<_>>()
    };
    // Bombadil starts when the server answers. Until then trimfuzz has nothing to show, and Ctrl-C ends it with an error.
    let walks = |all: &[String]| all.iter().any(|l| l.split_whitespace().nth(2).is_some_and(|program| program.contains("bombadil")));
    let started = std::time::Instant::now();
    while !walks(&running()) {
        assert!(started.elapsed().as_secs() < 50, "{:?}", running());
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    moment(&|| walks(&running()));
    Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("t: "), "{}", text(&out));
    assert_eq!(running(), Vec::<String>::new());
    assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0);
}
