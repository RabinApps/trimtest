//! A test that loads code through a computed path (`require(x)`, `importlib.import_module(x)`,
//! `Class.forName(x)`) cannot be traced to the file it loads, so it must depend on every non-test file of its
//! project: selecting more tests is allowed, selecting fewer is not. A literal load stays precise.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    d
}

fn selected(d: &TempDir) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--paths"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Two source files; `dyn` loads one by a computed path, `lit` by a literal. Editing either source must
/// select `dyn` (it may load anything); only the literal one selects `lit`.
fn check(d: &TempDir, a: &str, a_edit: &str, b: &str, b_edit: &str, dynamic: &str, literal: &str) {
    assert_eq!(selected(d), set(&[]), "unchanged tree selects nothing");
    let (pa, orig_a) = (a, std::fs::read_to_string(d.path().join(a)).unwrap());
    write(d.path(), pa, a_edit);
    let got = selected(d);
    assert!(got.contains(dynamic), "a computed load depends on every source file; edit of {a} selected {got:?}");
    assert!(got.contains(literal), "the literal load of {a} still selects its test: {got:?}");
    write(d.path(), pa, &orig_a);
    let orig_b = std::fs::read_to_string(d.path().join(b)).unwrap();
    write(d.path(), b, b_edit);
    let got = selected(d);
    assert!(got.contains(dynamic), "edit of {b}, which only the computed load could reach, selected {got:?}");
    assert!(!got.contains(literal), "a literal load stays precise: edit of {b} must not select {literal}, got {got:?}");
    write(d.path(), b, &orig_b);
}

#[test]
fn jest_computed_require_depends_on_every_source_file() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"jest":"29"}}"#),
        ("src/a.js", "module.exports = 1;\n"),
        ("src/b.js", "module.exports = 2;\n"),
        ("tests/dyn.test.js", "const n = process.env.N || 'a';\ntest('d', () => require('../src/' + n));\n"),
        ("tests/lit.test.js", "test('l', () => require('../src/a'));\n"),
    ]);
    check(&d, "src/a.js", "module.exports = 10;\n", "src/b.js", "module.exports = 20;\n", "tests/dyn.test.js", "tests/lit.test.js");
}

#[test]
fn jest_requireactual_and_mock_with_a_computed_path_are_untraceable_too() {
    for call in ["jest.requireActual('../src/' + n)", "jest.mock('../src/' + n)", "import('../src/' + n)", "require.context('../src', true)"] {
        let d = repo(&[
            ("package.json", r#"{"devDependencies":{"jest":"29"}}"#),
            ("src/a.js", "module.exports = 1;\n"),
            ("tests/dyn.test.js", &format!("const n = 'a';\ntest('d', () => {{ {call}; }});\n")),
        ]);
        write(d.path(), "src/a.js", "module.exports = 2;\n");
        assert!(selected(&d).contains("tests/dyn.test.js"), "{call}");
    }
}

#[test]
fn vitest_computed_import_depends_on_every_source_file() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("src/a.ts", "export const a = 1;\n"),
        ("src/b.ts", "export const b = 2;\n"),
        ("src/dyn.test.ts", "import { test } from 'vitest';\nconst n = 'a';\ntest('d', async () => { await import('./' + n); });\n"),
        ("src/lit.test.ts", "import { test } from 'vitest';\nimport './a';\ntest('l', () => {});\n"),
    ]);
    check(&d, "src/a.ts", "export const a = 10;\n", "src/b.ts", "export const b = 20;\n", "src/dyn.test.ts", "src/lit.test.ts");
}

#[test]
fn playwright_computed_import_depends_on_every_source_file() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"@playwright/test":"1"}}"#),
        ("playwright.config.ts", "export default { testDir: './e2e' };\n"),
        ("e2e/a.ts", "export const a = 1;\n"),
        ("e2e/b.ts", "export const b = 2;\n"),
        ("e2e/dyn.spec.ts", "import { test } from '@playwright/test';\nconst n = 'a';\ntest('d', async () => { await import('./' + n); });\n"),
        ("e2e/lit.spec.ts", "import { test } from '@playwright/test';\nimport './a';\ntest('l', async () => {});\n"),
    ]);
    check(&d, "e2e/a.ts", "export const a = 10;\n", "e2e/b.ts", "export const b = 20;\n", "e2e/dyn.spec.ts", "e2e/lit.spec.ts");
}

