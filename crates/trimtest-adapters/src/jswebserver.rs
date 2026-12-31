//! The app under test, as far as a Playwright config names it: the scripts its `webServer` starts.

use std::path::Path;
use trimtest_core::adapter::{join, normalize};
use trimtest_graph::Lit;

/// Programs that run the script they are given.
const RUNNERS: &[&str] = &["node", "nodemon", "tsx", "ts-node", "ts-node-esm", "bun", "deno"];
const PACKAGE_MANAGERS: &[&str] = &["npm", "pnpm", "yarn", "bun"];
/// `package.json` scripts may start each other; more than this is a cycle.
const MAX_DEPTH: usize = 5;

/// What a Playwright config says about the app its specs open.
#[derive(Clone, Debug, Default)]
pub struct App {
    /// Does it start a server or set a `baseURL`? Then the specs drive an app no import leads to.
    pub opened: bool,
    /// Repo-relative scripts that `webServer` starts, where the command says so plainly.
    pub entries: Vec<String>,
}

/// Read `webServer` and `baseURL` from the config of `dir`.
pub(crate) fn app(root: &Path, dir: &str, config: &Lit) -> App {
    let base_url = |v: &Lit| v.get("use").and_then(|u| u.get("baseURL")).is_some();
    let in_project = matches!(config.get("projects"), Some(Lit::Array(a)) if a.iter().any(base_url));
    let server = config.get("webServer");
    let mut app = App { opened: server.is_some() || base_url(config) || in_project, entries: Vec::new() };
    let servers: Vec<&Lit> = match server {
        Some(Lit::Array(a)) => a.iter().collect(),
        Some(one) => vec![one],
        None => vec![],
    };
    for s in servers {
        let Some(Lit::Str(command)) = s.get("command") else { continue };
        let cwd = match s.get("cwd") {
            None => Some(dir.to_string()),
            Some(Lit::Str(c)) => normalize(&join(dir, c)),
            Some(_) => None,
        };
        if let Some(cwd) = cwd {
            started(root, &cwd, command, 0, &mut app.entries);
        }
    }
    app.entries.sort();
    app.entries.dedup();
    app
}

/// Add the scripts that shell line `command`, run in `cwd`, starts. What cannot be read adds nothing.
fn started(root: &Path, cwd: &str, command: &str, depth: usize, out: &mut Vec<String>) {
    // A `cd` moves everything after it: leave such a line alone.
    if depth > MAX_DEPTH || command.split_whitespace().any(|w| w == "cd") {
        return;
    }
    for part in command.split(['&', '|', ';']) {
        let mut words = part.split_whitespace().map(|w| w.trim_matches(['"', '\''])).skip_while(|w| *w == "cross-env" || is_assignment(w));
        let Some(program) = words.next() else { continue };
        let rest: Vec<&str> = words.collect();
        if RUNNERS.contains(&program) {
            // Every script it names: an extra one (`--import ./hook.js`) runs there too.
            let named = rest.iter().filter_map(|w| normalize(&join(cwd, w))).filter(|f| crate::js::EXTS.contains(&crate::util::ext(f)) && root.join(f).is_file());
            out.extend(named);
        }
        if PACKAGE_MANAGERS.contains(&program) {
            // A flag before the name (`--prefix web`, `-w api`) may lead to another package.
            let name = match rest.as_slice() {
                ["run" | "run-script", name, ..] | [name, ..] if !name.starts_with('-') => *name,
                _ => continue,
            };
            let package = std::fs::read_to_string(root.join(join(cwd, "package.json"))).unwrap_or_default();
            let package: serde_json::Value = serde_json::from_str(&package).unwrap_or_default();
            if let Some(script) = package["scripts"][name].as_str() {
                started(root, cwd, script, depth + 1, out);
            }
        }
    }
}

/// `PORT=3000`
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(command: &str) -> Vec<String> {
        let d = tempfile::tempdir().unwrap();
        for f in ["web/server.js", "web/hook.mjs", "web/api/main.ts"] {
            std::fs::create_dir_all(d.path().join(f).parent().unwrap()).unwrap();
            std::fs::write(d.path().join(f), "").unwrap();
        }
        let scripts = r#"{"scripts":{"serve":"PORT=1 node ./server.js","start":"npm run build && npm run serve","build":"vite build","loop":"npm run loop"}}"#;
        std::fs::write(d.path().join("web/package.json"), scripts).unwrap();
        let mut out = Vec::new();
        started(d.path(), "web", command, 0, &mut out);
        out
    }

    #[test]
    fn a_plain_command_names_its_script() {
        assert_eq!(entries("node server.js"), ["web/server.js"]);
        assert_eq!(entries("NODE_ENV=test cross-env A=b node --import ./hook.mjs server.js --port 1"), ["web/hook.mjs", "web/server.js"]);
        assert_eq!(entries("tsx watch 'api/main.ts'"), ["web/api/main.ts"]);
        assert_eq!(entries("vite build && node server.js"), ["web/server.js"]);
    }

    #[test]
    fn a_package_script_is_followed() {
        for c in ["npm run serve", "npm start", "pnpm serve", "yarn start", "bun run serve"] {
            assert_eq!(entries(c), ["web/server.js"], "{c}");
        }
        assert!(entries("npm run loop").is_empty());
    }

    #[test]
    fn what_cannot_be_read_names_nothing() {
        for c in ["vite", "npx next dev", "node missing.js", "cd api && node main.ts", "npm --prefix api run serve", "npm run", "", "node $ENTRY"] {
            assert!(entries(c).is_empty(), "{c}");
        }
    }
}
