//! Jest and Playwright through their real runners. Each test skips unless an environment variable
//! points at a directory whose `node_modules` has the tool:
//!   TRIMTEST_JEST_DIR=/path/with/node_modules (jest@29)
//!   TRIMTEST_PLAYWRIGHT_DIR=/path/with/node_modules (@playwright/test, browsers installed)
mod common;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// A temp repo whose node_modules is a symlink to the shared install, or None to skip.
fn repo_with_tools(var: &str, files: &[(&str, &str)]) -> Option<tempfile::TempDir> {
    let Some(dir) = std::env::var_os(var).map(PathBuf::from).filter(|d| d.join("node_modules").exists()) else {
        common::skip_or_fail(if var.contains("JEST") { "jest" } else { "playwright" }, &format!("{var} is not set or has no node_modules"));
        return None;
    };
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    link_dir(&dir.join("node_modules"), &d.path().join("node_modules"));
    Some(d)
}

/// A directory symlink on Unix; a junction on Windows (needs no privilege, unlike a symlink).
fn link_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        // mklink reads a `/` as a switch, so both paths must use backslashes (an env var may hold `D:\a\_temp/jest`).
        let win = |p: &Path| p.to_string_lossy().replace('/', "\\");
        let o = Command::new("cmd").args(["/C", "mklink", "/J"]).arg(win(link)).arg(win(target)).output().unwrap();
        assert!(o.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&o.stderr));
    }
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    bin().arg("--root").arg(d).args(args).output().unwrap()
}

fn selected(d: &Path) -> BTreeSet<String> {
    String::from_utf8_lossy(&tm(d, &["select", "--paths"]).stdout).lines().map(String::from).collect()
}

