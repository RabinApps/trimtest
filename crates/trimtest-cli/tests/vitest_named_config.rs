//! A package whose `test` script runs Vitest a second time with another config.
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

/// (adapter, full run?, selected tests) after `edit` is appended to `changed`, and stderr.
fn select(files: &[(&str, &str)], changed: &str, edit: &str) -> (Vec<(String, bool, Vec<String>)>, String) {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    files.iter().for_each(|(rel, text)| write(d, rel, text));
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-qm", "base"]] {
        let o = Command::new("git").current_dir(d).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    let old = std::fs::read_to_string(d.join(changed)).unwrap();
    write(d, changed, &(old + edit));
    let o = tm(d, &["select", "--base", "HEAD", "--json"]);
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {err}"));
    let text = |x: &serde_json::Value| x.as_str().unwrap().to_string();
    let adapters = v["adapters"].as_array().unwrap().iter();
    (adapters.map(|a| (text(&a["adapter"]), !a["full"].is_null(), a["selected"].as_array().unwrap().iter().map(|t| text(&t["test"])).collect())).collect(), err)
}

fn of(found: &[(String, bool, Vec<String>)], adapter: &str) -> (bool, Vec<String>) {
    let (_, full, tests) = found.iter().find(|(n, ..)| n == adapter).unwrap_or_else(|| panic!("no {adapter}: {found:?}"));
    (*full, tests.clone())
}

fn v(tests: &[&str]) -> (bool, Vec<String>) {
    (false, tests.iter().map(|s| s.to_string()).collect())
}

