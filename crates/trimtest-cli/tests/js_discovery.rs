//! Which files each JavaScript adapter treats as tests, in the shapes a pnpm monorepo uses.
//! No real runner is needed.
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

fn git(d: &Path, args: &[&str]) {
    let o = Command::new("git").current_dir(d).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn commit(d: &Path) {
    git(d, &["init", "-q"]);
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "base"]);
}

fn json(d: &Path, args: &[&str]) -> serde_json::Value {
    let o = tm(d, args);
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&o.stderr)))
}

/// adapter name -> selected tests.
fn adapters(v: &serde_json::Value) -> BTreeMap<String, Vec<String>> {
    v["adapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            let mut t: Vec<String> = a["selected"].as_array().unwrap().iter().map(|s| s["test"].as_str().unwrap().to_string()).collect();
            t.sort();
            (a["adapter"].as_str().unwrap().to_string(), t)
        })
        .collect()
}

fn all_tests(d: &Path) -> BTreeMap<String, Vec<String>> {
    adapters(&json(d, &["select", "--full", "--json"]))
}

const VT: &str = "import { test } from 'vitest';\ntest('a', () => {});\n";

fn monorepo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"root","private":true,"devDependencies":{"@playwright/test":"1"}}"#);
    write(p, "pnpm-workspace.yaml", "packages:\n  - \"apps/*\"\n");
    write(p, "scripts/ports.test.mjs", "import test from 'node:test';\ntest('p', () => {});\n");

    write(p, "apps/api/package.json", r#"{"name":"api","devDependencies":{"vitest":"4"}}"#);
    write(
        p,
        "apps/api/vitest.config.ts",
        "export default defineConfig({\n  test: {\n    include: [\"tests/**/*.test.ts\"],\n    coverage: { provider: \"v8\", reporter: [\"text\"], include: [\"src/**\"] },\n  },\n});\n",
    );
    write(p, "apps/api/src/app.ts", "export const a = 1;\n");
    write(p, "apps/api/src/stray.test.ts", VT);
    write(p, "apps/api/tests/app.test.ts", VT);

    write(p, "apps/web/package.json", r#"{"name":"web","devDependencies":{"vitest":"4","@playwright/test":"1"}}"#);
    write(
        p,
        "apps/web/vitest.config.ts",
        "export default defineConfig({\n  test: {\n    deps: { optimizer: { web: { include: [\"react\"] } } },\n    coverage: { reporter: [\"text\"], include: [\"src/**\"] },\n    projects: [\n      { extends: true, test: { name: \"unit\", include: [\"tests/**/*.test.ts\"] } },\n      { extends: true, test: { name: \"ui\", include: [\"tests/**/*.test.tsx\"] } },\n    ],\n  },\n});\n",
    );
    write(p, "apps/web/src/page.tsx", "export default 1;\n");
    write(p, "apps/web/tests/a.test.ts", VT);
    write(p, "apps/web/tests/b.test.tsx", VT);
    write(p, "apps/web/playwright.config.ts", "export default defineConfig({ testDir: \"./e2e\", testIgnore: [\"**/visual/**\"] });\n");
    write(
        p,
        "apps/web/playwright.local.config.ts",
        "export default defineConfig({ testDir: \"./e2e-local\", testMatch: \"**/*.spec.ts\", testIgnore: [\"**/console/**\"], projects: [{ name: \"c\" }, { name: \"w\", testMatch: /clip\\.spec\\.ts/ }] });\n",
    );
    for f in ["e2e/home.spec.ts", "e2e/visual/v.spec.ts", "e2e-local/db.spec.ts", "e2e-local/console/c.spec.ts"] {
        write(p, &format!("apps/web/{f}"), "import { test } from '@playwright/test';\ntest('x', () => {});\n");
    }
    d
}

#[test]
fn each_adapter_lists_what_its_runner_would() {
    let d = monorepo();
    let got = all_tests(d.path());
    let want: BTreeMap<String, Vec<String>> = [
        ("node-test", vec!["scripts/ports.test.mjs"]),
        ("playwright@apps/web", vec!["apps/web/e2e/home.spec.ts"]),
        ("playwright@apps/web#local", vec!["apps/web/e2e-local/db.spec.ts"]),
        ("vitest@apps/api", vec!["apps/api/tests/app.test.ts"]),
        ("vitest@apps/web", vec!["apps/web/tests/a.test.ts", "apps/web/tests/b.test.tsx"]),
    ]
    .into_iter()
    .map(|(a, t)| (a.to_string(), t.into_iter().map(String::from).collect()))
    .collect();
    assert_eq!(got, want);
}

#[test]
fn run_names_the_extra_config_and_node_test_files() {
    let d = monorepo();
    let o = tm(d.path(), &["run", "--full", "--dry-run"]);
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(s.contains("playwright test -c playwright.local.config.ts"), "{s}");
    assert!(s.contains("node --test scripts/ports.test.mjs"), "a full run must not use node's default globs: {s}");
}

#[test]
fn an_unreadable_vitest_include_keeps_the_default_naming_rule() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"a","devDependencies":{"vitest":"4"}}"#);
    write(p, "vitest.config.ts", "export default { test: { include: [...base, 'spec/**/*.ts'] } };\n");
    write(p, "src/a.test.ts", VT);
    write(p, "spec/b.ts", VT);
    assert_eq!(all_tests(p)["vitest"], ["spec/b.ts", "src/a.test.ts"]);
}

