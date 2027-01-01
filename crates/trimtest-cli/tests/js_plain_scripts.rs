//! JavaScript tests without a runner (`node tests/a.js`) or without a package, selected and run with the real Node.
mod common;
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

fn have_node() -> bool {
    let ok = Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        common::skip_or_fail("node", "no `node` on PATH");
    }
    ok
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_plain_script_is_selected_by_what_it_loads_and_fails_the_run_when_it_fails() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"scripts":{"test":"node tests/a.js && node tests/b.js --strict","bench":"node tests/bench.js"}}"#);
    write(p, "src/x.js", "exports.one = () => 1;\n");
    write(p, "src/y.js", "exports.two = () => 2;\n");
    write(p, "tests/a.js", "const assert = require('assert');\nassert.equal(require('../src/x').one(), 1);\n");
    write(p, "tests/b.js", "const assert = require('assert');\nassert.equal(process.argv[2], '--strict');\nassert.equal(require('../src/y').two(), 2);\n");
    write(p, "tests/bench.js", "require('../src/y').two();\n");
    commit(p);
    assert_eq!(all_tests(p), BTreeMap::from([("node-script".to_string(), names(&["tests/a.js", "tests/b.js"]))]));
    write(p, "src/y.js", "exports.two = () => 1 + 1;\n");
    assert_eq!(adapters(&json(p, &["select", "--base", "HEAD", "--json"]))["node-script"], ["tests/b.js"]);
    if !have_node() {
        return;
    }
    assert!(tm(p, &["run", "--base", "HEAD"]).status.success(), "the flag of the script is passed on");
    write(p, "src/y.js", "exports.two = () => 3;\n");
    assert!(!tm(p, &["run", "--base", "HEAD"]).status.success());
}

#[test]
fn node_test_files_without_a_package_are_selected_and_run() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, ".github/scripts/label.mjs", "export const label = () => 'a';\n");
    write(
        p,
        ".github/scripts/label.test.mjs",
        "import test from 'node:test';\nimport assert from 'node:assert';\nimport { label } from './label.mjs';\ntest('l', () => assert.equal(label(), 'a'));\n",
    );
    write(p, ".github/scripts/other.test.mjs", "import test from 'node:test';\ntest('o', () => {});\n");
    write(p, "web/package.json", "{}");
    commit(p);
    write(p, ".github/scripts/label.mjs", "export const label = () => 'b';\n");
    assert_eq!(adapters(&json(p, &["select", "--base", "HEAD", "--json"])), BTreeMap::from([("node-test@.github".to_string(), names(&[".github/scripts/label.test.mjs"]))]));
    if have_node() {
        assert!(!tm(p, &["run", "--base", "HEAD"]).status.success());
        git(p, &["checkout", "-q", "."]);
        assert!(tm(p, &["run", "--full"]).status.success());
    }
}

