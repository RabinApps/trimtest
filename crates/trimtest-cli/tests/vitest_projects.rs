//! Vitest configs that build on other files: projects named by folder, glob or file, and `mergeConfig` with an imported
//! base. Shaped after zod's configuration.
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

/// The selected tests, whether the run is a full one, and stderr.
fn select(d: &Path, args: &[&str]) -> (Vec<String>, bool, String) {
    let o = tm(d, &[&["select", "--json"], args].concat());
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {err}"));
    let a = v["adapters"].as_array().unwrap().iter().find(|a| a["adapter"] == "vitest").unwrap_or_else(|| panic!("no vitest: {v}"));
    let mut t: Vec<String> = a["selected"].as_array().unwrap().iter().map(|s| s["test"].as_str().unwrap().to_string()).collect();
    t.sort();
    (t, a["full"].is_string(), err)
}

fn listed(d: &Path) -> Vec<String> {
    let (tests, _, err) = select(d, &["--full"]);
    assert!(!err.contains("cannot read"), "{err}");
    tests
}

/// What `edit` selects, and whether that is a full run. The edit is undone.
fn after(d: &Path, rel: &str, content: &str) -> (Vec<String>, bool) {
    let old = std::fs::read_to_string(d.join(rel)).ok();
    write(d, rel, content);
    let (tests, full, _) = select(d, &["--base", "HEAD"]);
    match old {
        Some(old) => write(d, rel, &old),
        None => std::fs::remove_file(d.join(rel)).unwrap(),
    }
    (tests, full)
}

const ROOT: &str = r#"import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { type ViteUserConfig, defineConfig } from "vitest/config";

const __dirname = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  resolve: { conditions: ["@acme/source", "default"] },
  test: {
    projects: [
      "packages/*",
      "./vitest.compile.config.ts",
      {
        extends: true,
        test: {
          name: { label: "eager", color: "cyan" },
          include: ["packages/core/src/**/*.test.ts"],
          setupFiles: [resolve(__dirname, "scripts/eager.ts")],
          typecheck: { enabled: false },
        },
      },
    ],
    watch: false,
    setupFiles: [resolve(__dirname, "scripts/fail-on-console.ts")],
    typecheck: { include: ["**/*.test.ts"], enabled: true, tsconfig: "./tsconfig.json" },
  },
}) as ViteUserConfig;
"#;
const COMPILE: &str = r#"import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { type ViteUserConfig, defineConfig } from "vitest/config";

const __dirname = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  test: {
    name: "compile",
    include: ["packages/core/checks/*.check.ts"],
    setupFiles: [resolve(__dirname, "tools/enable-compile.ts")],
  },
}) as ViteUserConfig;
"#;
const BASE: &str = r#"import { defineConfig } from "vitest/config";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const __dirname = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
  test: { setupFiles: [resolve(__dirname, "tools/base-setup.ts")], silent: true },
});
"#;
fn member(define: &str, base: &str, test: &str) -> String {
    format!("import {{ {define}, mergeConfig }} from \"vitest/config\";\nimport rootConfig from \"{base}\";\n\nexport default mergeConfig(\n  rootConfig,\n  {define}({{ test: {{ {test} }} }})\n) as object;\n")
}
const VT: &str = "import { test } from 'vitest';\ntest('a', () => {});\n";