const SHARED: &str = r#"import { resolve } from 'node:path';
import { defineConfig } from 'vitest/config';
const shared = resolve(import.meta.dirname, 'src/shared');
export default defineConfig({
  resolve: { alias: [{ find: /^@\//, replacement: `${shared}/` }] },
  test: { setupFiles: ['./src/shared/setup.js'], include: ['src/shared/**/*.test.{js,ts}'] },
});
"#;

/// Shaped after VoiceStudio.
fn repo(package: &'static str) -> Vec<(&'static str, &'static str)> {
    vec![
        ("app/package.json", package),
        ("app/vite.config.ts", "import { resolve } from 'node:path';\nexport default { resolve: { alias: { '@': resolve(import.meta.dirname, 'src/ui') } }, test: { include: ['src/ui/**/*.test.ts', 'src/shared/both.test.ts'] } };\n"),
        ("app/vite.shared.config.ts", SHARED),
        ("app/src/ui/x.ts", "export const x = 1;\n"),
        ("app/src/ui/x.test.ts", "import { x } from '@/x';\n"),
        ("app/src/shared/x.ts", "export const x = 2;\n"),
        ("app/src/shared/x.test.ts", "import { x } from '@/x';\n"),
        ("app/src/shared/y.ts", "export const y = 2;\n"),
        ("app/src/shared/y.test.ts", "import { y } from './y';\n"),
        ("app/src/shared/both.test.ts", "import { y } from './y';\n"),
        ("app/src/shared/setup.js", "globalThis.a = 1;\n"),
    ]
}

const PACKAGE: &str = r#"{"scripts": {"test": "npm run check && vitest run && vitest run --config vite.shared.config.ts"}, "devDependencies": {"vitest": "5"}}"#;

#[test]
fn the_tests_of_a_second_config_are_selected_with_its_own_aliases() {
    let (found, err) = select(&repo(PACKAGE), "app/src/shared/x.ts", "export const z = 1;\n");
    assert_eq!(of(&found, "vitest@app#shared"), v(&["app/src/shared/x.test.ts"]), "{err}");
    assert_eq!(of(&found, "vitest@app"), v(&[]));
    let (found, _) = select(&repo(PACKAGE), "app/src/ui/x.ts", "export const z = 1;\n");
    assert_eq!((of(&found, "vitest@app#shared"), of(&found, "vitest@app")), (v(&[]), v(&["app/src/ui/x.test.ts"])));
}

#[test]
fn a_test_of_both_configs_runs_with_both_as_the_script_does() {
    let (found, _) = select(&repo(PACKAGE), "app/src/shared/y.ts", "export const z = 1;\n");
    assert_eq!((of(&found, "vitest@app#shared"), of(&found, "vitest@app")), (v(&["app/src/shared/both.test.ts", "app/src/shared/y.test.ts"]), v(&["app/src/shared/both.test.ts"])));
}

#[test]
fn setup_files_and_the_config_itself_select_its_tests() {
    let all = ["app/src/shared/both.test.ts", "app/src/shared/x.test.ts", "app/src/shared/y.test.ts"];
    let (found, _) = select(&repo(PACKAGE), "app/src/shared/setup.js", "globalThis.b = 1;\n");
    assert_eq!((of(&found, "vitest@app#shared").1, of(&found, "vitest@app").1), (v(&all).1, vec![]));
    let (found, _) = select(&repo(PACKAGE), "app/vite.shared.config.ts", "export const a = 1;\n");
    assert!(of(&found, "vitest@app#shared").0, "{found:?}");
}

#[test]
fn only_configs_that_the_test_script_runs_count() {
    let named = |package| select(&repo(package), "app/src/shared/x.ts", "export const z = 1;\n").0.iter().any(|(n, ..)| n == "vitest@app#shared");
    for package in [
        r#"{"scripts": {"test": "npm run unit && npm run more", "more": "vitest run --config=./vite.shared.config.ts"}, "devDependencies": {"vitest": "5"}}"#,
        r#"{"scripts": {"test": "run-s unit more", "unit": "vitest run", "more": "vp test --run -c vite.shared.config.ts"}, "devDependencies": {"vite-plus": "1"}}"#,
        r#"{"scripts": {"test": "npm run vitest", "vitest": "vitest run && vitest run --config vite.shared.config.ts"}, "devDependencies": {"vitest": "5"}}"#,
        r#"{"scripts": {"test": "run-p test:*", "test:unit": "vitest run", "test:more": "./node_modules/.bin/vitest run -c vite.shared.config.ts"}, "devDependencies": {"vitest": "5"}}"#,
        r#"{"scripts": {"test": "concurrently 'npm run unit && echo' 'npm:more'", "unit": "vitest run", "more": "vitest run --config vite.shared.config.ts"}, "devDependencies": {"vitest": "5"}}"#,
    ] {
        assert!(named(package), "{package}");
    }
    for package in [
        r#"{"scripts": {"test": "vitest run", "test:integration": "vitest run --config vite.shared.config.ts"}, "devDependencies": {"vitest": "5"}}"#,
        r#"{"scripts": {"test": "cd ../other && vitest run --config vite.shared.config.ts"}, "devDependencies": {"vitest": "5"}}"#,
        r#"{"scripts": {"test": "vitest run --config vite.gone.config.ts"}, "devDependencies": {"vitest": "5"}}"#,
        r#"{"scripts": {"test": "vitest run --config vite.config.ts"}, "devDependencies": {"vitest": "5"}}"#,
    ] {
        assert!(!named(package), "{package}");
    }
}

#[test]
fn a_second_config_that_cannot_be_read_is_reported() {
    let mut files = repo(PACKAGE);
    files.iter_mut().filter(|(p, _)| *p == "app/vite.shared.config.ts").for_each(|f| f.1 = "export default make();\n");
    let (found, err) = select(&files, "app/src/shared/x.ts", "export const z = 1;\n");
    assert!(found.iter().all(|(n, ..)| n != "vitest@app#shared") && err.contains("cannot read which tests `app/vite.shared.config.ts` includes"), "{err}");
}

#[test]
fn its_tests_are_run_with_the_config() {
    let t = tempfile::tempdir().unwrap();
    repo(PACKAGE).iter().for_each(|(rel, text)| write(t.path(), rel, text));
    let o = tm(t.path(), &["run", "--dry-run", "--full"]);
    let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    assert!(text.contains("vitest run --config vite.shared.config.ts"), "{text}");
}

#[test]
fn a_config_that_is_the_only_one_to_run_has_its_tests_to_itself() {
    let package = r#"{"scripts": {"test": "vitest run --config vite.shared.config.ts"}, "devDependencies": {"vitest": "5"}}"#;
    for own_config in [false, true] {
        let mut files = repo(package);
        files.retain(|(p, _)| own_config || *p != "app/vite.config.ts");
        let (found, _) = select(&files, "app/src/shared/x.ts", "export const z = 1;\n");
        assert_eq!(of(&found, "vitest@app#shared"), v(&["app/src/shared/x.test.ts"]), "{found:?}");
        let (found, _) = select(&files, "app/src/shared/y.ts", "export const z = 1;\n");
        assert_eq!((of(&found, "vitest@app#shared"), of(&found, "vitest@app")), (v(&["app/src/shared/both.test.ts", "app/src/shared/y.test.ts"]), v(&[])));
        // A test that no config names is still listed, as before.
        assert_eq!(of(&select(&files, "app/src/ui/x.test.ts", "export const z = 1;\n").0, "vitest@app"), v(&["app/src/ui/x.test.ts"]));
    }
}

/// Other runners take files by name. A test of the second config is not theirs.
#[test]
fn no_other_runner_starts_its_tests() {
    for (script, dependency) in [("node --test", "vitest"), ("mocha", "mocha"), ("bun test ./bunt", "vitest")] {
        let package = format!(r#"{{"scripts": {{"test": "{script} && vitest run && vitest run --config vite.shared.config.ts"}}, "devDependencies": {{"vitest": "5", "{dependency}": "9"}}}}"#);
        let mut files = repo(Box::leak(package.into_boxed_str()));
        files.iter_mut().filter(|(p, _)| *p == "app/src/shared/x.test.ts").for_each(|f| f.1 = "import { test } from 'vitest';\nimport { x } from '@/x';\n");
        files.push(("app/test/n.test.js", "const test = require('node:test');\n"));
        let (found, _) = select(&files, "app/src/shared/x.test.ts", "test('x', () => {});\n");
        let by: Vec<&str> = found.iter().filter(|(_, _, t)| t.iter().any(|t| t == "app/src/shared/x.test.ts")).map(|(n, ..)| n.as_str()).collect();
        assert_eq!(by, ["vitest@app#shared"], "{script}: {found:?}");
    }
}

#[test]
fn a_package_below_runs_its_own_config() {
    let files = [
        ("package.json", r#"{"scripts": {"test": "vitest run && vitest run --config packages/a/vitest.config.ts"}, "devDependencies": {"vitest": "5"}}"#),
        ("vitest.config.ts", "export default { test: { include: ['root/**/*.test.ts'] } };\n"),
        ("packages/a/package.json", r#"{"devDependencies": {"vitest": "5"}}"#),
        ("packages/a/vitest.config.ts", "export default { test: { globals: true } };\n"),
        ("packages/a/src/u.ts", "export const u = 1;\n"),
        ("packages/a/src/u.test.ts", "import './u';\n"),
    ];
    let (found, _) = select(&files, "packages/a/src/u.ts", "export const z = 1;\n");
    let by: Vec<&str> = found.iter().filter(|(_, _, t)| !t.is_empty()).map(|(n, ..)| n.as_str()).collect();
    assert_eq!(by, ["vitest@packages/a"], "{found:?}");
}

/// The root runs Vitest for its members, without their `test` scripts. The other runners of a member keep their tests.
#[test]
fn a_member_that_the_root_runs_keeps_its_mocha_tests() {
    let files = [
        ("package.json", r#"{"workspaces": ["packages/*"], "devDependencies": {"vitest": "3"}}"#),
        ("vitest.config.ts", "export default { test: { projects: ['packages/*'] } };\n"),
        ("packages/a/package.json", r#"{"name": "a", "scripts": {"test": "mocha && vitest run -c vitest.shared.config.ts"}, "devDependencies": {"vitest": "3", "mocha": "1"}}"#),
        ("packages/a/vitest.config.ts", "export default { test: { include: ['src/ui/**/*.test.ts'] } };\n"),
        ("packages/a/vitest.shared.config.ts", "export default { test: { include: ['test/**/*.test.js'] } };\n"),
        ("packages/a/src/x.js", "exports.x = 1;\n"),
        ("packages/a/test/m.test.js", "describe('a', () => {}); require('../src/x');\n"),
    ];
    let (found, _) = select(&files, "packages/a/src/x.js", "exports.z = 1;\n");
    assert_eq!(of(&found, "mocha@packages/a"), v(&["packages/a/test/m.test.js"]), "{found:?}");
}

#[test]
fn a_config_kept_in_another_package_that_runs_no_tests_is_read() {
    let tooling = [
        ("package.json", r#"{"scripts": {"test": "vitest run --config tools/cfg/vitest.config.ts"}, "devDependencies": {"vitest": "5"}}"#),
        ("tools/cfg/package.json", r#"{"name": "cfg"}"#),
        (
            "tools/cfg/vitest.config.ts",
            "import { resolve } from 'node:path';\nexport default { resolve: { alias: { '@': resolve(import.meta.dirname, '../../src') } }, test: { include: ['src/**/*.test.ts'] } };\n",
        ),
        ("src/x.ts", "export const x = 1;\n"),
        ("src/x.test.ts", "import { x } from '@/x';\n"),
    ];
    let member = [
        ("package.json", r#"{"workspaces": ["packages/*"], "scripts": {"test": "vitest run && vitest run --config packages/a/vitest.config.ts"}, "devDependencies": {"vitest": "5"}}"#),
        ("vitest.config.ts", "export default { test: { include: ['root/**/*.test.ts'] } };\n"),
        ("packages/a/package.json", r#"{"name": "a", "devDependencies": {"vitest": "5"}}"#),
        ("packages/a/vitest.config.ts", "export default { test: { include: ['packages/a/src/**/*.test.ts'] } };\n"),
        ("packages/a/src/x.ts", "export const x = 1;\n"),
        ("packages/a/src/x.test.ts", "import { x } from './x';\n"),
    ];
    for (files, changed, test) in [(&tooling[..], "src/x.ts", "src/x.test.ts"), (&member[..], "packages/a/src/x.ts", "packages/a/src/x.test.ts")] {
        let (found, _) = select(files, changed, "export const z = 1;\n");
        let by: Vec<&(String, bool, Vec<String>)> = found.iter().filter(|(_, _, t)| !t.is_empty()).collect();
        assert!(by.len() == 1 && by[0].0.starts_with("vitest#") && by[0].2 == [test], "{found:?}");
    }
}

/// A bare `vitest run` would find the tests of the other config by name.
#[test]
fn a_full_run_names_the_tests_that_no_config_has() {
    let t = tempfile::tempdir().unwrap();
    let mut files = repo(r#"{"scripts": {"test": "vitest run --config vite.shared.config.ts"}, "devDependencies": {"vitest": "5"}}"#);
    files.retain(|(p, _)| *p != "app/vite.config.ts");
    files.iter().for_each(|(rel, text)| write(t.path(), rel, text));
    let o = tm(t.path(), &["run", "--dry-run", "--full"]);
    let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    assert!(text.contains("vitest run src/ui/x.test.ts") && text.contains("vitest run --config vite.shared.config.ts"), "{text}");
}