#[test]
fn pytest_computed_import_depends_on_every_source_file() {
    for call in ["importlib.import_module('pkg.' + name)", "__import__('pkg.' + name)", "runpy.run_module('pkg.' + name)"] {
        let d = repo(&[
            ("pyproject.toml", "[project]\nname='x'\n[tool.pytest.ini_options]\n"),
            ("pkg/__init__.py", ""),
            ("pkg/a.py", "A = 1\n"),
            ("pkg/b.py", "B = 2\n"),
            ("tests/test_dyn.py", &format!("import importlib, runpy\nname = 'a'\n\ndef test_d():\n    {call}\n")),
            ("tests/test_lit.py", "from pkg import a\n\ndef test_l():\n    assert a.A == 1\n"),
        ]);
        check(&d, "pkg/a.py", "A = 10\n", "pkg/b.py", "B = 20\n", "tests/test_dyn.py", "tests/test_lit.py");
    }
}

#[test]
fn pytest_literal_dynamic_import_stays_precise() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n[tool.pytest.ini_options]\n"),
        ("pkg/__init__.py", ""),
        ("pkg/a.py", "A = 1\n"),
        ("pkg/b.py", "B = 2\n"),
        ("tests/test_lit.py", "import importlib\n\ndef test_l():\n    importlib.import_module('pkg.a')\n"),
    ]);
    write(d.path(), "pkg/b.py", "B = 20\n");
    assert_eq!(selected(&d), set(&[]), "a literal import_module edge is precise");
    write(d.path(), "pkg/a.py", "A = 10\n");
    assert_eq!(selected(&d), set(&["tests/test_lit.py"]));
}

#[test]
fn jvm_computed_class_for_name_depends_on_every_source_file() {
    let d = repo(&[
        ("build.gradle.kts", "plugins { java }\n"),
        ("src/main/java/app/A.java", "package app;\npublic class A { public int f() { return 1; } }\n"),
        ("src/main/java/app/B.java", "package app;\npublic class B { public int g() { return 2; } }\n"),
        ("src/test/java/app/DynTest.java", "package app;\nimport org.junit.jupiter.api.Test;\nclass DynTest { @Test void t() throws Exception { String n = \"app.A\"; Class.forName(n); } }\n"),
        ("src/test/java/app/LitTest.java", "package app;\nimport org.junit.jupiter.api.Test;\nclass LitTest { @Test void t() { new A().f(); } }\n"),
    ]);
    check(
        &d,
        "src/main/java/app/A.java",
        "package app;\npublic class A { public int f() { return 10; } }\n",
        "src/main/java/app/B.java",
        "package app;\npublic class B { public int g() { return 20; } }\n",
        "src/test/java/app/DynTest.java",
        "src/test/java/app/LitTest.java",
    );
}

#[test]
fn go_computed_plugin_open_depends_on_every_source_file() {
    let d = repo(&[
        ("go.mod", "module example.com/x\n\ngo 1.22\n"),
        ("a/a.go", "package a\n\nfunc F() int { return 1 }\n"),
        ("b/b.go", "package b\n\nfunc G() int { return 2 }\n"),
        ("dyn/dyn_test.go", "package dyn\n\nimport (\n\t\"plugin\"\n\t\"testing\"\n)\n\nfunc TestD(t *testing.T) {\n\tname := \"x.so\"\n\t_, _ = plugin.Open(name)\n}\n"),
        ("lit/lit_test.go", "package lit\n\nimport (\n\t\"testing\"\n\n\t\"example.com/x/a\"\n)\n\nfunc TestL(t *testing.T) { _ = a.F() }\n"),
    ]);
    check(&d, "a/a.go", "package a\n\nfunc F() int { return 10 }\n", "b/b.go", "package b\n\nfunc G() int { return 20 }\n", "dyn/dyn_test.go", "lit/lit_test.go");
}

#[test]
fn test_files_do_not_depend_on_each_other_through_the_fallback() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"jest":"29"}}"#),
        ("src/a.js", "module.exports = 1;\n"),
        ("tests/dyn.test.js", "const n = 'a';\ntest('d', () => require('../src/' + n));\n"),
        ("tests/other.test.js", "test('o', () => {});\n"),
    ]);
    write(d.path(), "tests/other.test.js", "test('o', () => { /* changed */ expect(1).toBe(1); });\n");
    assert_eq!(selected(&d), set(&["tests/other.test.js"]), "only the changed test, not the dynamic one");
}