/// Root config with a folder glob, a config file and an inline project; members that merge the root's config (with its
/// own `projects`) or a shared base; one member without a config.
fn zod_like() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let importing = |f: &str| format!("import {{ test }} from 'vitest';\nimport {{ f }} from '{f}';\ntest('a', () => f());\n");
    for (rel, text) in [
        ("package.json", r#"{"name":"root","private":true,"workspaces":["packages/*"],"devDependencies":{"vitest":"4"}}"#.to_string()),
        ("tsconfig.json", "{}".into()),
        ("vitest.config.ts", ROOT.into()),
        ("vitest.compile.config.ts", COMPILE.into()),
        ("vitest.root.mjs", BASE.into()),
        ("scripts/eager.ts", "globalThis.eager = 1;\n".into()),
        ("scripts/fail-on-console.ts", "globalThis.foc = 1;\n".into()),
        ("tools/enable-compile.ts", "globalThis.compile = 1;\n".into()),
        ("tools/base-setup.ts", "globalThis.base = 1;\n".into()),
        ("packages/core/package.json", r#"{"name":"@acme/core"}"#.into()),
        ("packages/core/vitest.config.ts", member("defineProject", "../../vitest.config.js", "typecheck: { tsconfig: './tsconfig.json' }")),
        ("packages/core/src/a.ts", "export function f() { return 1; }\n".into()),
        ("packages/core/src/b.ts", "export function f() { return 2; }\n".into()),
        ("packages/core/src/a.test.ts", importing("./a")),
        ("packages/core/src/b.test.ts", importing("./b")),
        ("packages/core/checks/c.check.ts", importing("../src/b")),
        ("packages/core/checks/helper.ts", "export const h = 1;\n".into()),
        ("packages/docs/package.json", r#"{"name":"@acme/docs"}"#.into()),
        ("packages/docs/vitest.config.ts", member("defineConfig", "../../vitest.root.mjs", "include: ['content/*.spec.ts'], typecheck: { enabled: false }")),
        ("packages/docs/content/d.spec.ts", VT.into()),
        ("packages/docs/other/e.spec.ts", VT.into()),
        ("packages/plain/package.json", r#"{"name":"@acme/plain"}"#.into()),
        ("packages/plain/p.test.ts", VT.into()),
        ("elsewhere/x.test.ts", VT.into()),
    ] {
        write(p, rel, &text);
    }
    commit(p);
    d
}

const ALL: [&str; 5] = ["packages/core/checks/c.check.ts", "packages/core/src/a.test.ts", "packages/core/src/b.test.ts", "packages/docs/content/d.spec.ts", "packages/plain/p.test.ts"];

#[test]
fn projects_named_by_folder_and_file_are_read() {
    let d = zod_like();
    // `docs/other` is outside that member's include, and `elsewhere` is in no project.
    assert_eq!(listed(d.path()), ALL);
}

#[test]
fn an_edit_selects_only_its_importers() {
    let d = zod_like();
    let p = d.path();
    assert_eq!(after(p, "packages/core/src/a.ts", "export function f() { return 9; }\n"), (vec!["packages/core/src/a.test.ts".to_string()], false));
    assert_eq!(after(p, "packages/core/src/b.ts", "export function f() { return 9; }\n"), (vec!["packages/core/checks/c.check.ts".to_string(), "packages/core/src/b.test.ts".to_string()], false));
}

#[test]
fn every_file_the_config_is_built_from_counts() {
    let d = zod_like();
    let p = d.path();
    for rel in ["vitest.config.ts", "vitest.compile.config.ts", "vitest.root.mjs", "packages/docs/vitest.config.ts"] {
        let text = std::fs::read_to_string(p.join(rel)).unwrap().replace("test: {", "test: { retry: 1,");
        assert!(after(p, rel, &text).1, "{rel} must force a full run");
    }
    // A setup file is found where the config that names it is, not where it is imported.
    for rel in ["scripts/eager.ts", "scripts/fail-on-console.ts", "tools/enable-compile.ts", "tools/base-setup.ts"] {
        assert_eq!(after(p, rel, "globalThis.changed = 1;\n").0, ALL, "{rel}");
    }
}

#[test]
fn what_cannot_be_resolved_still_runs_everything() {
    let docs = |body: &str| ("packages/docs/vitest.config.ts", body.to_string());
    let base = |line: &str| member("defineProject", "../../vitest.root.mjs", "").replace("export default", &format!("{line}\nexport default"));
    for (rel, text) in [
        docs(&member("defineProject", "../../gone.mjs", "")),
        docs(&member("defineProject", "@acme/config", "")),
        docs(&member("defineProject", "../../vitest.root.mjs", "include: process.env.X")),
        docs(&member("defineProject", "../../vitest.root.mjs", "...more")),
        docs(&member("defineProject", "../../vitest.root.mjs", "setupFiles: [pick()]")),
        docs(&member("defineProject", "../../vitest.root.mjs", "includeSource: ['src/*.ts']")),
        docs(&member("defineProject", "../../vitest.root.mjs", "root: '../plain'")),
        docs(&member("defineProject", "../../vitest.root.mjs", "browser: { instances: [{ browser: 'chromium', include: ['x/*.ts'] }] }")),
        docs(&member("defineProject", "../../vitest.root.mjs", "include: ['../../../out/*.ts']")),
        docs(&base("rootConfig.test.include = ['x/*.ts'];")),
        docs(&base("change(rootConfig);")),
        docs(&base("").replace("\"vitest/config\"", "\"./merge\"")),
        docs("export default makeConfig();\n"),
        // The base imports the file that imports it.
        ("vitest.root.mjs", "import docs from './packages/docs/vitest.config.ts';\nexport default docs;\n".to_string()),
        ("vitest.root.mjs", BASE.replace("test: {", "test: { include: globs(),")),
        ("vitest.config.ts", ROOT.replace("\"./vitest.compile.config.ts\"", "\"./gone.config.ts\"")),
        ("vitest.config.ts", ROOT.replace("\"packages/*\"", "\"packages/*/*\"")),
        ("vitest.config.ts", ROOT.replace("\"packages/*\"", "...members")),
        ("vitest.config.ts", ROOT.replace("\"packages/*\"", "\"packages/@(core|docs)\"")),
        ("vitest.config.ts", ROOT.replace("extends: true", "extends: './gone.ts'")),
    ] {
        let d = zod_like();
        let p = d.path();
        write(p, rel, &text);
        let o = Command::new("git").current_dir(p).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-qam", "x"]).output().unwrap();
        assert!(o.status.success());
        let (_, full, err) = select(p, &["--base", "HEAD"]);
        assert!(err.contains("cannot read which tests `vitest.config.ts` includes"), "{rel}: {text}\n{err}");
        assert!(!full);
        assert!(after(p, "packages/core/src/a.ts", "export function f() { return 9; }\n").1, "{rel}: {text}");
    }
}

#[test]
fn merged_includes_add_up_and_the_projects_of_a_member_are_ignored() {
    let d = zod_like();
    let p = d.path();
    write(p, "vitest.root.mjs", &BASE.replace("test: {", "test: { include: ['other/*.spec.ts'],"));
    assert_eq!(listed(p), [&ALL[..4], &["packages/docs/other/e.spec.ts", ALL[4]]].concat());
}

#[test]
fn a_string_extends_and_a_negated_glob() {
    let d = zod_like();
    let p = d.path();
    write(p, "vitest.config.ts", &ROOT.replace("\"packages/*\"", "\"packages/*\", \"!packages/plain\", { extends: './vitest.extra.ts', test: { include: ['elsewhere/*.ts'] } }"));
    write(p, "vitest.extra.ts", "export default { test: { setupFiles: ['./tools/extra.ts'], typecheck: { enabled: true } } };\n");
    write(p, "tools/extra.ts", "globalThis.extra = 1;\n");
    write(p, "elsewhere/types.test-d.ts", VT);
    commit_all(p);
    let all = [&["elsewhere/types.test-d.ts", "elsewhere/x.test.ts"], &ALL[..4]].concat();
    assert_eq!(listed(p), all);
    assert_eq!(after(p, "tools/extra.ts", "globalThis.extra = 2;\n").0, all);
}

fn commit_all(p: &Path) {
    for args in [&["add", "-A"][..], &["commit", "-qm", "more"]] {
        let o = Command::new("git").current_dir(p).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
        assert!(o.status.success());
    }
}

#[test]
fn aliases_of_a_member_config_are_followed() {
    let d = zod_like();
    let p = d.path();
    let config = member("defineProject", "../../vitest.root.mjs", "").replace("defineProject({", "defineProject({ resolve: { alias: { '~lib': resolve(__dirname, 'lib'), '#x': where() } },");
    write(p, "packages/docs/vitest.config.ts", &config);
    write(p, "packages/docs/lib/util.ts", "export const u = 1;\n");
    write(p, "packages/docs/content/far.ts", "export const far = 1;\n");
    write(p, "packages/docs/content/util.test.ts", "import { u } from '~lib/util';\nimport { test } from 'vitest';\ntest('u', () => u);\n");
    write(p, "packages/docs/content/x.test.ts", "import x from '#x/y';\nimport { test } from 'vitest';\ntest('x', () => x);\n");
    commit_all(p);
    assert!(after(p, "packages/docs/lib/util.ts", "export const u = 2;\n").0.contains(&"packages/docs/content/util.test.ts".to_string()));
    // An alias whose target cannot be read may lead anywhere, for the imports it covers only.
    assert_eq!(after(p, "packages/docs/content/far.ts", "export const far = 2;\n").0, ["packages/docs/content/x.test.ts"]);
}

#[test]
fn a_member_directory_with_glob_characters_is_not_a_pattern() {
    let d = zod_like();
    let p = d.path();
    write(p, "packages/(app)/package.json", r#"{"name":"@acme/app"}"#);
    write(p, "packages/(app)/g.test.ts", VT);
    let mut all: Vec<&str> = vec!["packages/(app)/g.test.ts"];
    all.extend(ALL);
    assert_eq!(listed(p), all);
    write(p, "packages/(app)/vitest.config.ts", "export default { test: { include: ['*.check.ts'] } };\n");
    assert!(select(p, &["--full"]).2.contains("cannot read which tests"));
}

/// Vite+ has its own Vitest: tests import `vite-plus/test`, and `vp test` runs them.
#[test]
fn vite_plus_tests_are_found_and_run_with_vp() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "package.json", r#"{"name":"x","packageManager":"pnpm@10.32.1","devDependencies":{"vite-plus":"catalog:"}}"#);
    write(p, "vite.config.ts", "import { defineConfig } from 'vite-plus';\nexport default defineConfig({ test: { passWithNoTests: true }, fmt: { singleQuote: true } });\n");
    for n in ["a", "b"] {
        write(p, &format!("src/{n}.js"), &format!("export const {n} = () => 1;\n"));
        write(p, &format!("src/{n}.test.js"), &format!("import {{ expect, test }} from 'vite-plus/test';\nimport {{ {n} }} from './{n}.js';\ntest('{n}', () => expect({n}()).toBe(1));\n"));
    }
    commit(p);
    assert_eq!(listed(p), ["src/a.test.js", "src/b.test.js"]);
    assert_eq!(after(p, "src/a.js", "export const a = () => 2;\n"), (vec!["src/a.test.js".to_string()], false));
    write(p, "src/a.js", "export const a = () => 2;\n");
    let o = tm(p, &["run", "--base", "HEAD", "--dry-run"]);
    let out = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    assert!(out.contains("pnpm exec vp test run src/a.test.js") || out.contains("pnpm exec vp test run ./src/a.test.js"), "{out}");
}

/// Vite+ is a linter and a bundler too. With Jest there, and no `vp test`, the tests stay Jest's; with a `vitest`
/// dependency, its own command is used.
#[test]
fn vite_plus_does_not_take_tests_from_jest_or_vitest() {
    let names = |pkg: &str| {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "package.json", pkg);
        write(d.path(), "a.test.js", "test('a', () => {});\n");
        commit(d.path());
        String::from_utf8_lossy(&tm(d.path(), &["run", "--full", "--dry-run"]).stdout).into_owned()
    };
    let jest = names(r#"{"devDependencies":{"vite-plus":"1","jest":"30"},"scripts":{"lint":"vp lint"}}"#);
    assert!(jest.contains("jest") && !jest.contains("vp test"), "{jest}");
    let vitest = names(r#"{"devDependencies":{"vite-plus":"1","vitest":"5"}}"#);
    assert!(vitest.contains("vitest run") && !vitest.contains("vp test"), "{vitest}");
}

/// Two type-checked tests that load everything through a barrel, each running one of two functions. Shaped after zod.
fn type_checked(check: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let test = |f: &str| format!("import {{ test }} from 'vitest';\nimport {{ {f} }} from './index';\ntest('a', () => {{ {f}(1); }});\n");
    for (rel, text) in [
        ("package.json", r#"{"devDependencies":{"vitest":"4"}}"#.to_string()),
        ("tsconfig.json", "{}".into()),
        ("vitest.config.ts", format!("export default {{ test: {{ include: ['src/**/*.test.ts'], typecheck: {{ enabled: true, include: ['src/**/*.test.ts']{check} }} }} }};\n")),
        ("src/index.ts", "export * from './lib';\nexport * from './shapes';\n".into()),
        ("src/lib.ts", LIB.into()),
        ("src/shapes.ts", "export interface Shape { a: string }\n".into()),
        ("src/f.test.ts", test("f")),
        ("src/g.test.ts", test("g")),
        ("src/h.test.ts", "import { test } from 'vitest';\nimport { f, g } from './index';\ntest('a', () => { f(1); g(1); });\n".into()),
    ] {
        write(p, rel, &text);
    }
    commit(p);
    assert!(tm(p, &["record"]).status.success());
    let map = p.join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&map).unwrap()).unwrap();
    let mut rec = serde_json::Map::new();
    for (name, ran) in [("f", vec!["f"]), ("g", vec!["g"]), ("h", vec!["f", "g"])] {
        let t = format!("src/{name}.test.ts");
        let fp = m["cache"]["vitest"][&t]["fp"].clone();
        let mut files = vec!["src/index.ts", "src/lib.ts", "src/shapes.ts", &t];
        if name == "h" {
            files.push("package.json");
        }
        rec.insert(t.clone(), serde_json::json!({ "fp": fp, "files": files, "checked": ["src/shapes.ts"], "exec": { "src/index.ts": [], "src/lib.ts": ran } }));
    }
    m["rec"] = serde_json::json!({ "vitest": rec });
    std::fs::write(map, m.to_string()).unwrap();
    d
}
const LIB: &str = "export type N = number;\nexport function f(x: N): N { return x; }\nexport function g(x: N): N { return x + 1; }\nexport function never(x: N): N { return x; }\n";

/// What `edit` selects, measured against the recording, with the reason of each test.
fn recorded_after(d: &Path, rel: &str, content: &str) -> Vec<(String, Vec<String>)> {
    let old = std::fs::read_to_string(d.join(rel)).unwrap();
    write(d, rel, content);
    let o = tm(d, &["select", "--json"]);
    write(d, rel, &old);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let mut out: Vec<(String, Vec<String>)> = v["adapters"][0]["selected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["test"].as_str().unwrap().to_string(), s["reasons"].as_array().unwrap().iter().map(|r| r.as_str().unwrap().to_string()).collect()))
        .collect();
    out.sort();
    out
}

#[test]
fn one_test_type_checks_the_project_for_all() {
    let d = type_checked("");
    let names = |rel: &str, text: &str| recorded_after(d.path(), rel, text).into_iter().map(|(t, _)| t).collect::<Vec<_>>();
    let f = ["src/f.test.ts"];
    // Only the type check can notice these: a type in a file that never runs, one in a file that does, and a function
    // no test ran, whose inferred types other files may use.
    assert_eq!(names("src/shapes.ts", "export interface Shape { a: number }\n"), f);
    assert_eq!(names("src/lib.ts", &LIB.replace("type N = number", "type N = 1 | 2")), f);
    assert_eq!(names("src/lib.ts", &LIB.replace("never(x: N): N { return x; }", "never(x: N) { return [x]; }")), f);
    // A test selected for what it ran does the check as well.
    let g = recorded_after(d.path(), "src/lib.ts", &LIB.replace("x + 1", "x + 2"));
    assert_eq!(g.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["src/g.test.ts", "src/h.test.ts"]);
    assert_eq!(g[0].1, ["executes src/lib.ts::g (function-level)", "type-checks ., where src/lib.ts changed"]);
    assert_eq!(g[1].1.len(), 1);
    // Nothing a check reads changed.
    assert!(recorded_after(d.path(), "src/lib.ts", &format!("// a comment\n{LIB}")).is_empty());
}

#[test]
fn every_test_type_checks_for_itself_when_one_might_not_do_for_all() {
    let all = ["src/f.test.ts", "src/g.test.ts", "src/h.test.ts"];
    // Errors outside the tests that run are ignored, the checker is unknown, or a test may be left out of the check.
    for check in [", ignoreSourceErrors: true", ", checker: './check.js'", ", exclude: [skipped()]"] {
        let d = type_checked(check);
        let got: Vec<String> = recorded_after(d.path(), "src/shapes.ts", "export interface Shape { a: number }\n").into_iter().map(|(t, _)| t).collect();
        assert_eq!(got, all, "{check}");
    }
}
