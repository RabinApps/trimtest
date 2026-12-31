//! Issue 192: a Playwright spec opens the app through a server, so nothing links it to the app's files. One spec that
//! does reach a changed file says nothing about the others: the file is still reported, and `--strict` runs them all.
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const APP: &str = "public/app.js";
const BUTTON: &str = "import { test, expect } from '@playwright/test';\ntest('b', async ({ page }) => { await page.goto('/'); await expect(page.locator('#open')).toBeVisible(); });\n";
const TOOL: &str =
    "import { test, expect } from '@playwright/test';\nimport { execFileSync } from 'node:child_process';\ntest('n', () => { expect(String(execFileSync('node', ['--version']))).toMatch(/^v/); });\n";
const LABEL: &str = "import { test, expect } from '@playwright/test';\nimport { label } from '../public/app.js';\ntest('l', () => { expect(label()).toBe('Open'); });\n";
const HELPED: &str = "import { test } from '@playwright/test';\nimport { open } from './support/open.js';\ntest('h', async ({ page }) => open(page));\n";

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

/// The app of the issue with `button.spec.js`, plus `extra` files, committed.
fn app(extra: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"mini","private":true,"type":"module","devDependencies":{"@playwright/test":"1.63.0"}}"#);
    write(
        p,
        "playwright.config.js",
        "import { defineConfig } from '@playwright/test';\nexport default defineConfig({ testDir: 'tests', use: { baseURL: 'http://localhost:8099' }, webServer: { command: 'node server.js', port: 8099 } });\n",
    );
    write(p, "server.js", "import http from 'node:http';\nhttp.createServer(() => {}).listen(8099);\n");
    write(p, APP, "export const label = () => 'Open';\n");
    write(p, "tests/button.spec.js", BUTTON);
    for (rel, src) in extra {
        write(p, rel, src);
    }
    git(p, &["init", "-q"]);
    git(p, &["add", "."]);
    git(p, &["commit", "-qm", "x"]);
    d
}

fn select(d: &TempDir, args: &[&str]) -> (Option<i32>, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["select", "--base", "HEAD"]).args(args).output().unwrap();
    (o.status.code(), String::from_utf8(o.stdout).unwrap())
}

fn json(d: &TempDir) -> serde_json::Value {
    serde_json::from_str(&select(d, &["--json"]).1).unwrap()
}

fn paths(d: &TempDir, args: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = select(d, &[&["--paths"], args].concat()).1.lines().map(str::to_string).collect();
    v.sort();
    v
}

#[test]
fn a_spec_that_starts_a_process_does_not_speak_for_the_others() {
    let d = app(&[("tests/tool.spec.js", TOOL)]);
    write(d.path(), APP, "export const label = () => 'Close';\n");
    let v = json(&d);
    assert_eq!(v["unobserved"], serde_json::json!([APP]), "{v}");
    assert_eq!(v["uncertain"], true, "{v}");
    assert_eq!(paths(&d, &[]), ["tests/tool.spec.js"], "the default still only warns");
    assert_eq!(paths(&d, &["--strict"]), ["tests/button.spec.js", "tests/tool.spec.js"]);
    // The file is reached by one test, so the message must not say that none reaches it.
    let (_, text) = select(&d, &[]);
    assert!(text.contains("tests that were not selected may use") && text.contains("[map]") && !text.contains("no test is known to reach"), "{text}");
}

#[test]
fn a_spec_that_imports_a_helper_from_the_app_does_not_speak_for_the_others() {
    let d = app(&[("tests/label.spec.js", LABEL)]);
    write(d.path(), APP, "export const label = () => 'Close';\n");
    assert_eq!(json(&d)["unobserved"], serde_json::json!([APP]));
    assert_eq!(paths(&d, &["--strict"]), ["tests/button.spec.js", "tests/label.spec.js"]);
}

#[test]
fn nothing_is_reported_when_every_spec_is_selected_or_a_map_rule_covers_the_file() {
    let d = app(&[("tests/tool.spec.js", TOOL)]);
    write(d.path(), APP, "export const label = () => 'Close';\n");
    write(d.path(), "tests/button.spec.js", &format!("{BUTTON}// again\nexport const x = 1;\n"));
    assert_eq!(json(&d)["unobserved"], serde_json::json!([]), "every spec runs");

    let d = app(&[("tests/tool.spec.js", TOOL), ("tests/other.spec.js", BUTTON), ("trimtest.toml", "[map]\n\"public/**\" = [\"tests/button.spec.js\"]\n")]);
    write(d.path(), APP, "export const label = () => 'Close';\n");
    assert_eq!(json(&d)["unobserved"], serde_json::json!([]), "the rule says which specs use it");
    assert_eq!(paths(&d, &["--strict"]), ["tests/button.spec.js", "tests/tool.spec.js"]);
}