#[test]
fn a_change_to_a_claude_code_plugin_runs_the_tests_of_that_plugin() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let test = "import { expect, test } from 'claude-code/testing'\nimport { limit } from '../../types'\ntest('a', () => expect(limit).toBe(1))\n";
    for plugin in ["mods/diff", "mods/easel"] {
        write(p, &format!("{plugin}/.claude-plugin/plugin.json"), "{\"name\":\"x\"}");
        write(p, &format!("{plugin}/hooks/register.ts"), "export function register(on) {}\n");
    }
    write(p, "mods/diff/tests/a.test.ts", test);
    write(p, "mods/diff/tests/deep/er/b.test.ts", "import { test } from \"claude-code/testing\"\ntest('b', () => {})\n");
    write(p, "mods/diff/tests/other.test.ts", "import { test } from 'vitest'\n");
    write(p, "mods/easel/tests/c.test.ts", "import { test } from 'claude-code/testing'\ntest('c', () => {})\n");
    write(p, "mods/types/index.ts", "export const limit = 1\n");
    write(p, "mods/untested/.claude-plugin/plugin.json", "{\"name\":\"y\"}");
    commit(p);
    let diff = names(&["mods/diff/tests/a.test.ts", "mods/diff/tests/deep/er/b.test.ts"]);
    let all = BTreeMap::from([("claude-plugin@mods/diff".to_string(), diff.clone()), ("claude-plugin@mods/easel".to_string(), names(&["mods/easel/tests/c.test.ts"]))]);
    assert_eq!(all_tests(p), all);
    let selected = || -> Vec<String> { adapters(&json(p, &["select", "--base", "HEAD", "--json"])).into_values().flatten().collect() };
    write(p, "mods/diff/hooks/register.ts", "export function register(on) { on('tool.call', () => {}) }\n");
    assert_eq!(selected(), diff, "a test never imports the hooks it runs");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().unwrap();
        let fake = bin.path().join("claude");
        std::fs::write(&fake, format!("#!/bin/sh\necho \"$PWD|$*\" >> '{}/log'\n", bin.path().display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap());
        let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(p).args(["run", "--base", "HEAD"]).env("PATH", path).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let log = std::fs::read_to_string(bin.path().join("log")).unwrap();
        assert!(log.ends_with("|plugin test mods/diff\n") && log.lines().count() == 1, "one run for both files: {log}");
    }
    git(p, &["commit", "-qam", "hooks"]);
    write(p, "mods/diff/hooks/hooks.json", "{}");
    assert_eq!(selected(), diff, "a data file of the plugin");
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "data"]);
    write(p, "mods/types/index.ts", "export const limit = 2\n");
    assert!(selected().contains(&"mods/diff/tests/a.test.ts".to_string()), "a file outside the plugin that a test imports");
}

#[test]
fn any_file_of_a_claude_code_plugin_selects_its_tests_and_an_inner_plugin_runs_on_its_own() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let test = "import { test } from 'claude-code/testing'\ntest('a', () => {})\n";
    for plugin in ["mods/a/", "mods/b/", "tests/fixtures/c/", "", "mods/b/inner/"] {
        write(p, &format!("{plugin}.claude-plugin/plugin.json"), "{\"name\":\"x\"}");
        write(p, &format!("{plugin}kit/a.test.tsx"), test);
    }
    write(p, "pyproject.toml", "[project]\nname = \"x\"\n");
    write(p, "tests/test_x.py", "def test_x():\n    pass\n");
    write(p, "mods/a/hooks/guard.py", "x = 1\n");
    write(p, "mods/a/skills/s/SKILL.md", "Do.\n");
    write(p, "mods/a/vi.test.ts", "// like 'claude-code/testing'\nimport { test } from 'vitest'\n");
    commit(p);
    let plugins = |found: BTreeMap<String, Vec<String>>| found.into_iter().filter(|(n, t)| n.starts_with("claude-plugin") && !t.is_empty()).collect::<BTreeMap<_, _>>();
    let one = |name: &str, dir: &str| (name.to_string(), names(&[&format!("{dir}kit/a.test.tsx")]));
    let all = [one("claude-plugin", ""), one("claude-plugin@mods/a", "mods/a/"), one("claude-plugin@mods/b", "mods/b/"), one("claude-plugin@mods/b/inner", "mods/b/inner/")];
    assert_eq!(plugins(all_tests(p)), BTreeMap::from(all.clone()));
    for (file, text) in [("mods/a/hooks/guard.py", "x = 2\n"), ("mods/a/skills/s/SKILL.md", "Do it.\n")] {
        write(p, file, text);
        // The repository is a plugin itself here, and holds the file as well.
        assert_eq!(plugins(adapters(&json(p, &["select", "--base", "HEAD", "--json"]))), BTreeMap::from([all[0].clone(), all[1].clone()]), "{file}");
        git(p, &["commit", "-qam", "x"]);
    }
    std::fs::remove_file(p.join("mods/b/inner/kit/a.test.tsx")).unwrap();
    std::fs::remove_file(p.join("mods/a/hooks/guard.py")).unwrap();
    assert!(plugins(adapters(&json(p, &["select", "--base", "HEAD", "--json"]))).contains_key("claude-plugin@mods/a"), "a deleted file");
}

