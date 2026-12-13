//! Cases found in review of the discovery rules: each one used to skip, or misfile, a test.
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).env_remove("GITHUB_OUTPUT").output().unwrap()
}

fn commit(d: &Path) {
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-qm", "base"]] {
        let o = Command::new("git").current_dir(d).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
}

fn json(d: &Path, args: &[&str]) -> serde_json::Value {
    let o = tm(d, args);
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&o.stderr)))
}

fn tests(v: &serde_json::Value, adapter: &str) -> Vec<String> {
    let a = v["adapters"].as_array().unwrap().iter().find(|a| a["adapter"] == adapter).unwrap_or_else(|| panic!("no {adapter}: {v}"));
    let mut t: Vec<String> = a["selected"].as_array().unwrap().iter().map(|s| s["test"].as_str().unwrap().to_string()).collect();
    t.sort();
    t
}

fn listed(d: &Path, adapter: &str) -> Vec<String> {
    tests(&json(d, &["select", "--full", "--json"]), adapter)
}

fn project(pkg: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "package.json", pkg);
    for (f, c) in files {
        write(d.path(), f, c);
    }
    d
}

const VITEST: &str = r#"{"name":"a","devDependencies":{"vitest":"3"}}"#;
const PW: &str = r#"{"name":"a","devDependencies":{"@playwright/test":"1"}}"#;
const VT: &str = "import { test } from 'vitest';\ntest('a', () => {});\n";
const PT: &str = "import { test } from '@playwright/test';\ntest('x', () => {});\n";

#[test]
fn a_config_change_reclassifies_cached_files() {
    let d = project(VITEST, &[("vitest.config.ts", "export default { test: { include: ['unit/*.ts'] } };\n"), ("unit/a.ts", VT), ("cases/check.ts", VT), (".gitignore", ".trimtest/\n")]);
    let p = d.path();
    commit(p);
    assert!(tm(p, &["record"]).status.success());
    write(p, "vitest.config.ts", "export default { test: { include: ['unit/*.ts', 'cases/*.ts'] } };\n");
    assert_eq!(listed(p, "vitest"), ["cases/check.ts", "unit/a.ts"]);
}

#[test]
fn a_vitest_exclude_star_does_not_cross_directories() {
    let d = project(VITEST, &[("vitest.config.ts", "export default { test: { include: ['unit/**/*.test.ts'], exclude: ['unit/*.test.ts'] } };\n"), ("unit/a.test.ts", VT), ("unit/sub/b.test.ts", VT)]);
    assert_eq!(listed(d.path(), "vitest"), ["unit/sub/b.test.ts"]);
}

#[test]
fn an_unreadable_vitest_config_runs_in_full_and_ignores_coverage_globs() {
    let config = "const inc = process.env.X;\nexport default { test: { include: inc }, coverage: { include: ['src/test-utils/**'] } };\n";
    let d = project(VITEST, &[("vitest.config.ts", config), ("src/test-utils/helper.ts", "export const h = 1;\n"), ("src/a.test.ts", VT), ("checks/a.check.ts", VT)]);
    let p = d.path();
    commit(p);
    assert_eq!(listed(p, "vitest"), ["src/a.test.ts"]);
    write(p, "checks/a.check.ts", "import { test } from 'vitest';\ntest('b', () => {});\n");
    let v = json(p, &["select", "--base", "HEAD", "--json"]);
    assert!(v["adapters"][0]["full"].is_string(), "{v}");
    assert_eq!(v["uncertain"], true, "the reason is reported even though some tests are listed: {v}");
}

#[test]
fn a_project_that_does_not_extend_keeps_its_own_excludes() {
    let config = "export default { test: { exclude: ['cases/**'], projects: [{ extends: false, test: { include: ['cases/*.ts'] } }] } };\n";
    let d = project(VITEST, &[("vitest.config.ts", config), ("cases/check.ts", VT)]);
    assert_eq!(listed(d.path(), "vitest"), ["cases/check.ts"]);
}

#[test]
fn inherited_globs_follow_the_project_root() {
    let config = "export default { test: { include: ['cases/*.ts'], projects: [{ extends: true, test: { root: 'app' } }] } };\n";
    let d = project(VITEST, &[("vitest.config.ts", config), ("app/cases/check.ts", VT)]);
    assert_eq!(listed(d.path(), "vitest"), ["app/cases/check.ts"]);
}

