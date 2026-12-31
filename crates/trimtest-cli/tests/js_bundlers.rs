//! Tests that call a bundler use files that no import names and that V8 does not see: source given by path, and what an
//! earlier build made of another package. Shaped after zod's `packages/treeshake`.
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

const BUILT: &str = r#"import { existsSync } from "node:fs";
import path from "node:path";
import { build } from "esbuild";
import { expect, test } from "vitest";

async function bundle(fixture: string): Promise<string> {
  const result = await build({ entryPoints: [path.join(import.meta.dirname, `${fixture}.ts`)], bundle: true, write: false });
  return result.outputFiles[0]!.text;
}

test("size", async () => {
  expect(existsSync(path.join(import.meta.dirname, "node_modules", "core", "index.js"))).toBe(true);
  expect((await bundle("fixture")).length).toBeLessThan(3000);
});
"#;
const PLAIN: &str = "import { test } from 'vitest';\ntest('a', () => {});\n";
const TRANSFORM: &str = "import { transformSync, type BuildOptions } from 'esbuild';\nimport { test } from 'vitest';\ntest('build', () => transformSync('let a'));\n";

/// `core` is what `size` bundles after a build; `tools` holds a helper that bundles and one that does not.
fn repo(extra: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let files = [
        ("package.json", r#"{"name":"root","private":true,"workspaces":["packages/*"],"devDependencies":{"vitest":"4"}}"#),
        (".gitignore", ".trimtest/\n"),
        ("packages/core/package.json", r#"{"name":"core","exports":{".":"./index.js"}}"#),
        ("packages/core/src/index.ts", "export const a = 1;\n"),
        ("packages/core/src/index.test.ts", "import { a } from './index';\nimport { test } from 'vitest';\ntest('a', () => a);\n"),
        ("packages/size/package.json", r#"{"name":"size"}"#),
        ("packages/size/fixture.ts", "import { a } from 'core';\nconsole.log(a);\n"),
        ("packages/size/size.test.ts", BUILT),
        ("packages/size/plain.test.ts", PLAIN),
        ("packages/size/transform.test.ts", TRANSFORM),
    ];
    for (rel, text) in files.iter().chain(extra) {
        write(p, rel, text);
    }
    for args in [&["init", "-q"][..], &["add", "-A"], &["commit", "-qm", "base"]] {
        let o = Command::new("git").current_dir(p).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    d
}

fn selected(d: &Path, args: &[&str]) -> Vec<String> {
    let o = tm(d, &[&["select", "--paths"], args].concat());
    let mut out: Vec<String> = String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect();
    out.sort();
    out
}

#[test]
fn a_test_that_bundles_depends_on_the_source_behind_the_bundle() {
    let d = repo(&[]);
    let p = d.path();
    write(p, "packages/core/src/index.ts", "export const a = 2;\n");
    assert_eq!(selected(p, &["--base", "HEAD"]), ["packages/core/src/index.test.ts", "packages/size/size.test.ts"]);
    let o = tm(p, &["explain", "packages/size/size.test.ts"]);
    let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    assert!(text.contains("which bundles code (line 7: build)"), "{text}");
}

#[test]
fn a_helper_that_bundles_counts_for_the_tests_that_import_it() {
    let helper = "import * as rollup from 'rollup';\nexport const pack = (input: string) => rollup.rollup({ input });\n";
    let test = "import { pack } from './helper';\nimport { test } from 'vitest';\ntest('p', () => pack('x'));\n";
    let d = repo(&[("packages/size/helper.ts", helper), ("packages/size/helped.test.ts", test)]);
    write(d.path(), "packages/core/src/index.ts", "export const a = 2;\n");
    assert!(selected(d.path(), &["--base", "HEAD"]).contains(&"packages/size/helped.test.ts".to_string()));
}

/// A recording says which files ran, and a bundled file does not run. One made before trimtest looked for bundlers
/// must not rule the test out.
#[test]
fn an_older_recording_does_not_rule_out_a_test_that_bundles() {
    let d = repo(&[]);
    let p = d.path();
    assert!(tm(p, &["record"]).status.success());
    let path = p.join(".trimtest/map.json");
    let mut map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let entry = |t: &str, more: serde_json::Value| {
        let mut e = serde_json::json!({ "fp": map["cache"]["vitest"][t]["fp"], "files": [t], "exec": {}, "spawn_checked": true });
        e.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        e
    };
    let (size, plain) = ("packages/size/size.test.ts", "packages/size/plain.test.ts");
    let old = serde_json::json!({ "vitest": { size: entry(size, serde_json::json!({})), plain: entry(plain, serde_json::json!({})) } });
    let new = serde_json::json!({ "vitest": { size: entry(size, serde_json::json!({ "bundles_checked": true })) } });
    write(p, "packages/core/src/index.ts", "export const a = 2;\n");
    map["rec"] = old;
    std::fs::write(&path, map.to_string()).unwrap();
    assert_eq!(selected(p, &[]), ["packages/core/src/index.test.ts", size]);
    // One that looked, and found that no bundler ran, does.
    map["rec"] = new;
    std::fs::write(&path, map.to_string()).unwrap();
    assert_eq!(selected(p, &[]), ["packages/core/src/index.test.ts"]);
}

/// zod 2720b8a5: Rollup warned about a comment that names `@__PURE__`, and only the test that bundles saw it.
#[test]
fn a_comment_only_change_selects_the_tests_that_bundle() {
    let d = repo(&[]);
    let p = d.path();
    let size = "packages/size/size.test.ts";
    assert!(tm(p, &["record"]).status.success());
    assert!(selected(p, &[]).is_empty());
    let index = "packages/core/src/index.ts";
    write(p, index, "// a `@__PURE__` call\nexport const a = 1;\n");
    assert_eq!(selected(p, &[]), [size]);
    let o = tm(p, &["select"]);
    let said = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
    assert!(said.contains("1 changed file(s)") && said.contains("which can read the comments of packages/core/src/index.ts"), "{said}");

    // A recording knows whether the bundler ran.
    let path = p.join(".trimtest/map.json");
    let mut map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let fp = map["cache"]["vitest"][size]["fp"].clone();
    for (every, files, want) in [(true, vec![index, size], vec![size]), (false, vec![index, size], vec![])] {
        map["rec"] = serde_json::json!({ "vitest": { size: { "fp": fp, "files": files, "spawn_checked": true, "bundles_checked": true, "every_file": every } } });
        std::fs::write(&path, map.to_string()).unwrap();
        assert_eq!(selected(p, &[]), want, "every_file: {every}");
    }

    // The old text again, and a map from before the texts were kept: nothing to compare with.
    write(p, index, "export const a = 1;\n");
    assert!(selected(p, &[]).is_empty());
    map.as_object_mut().unwrap().remove("text");
    map["rec"] = serde_json::json!({});
    std::fs::write(&path, map.to_string()).unwrap();
    write(p, index, "// again\nexport const a = 1;\n");
    assert!(selected(p, &[]).is_empty());
}