#[test]
fn jest_recording_selects_by_executed_function_and_the_runner_reports_failures() {
    let Some(d) = repo_with_tools(
        "TRIMTEST_JEST_DIR",
        &[
            ("package.json", r#"{"name":"j","private":true,"devDependencies":{"jest":"29"}}"#),
            ("src/math.js", "function add(a, b) { return a + b; }\nfunction mul(a, b) { return a * b; }\nmodule.exports = { add, mul };\n"),
            ("src/math.test.js", "const { add } = require('./math');\ntest('add', () => expect(add(1, 2)).toBe(3));\n"),
            ("src/mul.test.js", "const { mul } = require('./math');\ntest('mul', () => expect(mul(2, 3)).toBe(6));\n"),
            ("src/other.test.js", "test('other', () => expect(1).toBe(1));\n"),
        ],
    ) else {
        return;
    };
    let o = tm(d.path(), &["record", "--coverage"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // Only `add` changes (and breaks): just the test that executes it is selected, and it fails.
    write(d.path(), "src/math.js", "function add(a, b) { return a - b; }\nfunction mul(a, b) { return a * b; }\nmodule.exports = { add, mul };\n");
    assert_eq!(selected(d.path()), ["src/math.test.js".to_string()].into_iter().collect::<BTreeSet<_>>());
    assert_eq!(tm(d.path(), &["run"]).status.code(), Some(1), "a failing selected test fails the run");
}

#[test]
fn playwright_runs_regex_escaped_paths_in_a_real_browser() {
    let Some(d) = repo_with_tools(
        "TRIMTEST_PLAYWRIGHT_DIR",
        &[
            ("package.json", r#"{"name":"p","private":true,"devDependencies":{"@playwright/test":"1"}}"#),
            ("playwright.config.ts", "import { defineConfig } from '@playwright/test';\nexport default defineConfig({ testDir: './e2e', reporter: 'line' });\n"),
            ("src/greet.ts", "export const greet = (n: string) => 'hi ' + n;\n"),
            ("e2e/(auth)/login[id].spec.ts", "import { test, expect } from '@playwright/test';\nimport { greet } from '../../src/greet';\ntest('login', async ({ page }) => {\n  await page.setContent('<h1>' + greet('a') + '</h1>');\n  await expect(page.locator('h1')).toHaveText('hi a');\n});\n"),
            ("e2e/plain.spec.ts", "import { test, expect } from '@playwright/test';\ntest('plain', async () => { expect(1 + 1).toBe(2); });\n"),
            // A failing run writes test-results/ into the project; a real project ignores it, and so must this fixture,
            // or the second run reports that output as an untraced change and exits 3.
            (".gitignore", "test-results/\nplaywright-report/\n"),
        ],
    ) else {
        return;
    };
    assert!(tm(d.path(), &["record"]).status.success());
    write(d.path(), "src/greet.ts", "export const greet = (n: string) => 'yo ' + n;\n");
    assert_eq!(selected(d.path()), ["e2e/(auth)/login[id].spec.ts".to_string()].into_iter().collect::<BTreeSet<_>>());
    assert_eq!(tm(d.path(), &["run"]).status.code(), Some(1), "the escaped path must reach the real spec, which now fails");
    write(d.path(), "src/greet.ts", "export const greet = (n: string) => 'hi ' + n;\n");
    assert_eq!(tm(d.path(), &["run"]).status.code(), Some(0), "and passes once fixed");
}

#[test]
fn playwright_recording_follows_what_the_browser_executed_and_keeps_the_static_floor() {
    let Some(d) = repo_with_tools(
        "TRIMTEST_PLAYWRIGHT_DIR",
        &[
            ("package.json", r#"{"name":"p","private":true,"devDependencies":{"@playwright/test":"1"}}"#),
            ("playwright.config.ts", "import { defineConfig } from '@playwright/test';\nexport default defineConfig({ testDir: './e2e', reporter: 'line' });\n"),
            ("trimtest.toml", "[map]\n\"api/**\" = [\"e2e/page.spec.ts\"]\n\"public/**/*.css\" = [\"e2e/page.spec.ts\"]\n"),
            ("api/server.ts", "export const handler = () => 'ok';\n"),
            ("public/index.html", "<!doctype html><link rel=\"stylesheet\" href=\"style.css\"><script src=\"used.js\"></script>\n"),
            ("public/other.html", "<!doctype html><script src=\"unused.js\"></script>\n"),
            ("public/style.css", "body { color: red; }\n"),
            ("public/used.js", "document.title = 'used';\n"),
            ("public/unused.js", "document.title = 'unused';\n"),
            ("e2e/helpers.ts", "export const title = 'used';\n"),
            (
                "e2e/page.spec.ts",
                "import { test, expect } from '@playwright/test';\nimport path from 'path';\nimport { title } from './helpers';\ntest('page', async ({ page }) => {\n  await page.goto('file://' + path.resolve('public/index.html'));\n  await expect(page).toHaveTitle(title);\n});\n",
            ),
            ("e2e/plain.spec.ts", "import { test, expect } from '@playwright/test';\ntest('plain', async () => { expect(1 + 1).toBe(2); });\n"),
        ],
    ) else {
        return;
    };
    let o = tm(d.path(), &["record", "--coverage"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    let files: Vec<&str> = map["rec"]["playwright"]["e2e/page.spec.ts"]["files"].as_array().expect("page.spec.ts was measured").iter().filter_map(|f| f.as_str()).collect();
    assert!(files.contains(&"public/used.js"), "{files:?}");
    assert!(!files.contains(&"public/unused.js"), "{files:?}");
    assert!(map["rec"]["playwright"].get("e2e/plain.spec.ts").is_some(), "a spec that never opens a page is measured in the worker");

    let page_spec = || ["e2e/page.spec.ts".to_string()].into_iter().collect::<BTreeSet<_>>();
    let edit = |rel: &str, from: &str, to: &str| {
        let t = std::fs::read_to_string(d.path().join(rel)).unwrap();
        write(d.path(), rel, &t.replace(from, to));
    };

    // The page never loaded this script.
    edit("public/unused.js", "'unused'", "'still unused'");
    assert_eq!(selected(d.path()), BTreeSet::new());
    edit("public/unused.js", "'still unused'", "'unused'");

    // The page executed this one.
    edit("public/used.js", "'used'", "'used!'");
    assert_eq!(selected(d.path()), page_spec());
    edit("public/used.js", "'used!'", "'used'");

    // The document itself is a repository file the browser loaded.
    edit("public/index.html", "used.js", "used.js?v=2");
    assert_eq!(selected(d.path()), page_spec());
    edit("public/index.html", "used.js?v=2", "used.js");

    // Node-side code the spec imports never runs in the browser: the static edge stays.
    edit("e2e/helpers.ts", "'used'", "'used!'");
    assert_eq!(selected(d.path()), page_spec());
    edit("e2e/helpers.ts", "'used!'", "'used'");

    // Backend code and stylesheets are invisible to JS coverage: [map] still routes them.
    edit("api/server.ts", "'ok'", "'changed'");
    assert_eq!(selected(d.path()), page_spec());
    edit("api/server.ts", "'changed'", "'ok'");
    edit("public/style.css", "red", "blue");
    assert_eq!(selected(d.path()), page_spec());
}
