//! Audit of Phase 3 claims that had no test of their own.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn run(files: &[(&str, &str)], edits: &[(&str, &str)]) -> BTreeSet<String> {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record: {}", String::from_utf8_lossy(&out.stderr));
    for (p, c) in edits {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).args(["select", "--paths"]).output().unwrap();
    assert!(out.status.success(), "select: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn js_package_exports_map_resolves_workspace_entries() {
    let files = [
        ("package.json", r#"{"workspaces":["packages/*"],"devDependencies":{"vitest":"1"}}"#),
        ("packages/lib/package.json", r#"{"name":"@acme/lib","exports":{".":{"import":"./src/main.ts"},"./util":"./src/util.ts"}}"#),
        ("packages/lib/src/main.ts", "export const m = 1;\n"),
        ("packages/lib/src/util.ts", "export const u = 1;\n"),
        ("packages/app/package.json", r#"{"name":"@acme/app"}"#),
        ("packages/app/a.test.ts", "import { m } from '@acme/lib';\nimport { test } from 'vitest';\ntest('a', () => m);\n"),
        ("packages/app/b.test.ts", "import { u } from '@acme/lib/util';\nimport { test } from 'vitest';\ntest('b', () => u);\n"),
    ];
    assert_eq!(run(&files, &[("packages/lib/src/main.ts", "export const m = 2;\n")]), set(&["packages/app/a.test.ts"]), "exports root entry");
    assert_eq!(run(&files, &[("packages/lib/src/util.ts", "export const u = 2;\n")]), set(&["packages/app/b.test.ts"]), "exports subpath");
}

#[test]
fn js_svelte_and_astro_components_are_followed() {
    let files = [
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("src/helper.ts", "export const h = 1;\n"),
        ("src/Widget.svelte", "<script lang=\"ts\">\n  import { h } from './helper';\n</script>\n<p>{h}</p>\n"),
        ("src/Page.astro", "---\nimport { h } from './helper';\n---\n<p>{h}</p>\n"),
        ("src/a.test.ts", "import W from './Widget.svelte';\nimport { test } from 'vitest';\ntest('a', () => W);\n"),
        ("src/b.test.ts", "import P from './Page.astro';\nimport { test } from 'vitest';\ntest('b', () => P);\n"),
        ("src/c.test.ts", "import { test } from 'vitest';\ntest('c', () => 1);\n"),
    ];
    assert_eq!(run(&files, &[("src/helper.ts", "export const h = 2;\n")]), set(&["src/a.test.ts", "src/b.test.ts"]));
    let widget = "<script lang=\"ts\">\n  import { h } from './helper';\n</script>\n<p>{h} changed</p>\n";
    assert_eq!(run(&files, &[("src/Widget.svelte", widget)]), set(&["src/a.test.ts"]), "the component itself is tracked");
}

#[test]
fn rust_inline_mod_blocks_nest_file_modules() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"c\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("src/lib.rs", "pub mod outer {\n    pub mod leaf;\n}\n"),
        ("src/outer/leaf.rs", "pub fn f() -> i32 { 1 }\n"),
        ("tests/t.rs", "#[test]\nfn it() { assert_eq!(c::outer::leaf::f(), 1); }\n"),
        ("tests/u.rs", "#[test]\nfn it() { assert!(true); }\n"),
    ];
    assert_eq!(run(&files, &[("src/outer/leaf.rs", "pub fn f() -> i32 { 2 }\n")]), set(&["tests/t.rs"]), "mod outer containing mod leaf is src/outer/leaf.rs");
}

#[test]
fn go_build_constraints_and_cgo_directives_stay_in_the_fingerprint() {
    let base = "//go:build linux\n// +build linux\n\npackage ex\n\n// #cgo LDFLAGS: -lm\nimport \"C\"\n\n//export Add\nfunc Add(a, b int) int { return a + b }\n";
    let files = [("go.mod", "module ex\n\ngo 1.21\n"), ("m.go", base), ("m_test.go", "package ex\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) { _ = Add(1, 2) }\n")];
    for (name, edited) in [
        ("build constraint", base.replace("linux", "darwin")),
        ("cgo flags", base.replace("-lm", "-lz")),
        ("export name", base.replace("//export Add", "//export Plus")),
    ] {
        assert!(run(&files, &[("m.go", &edited)]).contains("m_test.go"), "{name} change must select the test");
    }
}

#[test]
fn maven_wrapper_config_is_a_full_run_trigger() {
    let files = [
        ("pom.xml", "<project><modelVersion>4.0.0</modelVersion><groupId>a</groupId><artifactId>b</artifactId><version>1</version></project>"),
        ("src/main/java/a/A.java", "package a;\npublic class A { public int f() { return 1; } }\n"),
        ("src/test/java/a/ATest.java", "package a;\nimport org.junit.jupiter.api.Test;\npublic class ATest { @Test public void t() { new A().f(); } }\n"),
        ("src/test/java/a/BTest.java", "package a;\nimport org.junit.jupiter.api.Test;\npublic class BTest { @Test public void t() { } }\n"),
        (".mvn/jvm.config", "-Xmx512m\n"),
    ];
    let got = run(&files, &[(".mvn/jvm.config", "-Xmx1g\n")]);
    assert_eq!(got.len(), 2, "a .mvn change runs everything: {got:?}");
}