/// Specs and the helpers beside them are not served by the app: their imports are all there is to know.
#[test]
fn a_changed_spec_or_test_helper_is_not_reported() {
    let d = app(&[("tests/helped.spec.js", HELPED), ("tests/support/open.js", "export const open = (page) => page.goto('/');\n")]);
    write(d.path(), "tests/support/open.js", "export const open = (page) => page.goto('/x');\n");
    write(d.path(), "tests/helped.spec.js", &format!("{HELPED}export const x = 1;\n"));
    assert_eq!(json(&d)["unobserved"], serde_json::json!([]));
    assert_eq!(paths(&d, &["--strict"]), ["tests/helped.spec.js"]);
}

/// A unit test of another project is not part of the app either, though a spec that starts a process "reaches" it.
#[test]
fn a_changed_unit_test_is_not_reported() {
    let unit = "import { test } from 'vitest';\ntest('u', () => {});\n";
    let pkg = r#"{"name":"mini","private":true,"type":"module","devDependencies":{"@playwright/test":"1.63.0","vitest":"3.0.0"}}"#;
    let d = app(&[("package.json", pkg), ("vitest.config.js", "export default { test: { include: ['src/**/*.test.js'] } };\n"), ("tests/tool.spec.js", TOOL), ("src/a.test.js", unit)]);
    write(d.path(), "src/a.test.js", &format!("{unit}export const x = 1;\n"));
    let v = json(&d);
    assert!(v["adapters"].as_array().unwrap().iter().any(|a| a["adapter"] == "vitest" && a["selected"][0]["test"] == "src/a.test.js"), "{v}");
    assert_eq!(v["unobserved"], serde_json::json!([]), "{v}");
}

/// `webServer.command` names the server, so a change to it or to what it imports reaches every spec of the config. The
/// server starts a process, which does not make the specs depend on every file.
#[test]
fn a_change_to_the_server_the_config_starts_selects_every_spec() {
    let server = "import http from 'node:http';\nimport { port } from './lib/port.js';\nimport { exec } from 'node:child_process';\nexec('true');\nhttp.createServer(() => {}).listen(port);\n";
    let d = app(&[("server.js", server), ("lib/port.js", "export const port = 8099;\n"), ("tests/other.spec.js", BUTTON), ("tests/tool.spec.js", TOOL)]);
    for (file, src) in [("server.js", format!("{server}export const x = 1;\n")), ("lib/port.js", "export const port = 8098;\n".into())] {
        write(d.path(), file, &src);
        assert_eq!(paths(&d, &[]), ["tests/button.spec.js", "tests/other.spec.js", "tests/tool.spec.js"], "{file}");
        assert_eq!(json(&d)["unobserved"], serde_json::json!([]), "{file}");
        git(d.path(), &["checkout", "-q", "."]);
    }
    write(d.path(), APP, "export const label = () => 'Close';\n");
    assert_eq!(paths(&d, &[]), ["tests/tool.spec.js"]);
}

fn said(d: &TempDir, command: &str) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg(command).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stderr).unwrap()
}

#[test]
fn check_and_detect_say_that_nothing_links_the_specs_to_the_app() {
    let d = app(&[("tests/admin/a.spec.js", BUTTON)]);
    for command in ["check", "detect"] {
        let text = said(&d, command);
        assert!(text.contains("playwright.config.js") && text.contains("[map]\n  \"public/**\" = [\"tests/**\"]\n"), "{command}: {text}");
    }
    // Two configs over one app: the printed block is one table that loads as it is.
    write(d.path(), "playwright.smoke.config.js", "export default { testDir: 'smoke', use: { baseURL: 'http://localhost:1' } };\n");
    write(d.path(), "smoke/s.spec.js", BUTTON);
    let text = said(&d, "check");
    assert!(text.contains("\"public/**\" = [\"smoke/**\", \"tests/**\"]"), "{text}");
    write(d.path(), "trimtest.toml", &text[text.find("[map]").unwrap()..]);
    assert!(!said(&d, "check").contains("note:"), "a rule links them");
    std::fs::remove_file(d.path().join("playwright.smoke.config.js")).unwrap();
    write(d.path(), "trimtest.toml", "");
    write(d.path(), "playwright.config.js", "export default { testDir: 'tests' };\n");
    assert!(!said(&d, "check").contains("note:"), "nothing says that these specs open an app");
}
