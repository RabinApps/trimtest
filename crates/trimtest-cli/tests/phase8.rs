//! Jest and Playwright through their real runners. Each test skips unless an environment variable
//! points at a directory whose `node_modules` has the tool:
//!   TRIMTEST_JEST_DIR=/path/with/node_modules (jest@29)
//!   TRIMTEST_PLAYWRIGHT_DIR=/path/with/node_modules (@playwright/test, browsers installed)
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
        eprintln!("skipping: {var} not set");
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