/// Two test files beside a data file and one that no test reaches, with or without a plugin over all of it.
fn mixed(p: &Path, plugin: bool, recorded: bool) {
    if plugin {
        write(p, ".claude-plugin/plugin.json", "{\"name\":\"x\"}");
        write(p, "kit/a.test.ts", "import { test } from 'claude-code/testing'\ntest('a', () => {})\n");
    }
    write(p, "web/package.json", "{\"name\":\"x\",\"devDependencies\":{\"vitest\":\"3.0.0\"}}");
    write(p, "web/src/a.ts", "import { readFileSync } from 'node:fs'\nexport const load = (n: string) => readFileSync(n, 'utf8')\n");
    write(p, "web/src/u.test.ts", "import { test } from 'vitest'\nimport { load } from './a'\ntest('u', () => { load('x') })\n");
    write(p, "web/src/data.yaml", "a: 1\n");
    write(p, "web/src/un.ts", "export const un = 1\n");
    write(p, "py/pyproject.toml", "[project]\nname = \"x\"\n");
    write(p, "py/tests/test_x.py", "def test_x():\n    open('py/tests/d.json')\n");
    write(p, "py/tests/d.json", "{\"d\": 1}\n");
    write(p, "py/tests/e.yaml", "e: 1\n");
    write(p, "py/tests/f.ts", "let a = 1\n");
    write(p, "db/pyproject.toml", "[project]\nname = \"db\"\n");
    write(p, "db/tests/test_q.py", "def test_q():\n    pass\n");
    write(p, "db/schema.sql", "create table t (a int);\n");
    write(p, "Dockerfile", "FROM scratch\n");
    write(p, "notes/n.cfg", "n = 1\n");
    commit(p);
    if recorded {
        let o = tm(p, &["record"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
}

#[test]
fn a_plugin_takes_no_selection_away_from_other_runners() {
    let selected = |plugin: bool, recorded: bool, change: &dyn Fn(&Path)| {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        mixed(p, plugin, recorded);
        change(p);
        let args: &[&str] = if recorded { &["select", "--json"] } else { &["select", "--base", "HEAD", "--json"] };
        let v = json(p, args);
        let mut found = adapters(&v);
        assert_eq!(found.remove("claude-plugin").is_some_and(|t| !t.is_empty()), plugin);
        (found, v["unobserved"].clone())
    };
    let files = ["web/src/data.yaml", "web/src/un.ts", "py/tests/d.json", "py/tests/e.yaml", "py/tests/f.ts", "db/schema.sql", "Dockerfile", "notes/n.cfg"];
    for (file, recorded) in files.iter().flat_map(|f| [(f, false), (f, true)]) {
        let edit = |p: &Path| write(p, file, "[2]\n");
        let found = selected(true, recorded, &edit);
        assert_eq!(found, selected(false, recorded, &edit), "{file} {recorded}");
        assert!(["web/src/un.ts", "notes/n.cfg"].contains(file) || found.0.values().any(|t| !t.is_empty()), "{file}: {found:?}");
        let delete = |p: &Path| std::fs::remove_file(p.join(file)).unwrap();
        assert_eq!(selected(true, recorded, &delete), selected(false, recorded, &delete), "{file} {recorded} deleted");
        let rename = |p: &Path| {
            std::fs::create_dir_all(p.join("misc")).unwrap();
            std::fs::rename(p.join(file), p.join("misc/moved.txt")).unwrap();
        };
        assert_eq!(selected(true, recorded, &rename), selected(false, recorded, &rename), "{file} {recorded} moved");
    }
}

#[test]
fn a_plugin_does_not_hide_a_script_that_no_shell_test_reaches() {
    for plugin in [true, false] {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        if plugin {
            write(p, ".claude-plugin/plugin.json", "{}\n");
            write(p, "kit/a.test.ts", "import { test } from 'claude-code/testing'\n");
        }
        write(p, "tests/add_test.sh", "#!/bin/bash\n. lib/add.sh\nadd 1 || exit 1\n");
        write(p, "lib/add.sh", "add() { echo 1; }\n");
        write(p, "tools/deploy.sh", "echo d\n");
        commit(p);
        write(p, "tools/deploy.sh", "echo e\n");
        let v = json(p, &["select", "--base", "HEAD", "--json"]);
        assert_eq!(v["unobserved"], serde_json::json!(["tools/deploy.sh"]), "plugin: {plugin}: {v}");
    }
}