#[test]
fn a_playwright_config_with_no_readable_tests_is_loud_and_still_runs() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"a","devDependencies":{"@playwright/test":"1"}}"#);
    write(p, "playwright.config.ts", "const testDir = defineBddConfig({});\nexport default defineConfig({ testDir });\n");
    write(p, "src/a.ts", "export const a = 1;\n");
    commit(p);
    write(p, "src/a.ts", "export const a = 2;\n");
    let v = json(p, &["select", "--base", "HEAD", "--json"]);
    assert_eq!(v["uncertain"], true, "{v}");
    assert!(v["adapters"][0]["full"].is_string(), "{v}");
    let o = tm(p, &["run", "--base", "HEAD", "--dry-run"]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("playwright test"), "{}", String::from_utf8_lossy(&o.stdout));
}

#[test]
fn a_shared_change_selects_only_its_importers() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"root","private":true}"#);
    write(p, "pnpm-workspace.yaml", "packages:\n  - \"apps/*\"\n  - \"packages/*\"\n");
    write(p, "packages/shared/package.json", r#"{"name":"@x/shared","exports":{"./*":"./src/*.ts"}}"#);
    write(p, "packages/shared/src/money.ts", "export const m = 1;\n");
    write(p, "apps/api/package.json", r#"{"name":"api","devDependencies":{"vitest":"4"}}"#);
    write(p, "apps/api/tests/uses.test.ts", "import { m } from '@x/shared/money';\ntest('a', () => m);\n");
    write(p, "apps/api/tests/other.test.ts", VT);
    commit(p);
    write(p, "packages/shared/src/money.ts", "export const m = 2;\n");
    let v = json(p, &["select", "--base", "HEAD", "--json"]);
    assert_eq!(adapters(&v)["vitest@apps/api"], ["apps/api/tests/uses.test.ts"]);
}

#[test]
fn the_strict_reason_names_the_change() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"a","devDependencies":{"vitest":"4"}}"#);
    write(p, "a.test.ts", VT);
    write(p, "logo.png", "1");
    commit(p);
    write(p, "logo.png", "2");
    let v = json(p, &["select", "--base", "HEAD", "--strict", "--json"]);
    assert!(v["adapters"][0]["full"].as_str().unwrap().contains("logo.png"), "{v}");
}

#[test]
fn a_report_redirected_into_the_repo_is_not_a_change() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"a","devDependencies":{"vitest":"4"}}"#);
    write(p, "a.test.ts", VT);
    commit(p);
    let report = std::fs::File::create(p.join("select.json")).unwrap();
    let st = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(p).args(["select", "--base", "HEAD", "--json"]).stdout(report).status().unwrap();
    assert!(st.success());
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p.join("select.json")).unwrap()).unwrap();
    assert_eq!(v["changed"], serde_json::json!([]), "{v}");
}

#[cfg(unix)]
#[test]
fn the_installer_adds_itself_to_github_path() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    // A release laid out the way the installer downloads it, for whichever target this machine is.
    for target in ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
        let name = format!("trimtest-{target}");
        write(p, &format!("{name}/trimtest"), "#!/bin/sh\necho trimtest 0.0.0\n");
        let sh = format!("tar czf {name}.tar.gz {name} && (sha256sum {name}.tar.gz || shasum -a 256 {name}.tar.gz) > {name}.tar.gz.sha256");
        assert!(Command::new("sh").current_dir(p).args(["-c", &sh]).status().unwrap().success());
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh");
    let (bin, github_path) = (p.join("bin"), p.join("github_path"));
    let st = Command::new("sh").arg(script).env("TRIMTEST_BASE_URL", format!("file://{}", p.display())).env("TRIMTEST_INSTALL_DIR", &bin).env("GITHUB_PATH", &github_path).status().unwrap();
    assert!(st.success());
    assert_eq!(std::fs::read_to_string(github_path).unwrap_or_default().trim(), bin.to_str().unwrap());
}