#[test]
fn a_playwright_regex_sees_the_absolute_path() {
    let d = project(PW, &[("e2e/critical.ts", PT), ("e2e/b.spec.ts", PT)]);
    let p = d.path();
    let abs = dunce_path(p).replace('\\', "/").replace('/', "\\/").replace('.', "\\.");
    write(p, "playwright.config.ts", &format!("export default {{ testDir: 'e2e', testMatch: [/^{abs}\\/e2e\\/critical\\.ts$/, '*.spec.ts'] }};\n"));
    assert_eq!(listed(p, "playwright"), ["e2e/b.spec.ts", "e2e/critical.ts"]);
}

fn dunce_path(p: &Path) -> String {
    let c = p.canonicalize().unwrap().to_string_lossy().into_owned();
    c.strip_prefix(r"\\?\").map(String::from).unwrap_or(c)
}

#[test]
fn two_configs_with_one_label_stay_two_adapters() {
    let d = project(
        PW,
        &[("playwright.local.config.ts", "export default { testDir: 'a' };\n"), ("playwright.local.config.js", "export default { testDir: 'b' };\n"), ("a/x.spec.ts", PT), ("b/y.spec.ts", PT)],
    );
    assert_eq!(listed(d.path(), "playwright#playwright.local.config.ts"), ["a/x.spec.ts"]);
    assert_eq!(listed(d.path(), "playwright#playwright.local.config.js"), ["b/y.spec.ts"]);
}

#[test]
fn a_node_coverage_glob_is_not_a_test_path() {
    let pkg = r#"{"name":"a","scripts":{"test":"node --test --experimental-test-coverage --test-coverage-include \"src/*.js\""}}"#;
    let d = project(pkg, &[("test/check.js", "const assert = require('node:assert');\nassert.ok(true);\n"), ("src/a.js", "module.exports = 1;\n")]);
    assert_eq!(listed(d.path(), "node-test"), ["test/check.js"]);
    let pkg = r#"{"name":"a","scripts":{"test":"node --test --experimental-test-coverage only/one.js"}}"#;
    let d = project(pkg, &[("only/one.js", "1;\n"), ("test/check.js", "1;\n")]);
    assert_eq!(listed(d.path(), "node-test"), ["only/one.js"]);
}

#[test]
fn jest_keeps_files_playwright_does_not_match() {
    let pkg = r#"{"name":"a","devDependencies":{"jest":"30","@playwright/test":"1"}}"#;
    let d = project(pkg, &[("playwright.config.ts", "export default { testDir: 'tests', testMatch: '**/*.e2e.ts' };\n"), ("tests/unit.test.ts", "test('a', () => {});\n"), ("tests/flow.e2e.ts", PT)]);
    assert_eq!(listed(d.path(), "jest"), ["tests/unit.test.ts"]);
    assert_eq!(listed(d.path(), "playwright"), ["tests/flow.e2e.ts"]);
}

#[test]
fn a_child_config_does_not_remove_the_parents_own_suite() {
    let d = project(PW, &[("e2e/checkout.spec.ts", PT), ("pkg/package.json", PW), ("pkg/playwright.config.ts", "export default { testDir: 'e2e' };\n"), ("pkg/e2e/c.spec.ts", PT)]);
    assert_eq!(listed(d.path(), "playwright"), ["e2e/checkout.spec.ts"]);
    assert_eq!(listed(d.path(), "playwright@pkg"), ["pkg/e2e/c.spec.ts"]);
}

#[test]
fn no_vitest_warning_without_vitest() {
    let d = project(r#"{"name":"a","devDependencies":{"jest":"30"}}"#, &[("vite.config.ts", "export default defineConfig(makeConfig());\n"), ("a.test.js", "test('a', () => {});\n")]);
    let o = tm(d.path(), &["select", "--full"]);
    assert!(!String::from_utf8_lossy(&o.stderr).contains("Vitest"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn a_blind_full_run_is_work_for_github() {
    let d = project(PW, &[("playwright.config.ts", "export default { testDir: process.env.DIR };\n")]);
    let o = tm(d.path(), &["select", "--full", "--format", "github"]);
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(s.contains("any=true") && s.contains("count=0"), "{s}");
}

#[test]
fn a_blind_config_with_listed_tests_runs_whole_on_the_first_shard() {
    let d = project(PW, &[("playwright.config.ts", "export default { testDir: process.env.DIR };\n"), ("e2e/a.spec.ts", PT), ("e2e/b.spec.ts", PT)]);
    let runs: Vec<String> = ["1/2", "2/2"].iter().map(|s| String::from_utf8_lossy(&tm(d.path(), &["run", "--full", "--dry-run", "--shard", s]).stdout).into_owned()).collect();
    assert!(runs[0].lines().any(|l| l.ends_with("playwright test")), "the whole config: {}", runs[0]);
    assert!(!runs[1].contains("playwright test"), "{}", runs[1]);
}

#[test]
fn a_recorded_report_is_not_a_deletion_when_redirected_again() {
    let d = project(VITEST, &[("a.test.ts", VT), (".gitignore", ".trimtest/\n")]);
    let p = d.path();
    commit(p);
    write(p, "select.json", "old");
    assert!(tm(p, &["record"]).status.success());
    let report = std::fs::File::create(p.join("select.json")).unwrap();
    let st = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(p).args(["select", "--json"]).stdout(report).status().unwrap();
    assert!(st.success());
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p.join("select.json")).unwrap()).unwrap();
    assert_eq!(v["changed"], serde_json::json!([]), "{v}");
}

#[test]
fn strict_still_runs_the_rest_when_one_adapter_is_already_full() {
    let pkg = r#"{"name":"a","devDependencies":{"vitest":"3","@playwright/test":"1"}}"#;
    let d = project(pkg, &[("playwright.config.ts", "export default { testDir: process.env.DIR };\n"), ("src/a.test.ts", VT), ("e2e/flow.ts", "export const f = 1;\n"), ("logo.png", "1")]);
    let p = d.path();
    commit(p);
    write(p, "e2e/flow.ts", "export const f = 2;\n");
    write(p, "logo.png", "2");
    let v = json(p, &["select", "--base", "HEAD", "--strict", "--json"]);
    assert!(v["adapters"].as_array().unwrap().iter().all(|a| a["full"].is_string()), "{v}");
}

#[test]
fn a_mutated_or_escaped_config_is_not_trusted() {
    for config in [
        "const config = { testDir: 'e2e' };\nconfig.testDir = 'journeys';\nexport default config;\n",
        "const config = { testDir: 'e2e' };\nObject.assign(config, extra);\nexport default config;\n",
        "const projects = [{ testDir: 'e2e' }];\nprojects.push({ testDir: 'journeys' });\nexport default { projects };\n",
        "module.exports = { testDir: 'e2e' };\nmodule.exports.testDir = 'journeys';\n",
        "export default { projects: [{ testDir: '\\u0065xtra' }, { testDir: 'e2e' }] };\n",
    ] {
        let d = project(PW, &[("playwright.config.ts", config), ("e2e/a.spec.ts", PT)]);
        let v = json(d.path(), &["select", "--full", "--json"]);
        let o = tm(d.path(), &["select", "--full"]);
        assert!(String::from_utf8_lossy(&o.stderr).contains("cannot read which tests"), "{config}\n{v}");
    }
}

#[test]
fn a_playwright_config_without_its_own_manifest_is_discovered() {
    let d = project(
        r#"{"name":"root","private":true,"workspaces":["apps/*"],"devDependencies":{"@playwright/test":"1"}}"#,
        &[("apps/web/playwright.local.config.ts", "export default { testDir: './journeys' };\n"), ("apps/web/journeys/a.spec.ts", PT)],
    );
    assert_eq!(listed(d.path(), "playwright@apps/web#local"), ["apps/web/journeys/a.spec.ts"]);
}

const JEST_PW: &str = r#"{"name":"a","devDependencies":{"jest":"29","@playwright/test":"1"}}"#;

#[test]
fn a_playwright_glob_star_does_not_take_nested_files_from_jest() {
    let config = "export default { testDir: 'tests', testMatch: 'tests/*.spec.ts' };\n";
    let d = project(JEST_PW, &[("playwright.config.ts", config), ("tests/control.spec.ts", PT), ("tests/unit/check.spec.ts", "it('a', () => {});\n")]);
    assert_eq!(listed(d.path(), "jest"), ["tests/unit/check.spec.ts"]);
}

#[test]
fn a_playwright_rule_change_reclassifies_files_for_jest() {
    let d = project(
        JEST_PW,
        &[("playwright.config.ts", "export default { testDir: 'e2e' };\n"), ("e2e/a.spec.ts", PT), ("e2e/b.spec.ts", PT), ("src/a.test.ts", "it('a', () => {});\n"), (".gitignore", ".trimtest/\n")],
    );
    let p = d.path();
    commit(p);
    assert!(tm(p, &["record"]).status.success());
    write(p, "playwright.config.ts", "export default { testDir: 'e2e', testIgnore: '**/b.spec.ts' };\n");
    assert_eq!(listed(p, "jest"), ["e2e/b.spec.ts", "src/a.test.ts"]);
}

#[test]
fn a_quoted_node_test_path_with_spaces_is_claimed() {
    let d = project(r#"{"name":"a","scripts":{"test":"node --test \"checks/smoke check.js\""}}"#, &[("checks/smoke check.js", "require('assert');\n")]);
    assert_eq!(listed(d.path(), "node-test"), ["checks/smoke check.js"]);
}

#[test]
fn a_config_changed_through_an_alias_destructuring_or_shadowing_is_not_trusted() {
    for config in [
        "const config = { testDir: 'e2e' };\nconst alias = config;\nalias.testDir = 'journeys';\nexport default config;\n",
        "const config = { use: { testDir: 'e2e' } , testDir: 'e2e' };\nconst a = config;\nconst b = a;\nb.testDir = 'journeys';\nexport default config;\n",
        "const config = { testDir: 'e2e' };\n({ d: config.testDir } = { d: 'journeys' });\nexport default config;\n",
        "const testDir = 'e2e';\nexport default defineConfig(() => {\n  const testDir = 'journeys';\n  return { testDir };\n});\n",
        "const testDir = 'e2e';\nexport default defineConfig(({ testDir }) => ({ testDir }));\n",
    ] {
        let d = project(PW, &[("playwright.config.ts", config), ("e2e/a.spec.ts", PT)]);
        let p = d.path();
        commit(p);
        write(p, "e2e/a.spec.ts", "import { test } from '@playwright/test';\ntest('y', () => {});\n");
        let v = json(p, &["select", "--base", "HEAD", "--json"]);
        assert!(v["adapters"][0]["full"].is_string(), "{config}: {v}");
    }
}

#[test]
fn reading_through_an_alias_or_an_unshadowed_constant_stays_readable() {
    for config in ["const config = { testDir: 'e2e' };\nconst alias = config;\nexport default config;\n", "const testDir = 'e2e';\nexport default defineConfig(({ mode }) => ({ testDir }));\n"] {
        let d = project(PW, &[("playwright.config.ts", config), ("e2e/a.spec.ts", PT)]);
        let p = d.path();
        commit(p);
        write(p, "e2e/a.spec.ts", "import { test } from '@playwright/test';\ntest('y', () => {});\n");
        let v = json(p, &["select", "--base", "HEAD", "--json"]);
        assert!(v["adapters"][0]["full"].is_null(), "{config}: {v}");
    }
}

#[test]
fn a_redirect_in_a_node_test_script_is_not_a_test_path() {
    for script in ["node --test > out.txt", "node --test >>out.txt 2>&1", "node --test 2> err.log"] {
        let pkg = format!(r#"{{"name":"a","scripts":{{"test":"{script}"}}}}"#);
        let d = project(&pkg, &[("test/check.js", "1;\n")]);
        assert_eq!(listed(d.path(), "node-test"), ["test/check.js"], "{script}");
    }
}

#[test]
fn a_config_changed_through_a_member_argument_callback_or_loop_is_not_trusted() {
    for write_it in [
        "Object.assign(config.projects[0], { testDir: 'journeys' });",
        "config.projects.forEach((p) => { p.testDir = 'journeys'; });",
        "config.projects.map(function (p) { p.testDir = 'journeys'; return p; });",
        "for (const p of config.projects) { p.testDir = 'journeys'; }",
    ] {
        let config = format!("const config = {{ projects: [{{ testDir: 'e2e' }}] }};\n{write_it}\nexport default config;\n");
        let d = project(PW, &[("playwright.config.ts", &config), ("e2e/a.spec.ts", PT)]);
        let o = tm(d.path(), &["select", "--full"]);
        assert!(String::from_utf8_lossy(&o.stderr).contains("cannot read which tests"), "{write_it}");
    }
}

#[test]
fn vitests_default_include_written_out_is_readable() {
    let config = "export default { test: { include: ['**/*.{test,spec}.?(c|m)[jt]s?(x)'] } };\n";
    let d = project(VITEST, &[("vitest.config.ts", config), ("src/a.test.ts", VT), ("src/b.spec.mjs", VT), ("src/c.test.tsx", VT), ("src/d.ts", "export const d = 1;\n")]);
    assert_eq!(listed(d.path(), "vitest"), ["src/a.test.ts", "src/b.spec.mjs", "src/c.test.tsx"]);
    assert!(!String::from_utf8_lossy(&tm(d.path(), &["select", "--full"]).stderr).contains("cannot read"));
}

#[test]
fn verify_names_the_files_of_a_full_node_test_run() {
    if !Command::new("node").args(["--test", "--version"]).output().is_ok_and(|o| o.status.success()) {
        eprintln!("skipping: node not available");
        return;
    }
    // `other/x.test.js` fails under a bare `node --test`, which node-test must never run.
    let pkg = r#"{"name":"a","scripts":{"test":"node --test checks/*.js"}}"#;
    let d = project(
        pkg,
        &[
            ("checks/a.js", "const t = require('node:test');\nconst assert = require('assert');\nconst f = require('../src');\nt('a', () => assert.strictEqual(f(1), true));\n"),
            ("src/index.js", "module.exports = (n) => n > 0;\n"),
            ("other/x.test.js", "process.exit(1);\n"),
            (".gitignore", ".trimtest/\n"),
        ],
    );
    let p = d.path();
    commit(p);
    write(p, "src/index.js", "module.exports = (n) => n > 0; // changed\nconst unused = 1;\n");
    write(p, "package.json", &pkg.replace("\"a\"", "\"b\""));
    let o = tm(p, &["verify", "--base", "HEAD", "--mutations", "1"]);
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{text}");
}

#[test]
fn an_empty_argument_or_a_joined_redirect_keeps_node_test_files() {
    let pkg = r#"{"name":"a","scripts":{"test":"node --test --test-name-pattern '' checks/check.js"}}"#;
    let d = project(pkg, &[("checks/check.js", "1;\n")]);
    assert_eq!(listed(d.path(), "node-test"), ["checks/check.js"]);
    for script in ["node --test>out.txt", "node --test>>out.txt"] {
        let pkg = format!(r#"{{"name":"a","scripts":{{"test":"{script}"}}}}"#);
        let d = project(&pkg, &[("test/check.js", "1;\n")]);
        assert_eq!(listed(d.path(), "node-test"), ["test/check.js"], "{script}");
    }
}

#[test]
fn a_config_reached_through_a_conditional_or_a_container_is_not_trusted() {
    for write_it in [
        "(true ? config : other).testDir = 'journeys';",
        "mutate({ inner: config });",
        "mutate([config]);",
        "mutate({ config });",
        "const holder = { x: config };\nholder.x.testDir = 'journeys';",
        "const holder = [config];\nholder[0].testDir = 'journeys';",
        "const pick = flag ? config : other;\npick.testDir = 'journeys';",
    ] {
        let config = format!("const config = {{ testDir: 'e2e' }};\n{write_it}\nexport default config;\n");
        let d = project(PW, &[("playwright.config.ts", &config), ("e2e/a.spec.ts", PT)]);
        let o = tm(d.path(), &["select", "--full"]);
        assert!(String::from_utf8_lossy(&o.stderr).contains("cannot read which tests"), "{write_it}");
    }
}

#[test]
fn writing_to_a_config_does_not_hide_the_strings_it_names() {
    let config = "const dir = 'e2e';\nconst config = { testDir: dir };\nconst other = { dir };\nother.retries = 1;\nexport default config;\n";
    let d = project(PW, &[("playwright.config.ts", config), ("e2e/a.spec.ts", PT)]);
    assert!(!String::from_utf8_lossy(&tm(d.path(), &["select", "--full"]).stderr).contains("cannot read"));
}

#[test]
fn a_root_ci_file_runs_every_project_even_beside_a_root_project() {
    let d = project(
        r#"{"name":"root","private":true,"workspaces":["apps/*"],"scripts":{"test":"node --test scripts/*.test.mjs"}}"#,
        &[("scripts/a.test.mjs", "import 'node:test';\n"), ("apps/web/package.json", VITEST), ("apps/web/src/a.test.ts", VT), (".github/workflows/shadow.yml", "on: push\n")],
    );
    let p = d.path();
    commit(p);
    write(p, ".github/workflows/shadow.yml", "on: pull_request\n");
    let v = json(p, &["select", "--base", "HEAD", "--json"]);
    for a in v["adapters"].as_array().unwrap() {
        assert_eq!(a["full"], ".github/workflows/shadow.yml is a full-run trigger", "{v}");
    }
    assert_eq!(v["adapters"].as_array().unwrap().len(), 2, "{v}");
}

const DYNAMIC_PW_CONFIG: &str = "export default { testDir: process.env.E2E_DIR ?? './e2e' };\n";

#[test]
fn a_declared_playwright_set_replaces_an_unreadable_config() {
    let toml = "[playwright]\ntest_dir = \"e2e\"\ntest_match = [\"**/*.spec.ts\"]\ntest_ignore = [\"e2e/visual/**\"]\n";
    let d = project(
        PW,
        &[("playwright.config.ts", DYNAMIC_PW_CONFIG), ("trimtest.toml", toml), ("e2e/a.spec.ts", PT), ("e2e/b.spec.ts", PT), ("e2e/visual/v.spec.ts", PT), ("src/x.ts", "export const x = 1;\n")],
    );
    let p = d.path();
    // The declaration silences the warning and lists exactly the declared set.
    let o = tm(p, &["select", "--full"]);
    assert!(!String::from_utf8_lossy(&o.stderr).contains("cannot read which tests"), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(listed(p, "playwright"), ["e2e/a.spec.ts", "e2e/b.spec.ts"]);
    // The runner is no longer uncertain, so an unrelated change does not run everything.
    commit(p);
    write(p, "e2e/a.spec.ts", &format!("{PT}// edit\n"));
    let v = json(p, &["select", "--base", "HEAD", "--json"]);
    let a = v["adapters"].as_array().unwrap().iter().find(|a| a["adapter"] == "playwright").unwrap();
    assert!(a["full"].is_null(), "{v}");
    assert_eq!(tests(&v, "playwright"), ["e2e/a.spec.ts"]);
}

#[test]
fn an_undeclared_unreadable_playwright_config_still_runs_everything() {
    let d = project(PW, &[("playwright.config.ts", DYNAMIC_PW_CONFIG), ("e2e/a.spec.ts", PT)]);
    let o = tm(d.path(), &["select", "--full"]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("cannot read which tests"));
}

#[test]
fn a_declared_playwright_set_with_an_unusable_glob_stays_uncertain() {
    let toml = "[playwright]\ntest_dir = \"e2e\"\ntest_match = [\"**/@(a|b).spec.ts\"]\n";
    let d = project(PW, &[("playwright.config.ts", DYNAMIC_PW_CONFIG), ("trimtest.toml", toml), ("e2e/a.spec.ts", PT)]);
    let o = tm(d.path(), &["select", "--full"]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("cannot read which tests"));
}

#[test]
fn a_change_to_a_declared_playwright_config_still_runs_everything_it_configures() {
    let toml = "[playwright]\ntest_dir = \"e2e\"\n";
    let d = project(PW, &[("playwright.config.ts", DYNAMIC_PW_CONFIG), ("trimtest.toml", toml), ("e2e/a.spec.ts", PT), ("e2e/b.spec.ts", PT)]);
    let p = d.path();
    commit(p);
    write(p, "playwright.config.ts", "export default { testDir: process.env.E2E_DIR ?? './e2e', retries: 1 };\n");
    let v = json(p, &["select", "--base", "HEAD", "--json"]);
    assert_eq!(tests(&v, "playwright"), ["e2e/a.spec.ts", "e2e/b.spec.ts"], "{v}");
}