#[test]
fn a_file_some_adapter_reaches_is_not_unobserved() {
    // SupDesk: a `packages/shared` file imported by one app's tests is also tracked by every other app,
    // and each app without an importing test reported it unobserved, so strict mode ran everything.
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"root","private":true}"#);
    write(p, "pnpm-workspace.yaml", "packages:\n  - \"apps/*\"\n  - \"packages/*\"\n");
    write(p, "packages/shared/package.json", r#"{"name":"@x/shared","main":"./src/index.ts"}"#);
    write(p, "packages/shared/src/index.ts", "export const m = 1;\n");
    for app in ["a", "b"] {
        write(p, &format!("apps/{app}/package.json"), &format!(r#"{{"name":"{app}","devDependencies":{{"vitest":"4"}}}}"#));
        write(p, &format!("apps/{app}/tests/plain.test.ts"), VT);
    }
    write(p, "apps/a/tests/uses.test.ts", "import { m } from '@x/shared';\ntest('a', () => m);\n");
    commit(p);
    write(p, "packages/shared/src/index.ts", "export const m = 2;\n");
    let v = json(p, &["select", "--base", "HEAD", "--strict", "--json"]);
    assert_eq!(v["unobserved"], serde_json::json!([]), "{v}");
    assert_eq!(adapters(&v)["vitest@apps/a"], ["apps/a/tests/uses.test.ts"]);
    assert!(adapters(&v)["vitest@apps/b"].is_empty(), "{v}");
}

#[test]
fn guessing_for_an_unreadable_playwright_config_never_hides_unit_tests() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"a","devDependencies":{"jest":"30","@playwright/test":"1"}}"#);
    write(p, "playwright.config.ts", "export default defineConfig({ testDir: process.env.DIR });\n");
    write(p, "tests/unit.test.ts", "test('a', () => {});\n");
    assert_eq!(all_tests(p)["jest"], ["tests/unit.test.ts"]);
}

#[test]
fn sharding_keeps_a_blind_playwright_config_on_one_shard() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"a","devDependencies":{"@playwright/test":"1"}}"#);
    write(p, "playwright.config.ts", "const testDir = defineBddConfig({});\nexport default defineConfig({ testDir });\n");
    let shards: Vec<bool> = ["1/2", "2/2"].iter().map(|s| String::from_utf8_lossy(&tm(p, &["run", "--full", "--dry-run", "--shard", s]).stdout).contains("playwright test")).collect();
    assert_eq!(shards, [true, false]);
}

/// #135: Playwright's default names match `*.test.js`, so a `node:test` file under its `testDir` was listed by both
/// adapters. Playwright finds no tests in such a file and exits 1 when it is the only one it is given.
#[test]
fn a_node_test_file_under_a_playwright_config_has_one_owner() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "tool/dv/package.json", r#"{"name":"dv","devDependencies":{"@playwright/test":"1"}}"#);
    write(p, "tool/dv/playwright.config.js", "module.exports = { testDir: './tests' };\n");
    write(p, "tool/dv/tests/a.spec.js", "const { test } = require('@playwright/test');\ntest('a', () => {});\n");
    write(p, "tool/dv/tests/b.test.js", "const { chromium } = require('@playwright/test');\nconst test = require('node:test');\ntest('b', () => chromium);\n");
    // Playwright's own tests, that only use node:test's mocks or name it in a comment.
    write(p, "tool/dv/tests/mocks.spec.js", "import { mock } from 'node:test';\nimport { test } from './fixtures.js';\ntest('m', () => mock.fn());\n");
    write(p, "tool/dv/tests/default.spec.js", "import nodeTest from 'node:test';\nimport { test } from './fixtures.js';\ntest('m', () => nodeTest.mock.fn());\n");
    write(p, "tool/dv/tests/note.spec.js", "// was: import test from 'node:test'\nimport { test } from './fixtures.js';\ntest('n', () => {});\n");
    write(p, "tool/dv/tests/fixtures.js", "export { test } from '@playwright/test';\n");
    let got = all_tests(p);
    let of = |names: &[&str]| -> Vec<String> { names.iter().map(|n| format!("tool/dv/tests/{n}")).collect() };
    assert_eq!(got["playwright@tool/dv"], of(&["a.spec.js", "default.spec.js", "mocks.spec.js", "note.spec.js"]));
    assert!(got["node-test@tool/dv"].contains(&"tool/dv/tests/b.test.js".to_string()), "{got:?}");
}

/// #135: when every file is a `node:test` file, both adapters reported the same counts.
#[test]
fn a_playwright_config_over_node_tests_only_is_not_a_playwright_project() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"dv","devDependencies":{"@playwright/test":"1"}}"#);
    write(p, "playwright.config.js", "module.exports = { use: { headless: true } };\n");
    write(p, "src/a.js", "export const a = 1;\n");
    write(p, "test/a.test.mjs", "import { describe, it } from 'node:test';\nimport { a } from '../src/a.js';\ndescribe('a', () => { it('is', () => a); });\n");
    write(p, "test/b.test.mjs", "import test from 'node:test';\ntest('b', () => {});\n");
    commit(p);
    let o = tm(p, &["detect"]);
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(s.contains("node-test") && !s.contains("playwright"), "{s}");
    write(p, "src/a.js", "export const a = 2;\n");
    let v = json(p, &["select", "--base", "HEAD", "--json"]);
    assert_eq!(adapters(&v)["node-test"], ["test/a.test.mjs"], "{v}");
    // The first Playwright spec brings the project back.
    write(p, "test/c.spec.mjs", "import { test } from '@playwright/test';\ntest('c', () => {});\n");
    let got = all_tests(p);
    assert_eq!(got["playwright"], ["test/c.spec.mjs"]);
    assert_eq!(got["node-test"], ["test/a.test.mjs", "test/b.test.mjs"]);
}
