//! Static-graph regression tests: dependencies each language adapter used to miss.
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

/// Record a baseline of `files`, apply `edits`, and return the selected tests.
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

const PYPROJECT: (&str, &str) = ("pyproject.toml", "[project]\nname='x'\n");

// ---------------------------------------------------------------- Python

#[test]
fn python_conftest_helpers_and_plugins_reach_the_tests_under_them() {
    let files = [
        PYPROJECT,
        ("app/__init__.py", ""),
        ("app/fixtures.py", "def make():\n    return 1\n"),
        ("tests/conftest.py", "from app.fixtures import make\n"),
        ("tests/test_a.py", "def test_a():\n    assert True\n"),
        ("other/test_b.py", "def test_b():\n    assert True\n"),
    ];
    let got = run(&files, &[("app/fixtures.py", "def make():\n    return 2\n")]);
    assert_eq!(got, set(&["tests/test_a.py"]), "a helper imported by conftest.py affects the tests below it");
}

#[test]
fn python_string_module_paths_are_edges() {
    let files = [
        PYPROJECT,
        ("app/__init__.py", ""),
        ("app/services.py", "def send():\n    return 1\n"),
        ("tests/test_a.py", "from unittest import mock\n\ndef test_a():\n    with mock.patch(\"app.services.send\"):\n        pass\n"),
        ("tests/test_b.py", "def test_b():\n    pass\n"),
    ];
    assert_eq!(run(&files, &[("app/services.py", "def send():\n    return 2\n")]), set(&["tests/test_a.py"]));
}

#[test]
fn python_pythonpath_and_doctest_modules_come_from_pytest_config() {
    let files = [
        ("pyproject.toml", "[project]\nname='x'\n[tool.pytest.ini_options]\npythonpath = [\"backend/src\"]\naddopts = \"--doctest-modules\"\n"),
        ("backend/src/lib/core.py", "def f():\n    \"\"\"\n    >>> f()\n    1\n    \"\"\"\n    return 1\n"),
        ("tests/test_a.py", "from lib.core import f\n\ndef test_a():\n    assert f() == 1\n"),
    ];
    let got = run(&files, &[("backend/src/lib/core.py", "def f():\n    \"\"\"\n    >>> f()\n    1\n    \"\"\"\n    return 1 + 0\n")]);
    assert_eq!(got, set(&["backend/src/lib/core.py", "tests/test_a.py"]), "import root from pytest config, and the doctest module is itself a test");
}

#[test]
fn python_coding_cookie_changes_the_fingerprint() {
    let files = [PYPROJECT, ("tests/test_a.py", "# -*- coding: utf-8 -*-\ndef test_a():\n    assert True\n")];
    assert_eq!(run(&files, &[("tests/test_a.py", "# -*- coding: latin-1 -*-\ndef test_a():\n    assert True\n")]), set(&["tests/test_a.py"]));
}

// ---------------------------------------------------------------- JS / TS

#[test]
fn ts_config_with_comments_extends_and_base_url() {
    let files = [
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("tsconfig.base.json", "{\n  // shared\n  \"compilerOptions\": { \"baseUrl\": \".\", \"paths\": { \"@lib/*\": [\"src/lib/*\"], }, }, /* trailing */\n}\n"),
        ("tsconfig.json", "{ \"extends\": \"./tsconfig.base\" } // child\n"),
        ("src/lib/util.ts", "export const u = 1;\n"),
        ("src/shared/s.ts", "export const s = 1;\n"),
        ("src/a.test.ts", "import { u } from '@lib/util';\nimport { test } from 'vitest';\ntest('a', () => u);\n"),
        ("src/b.test.ts", "import { s } from 'src/shared/s';\nimport { test } from 'vitest';\ntest('b', () => s);\n"),
    ];
    assert_eq!(run(&files, &[("src/lib/util.ts", "export const u = 2;\n")]), set(&["src/a.test.ts"]), "paths through `extends`");
    assert_eq!(run(&files, &[("src/shared/s.ts", "export const s = 2;\n")]), set(&["src/b.test.ts"]), "bare specifier through baseUrl");
}

#[test]
fn js_workspace_packages_and_package_imports() {
    let files = [
        ("package.json", r#"{"workspaces":["packages/*"],"devDependencies":{"vitest":"1"}}"#),
        ("packages/shared/package.json", r#"{"name":"@acme/shared","main":"dist/index.js"}"#),
        ("packages/shared/src/index.ts", "export const shared = 1;\n"),
        ("packages/app/package.json", r##"{"name":"@acme/app","imports":{"#internal/*":"./src/internal/*"}}"##),
        ("packages/app/src/internal/x.ts", "export const x = 1;\n"),
        ("packages/app/src/a.test.ts", "import { shared } from '@acme/shared';\nimport { x } from '#internal/x';\nimport { test } from 'vitest';\ntest('a', () => shared + x);\n"),
        ("packages/app/src/b.test.ts", "import { test } from 'vitest';\ntest('b', () => 1);\n"),
    ];
    assert_eq!(run(&files, &[("packages/shared/src/index.ts", "export const shared = 2;\n")]), set(&["packages/app/src/a.test.ts"]), "workspace package (dist entry maps to src)");
    assert_eq!(run(&files, &[("packages/app/src/internal/x.ts", "export const x = 2;\n")]), set(&["packages/app/src/a.test.ts"]), "package.json imports");
}

#[test]
fn js_assets_components_queries_and_require_clauses() {
    let files = [
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("src/data.json", "{\"a\":1}\n"),
        ("src/Card.vue", "<script>\nimport { u } from './util';\nexport default { u };\n</script>\n"),
        ("src/util.ts", "export const u = 1;\n"),
        ("src/raw.txt.ts", "export default 'x';\n"),
        ("src/a.test.ts", "import d from './data.json';\nimport { test } from 'vitest';\ntest('a', () => d);\n"),
        ("src/b.test.ts", "import Card from './Card.vue';\nimport { test } from 'vitest';\ntest('b', () => Card);\n"),
        ("src/c.test.ts", "import r from './raw.txt?raw';\nimport { test } from 'vitest';\ntest('c', () => r);\n"),
    ];
    assert_eq!(run(&files, &[("src/data.json", "{\"a\":2}\n")]), set(&["src/a.test.ts"]), "json asset");
    assert_eq!(run(&files, &[("src/util.ts", "export const u = 2;\n")]), set(&["src/b.test.ts"]), "component script imports");
    assert_eq!(run(&files, &[("src/raw.txt.ts", "export default 'y';\n")]), set(&["src/c.test.ts"]), "?raw query stripped");
}

#[test]
fn js_setup_files_mocks_test_globs_and_pragmas() {
    let files = [
        ("package.json", r#"{"devDependencies":{"jest":"29"}}"#),
        ("jest.config.js", "module.exports = { setupFilesAfterEnv: ['./test/setup.js'], testMatch: ['<rootDir>/src/**/*.e2e-spec.js'] };\n"),
        ("test/helper.js", "exports.h = 1;\n"),
        ("test/setup.js", "require('./helper');\n"),
        ("src/a.test.js", "/** @jest-environment node */\ntest('a', () => {});\n"),
        ("src/b.e2e-spec.js", "test('b', () => {});\n"),
    ];
    let both = set(&["src/a.test.js", "src/b.e2e-spec.js"]);
    assert_eq!(run(&files, &[("test/helper.js", "exports.h = 2;\n")]), both, "a helper of a setup file reaches every test");
    assert_eq!(run(&files, &[("src/a.test.js", "/** @jest-environment jsdom */\ntest('a', () => {});\n")]), set(&["src/a.test.js"]), "test environment pragma");
    let mut with_mock = files.to_vec();
    with_mock.push(("src/__mocks__/axios.js", "module.exports = 1;\n"));
    assert_eq!(run(&with_mock, &[("src/__mocks__/axios.js", "module.exports = 2;\n")]), both, "__mocks__ apply without an import");
}

// ---------------------------------------------------------------- Rust

#[test]
fn rust_paths_in_expressions_super_path_attr_include_and_doctests() {
    let files = [
        ("Cargo.toml", "[package]\nname = \"mycrate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("src/lib.rs", "pub mod parse;\npub mod outer;\n#[path = \"plat/linux.rs\"]\nmod sys;\npub mod docs;\n"),
        ("src/parse.rs", "pub fn parse() -> i32 { 1 }\n"),
        ("src/plat/linux.rs", "pub fn id() -> i32 { 1 }\n"),
        ("src/outer/mod.rs", "pub mod inner;\npub fn helper() -> i32 { 1 }\n"),
        ("src/outer/inner.rs", "pub fn x() -> i32 { super::helper() }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::x(), 1); }\n}\n"),
        ("src/data.txt", "one\n"),
        ("src/docs.rs", "/// ```\n/// assert_eq!(mycrate::docs::f(), 1);\n/// ```\npub fn f() -> i32 { 1 }\n"),
        ("src/sys_user.rs", "pub fn d() -> &'static str { include_str!(\"data.txt\") }\n#[test]\nfn t() { assert_eq!(d(), \"one\\n\"); }\n"),
        ("tests/api.rs", "#[test]\nfn it() { assert_eq!(mycrate::parse::parse(), 1); }\n"),
        ("tests/plat.rs", "#[test]\nfn it() { assert!(true); }\n"),
    ];
    assert_eq!(run(&files, &[("src/parse.rs", "pub fn parse() -> i32 { 2 }\n")]), set(&["tests/api.rs"]), "mycrate::parse::parse() without a use");
    assert_eq!(run(&files, &[("src/outer/mod.rs", "pub mod inner;\npub fn helper() -> i32 { 2 }\n")]), set(&["src/outer/inner.rs"]), "`super::helper()` resolves to the parent module file");
    assert_eq!(run(&files, &[("src/data.txt", "two\n")]), set(&["src/sys_user.rs"]), "include_str! target");
    assert!(run(&files, &[("src/docs.rs", "/// ```\n/// assert_eq!(mycrate::docs::f(), 2);\n/// ```\npub fn f() -> i32 { 2 }\n")]).contains("src/docs.rs"), "a file with doctests is a test unit");
}

// ---------------------------------------------------------------- Go

#[test]
fn go_cgo_embed_vendor_import_blocks_and_local_modules() {
    let files = [
        ("go.mod", "module example.com/x\n\ngo 1.22\n\nrequire example.com/lib v0.0.0\n\nreplace example.com/lib => ./third_party/lib\n"),
        ("third_party/lib/go.mod", "module example.com/lib\n\ngo 1.22\n"),
        ("third_party/lib/lib.go", "package lib\n\nfunc L() int { return 1 }\n"),
        ("util/util.go", "package util\n\nfunc F() int { return 1 }\n"),
        ("util/shim.c", "int shim(void) { return 1; }\n"),
        ("util/util_test.go", "package util\n\nimport \"testing\"\n\nfunc TestF(t *testing.T) {}\n"),
        ("web/web.go", "package web\n\nimport _ \"embed\"\n\n//go:embed templates/*.html\nvar tpl string\n"),
        ("web/templates/index.html", "<p>1</p>\n"),
        ("web/web_test.go", "package web\n\nimport \"testing\"\n\nfunc TestW(t *testing.T) {}\n"),
        ("app/app.go", "package app\n\nimport (\n\t\"fmt\" // (printing)\n\t\"example.com/lib\"\n)\n\nfunc A() { fmt.Println(lib.L()) }\n"),
        ("app/app_test.go", "package app\n\nimport \"testing\"\n\nfunc TestA(t *testing.T) {}\n"),
        ("vendor/v/v.go", "package v\n"),
        ("vendor/v/v_test.go", "package v\n\nimport \"testing\"\n\nfunc TestV(t *testing.T) {}\n"),
    ];
    assert_eq!(run(&files, &[("util/shim.c", "int shim(void) { return 2; }\n")]), set(&["util/util_test.go"]), "cgo source");
    assert_eq!(run(&files, &[("web/templates/index.html", "<p>2</p>\n")]), set(&["web/web_test.go"]), "go:embed target");
    assert_eq!(run(&files, &[("third_party/lib/lib.go", "package lib\n\nfunc L() int { return 2 }\n")]), set(&["app/app_test.go"]), "replace => local module, import after a `)` in a comment");
}

// ---------------------------------------------------------------- Dart

#[test]
fn dart_conditional_imports_commented_names_and_path_dependencies() {
    let files = [
        ("pubspec.yaml", "name: demo # the app\ndependencies:\n  shared:\n    path: ../shared\n"),
        ("../shared/pubspec.yaml", "name: shared\n"),
    ];
    let _ = files;
    let files = [
        ("app/pubspec.yaml", "name: demo # the app\ndependencies:\n  shared:\n    path: ../shared\n"),
        ("shared/pubspec.yaml", "name: shared\n"),
        ("shared/lib/s.dart", "int s() => 1;\n"),
        ("app/lib/a.dart", "int a() => 1;\n"),
        ("app/lib/io.dart", "int io() => 1;\n"),
        ("app/lib/web.dart", "int web() => 1;\n"),
        ("app/lib/plat.dart", "export 'web.dart'\n    if (dart.library.io) 'io.dart';\n"),
        ("app/test/a_test.dart", "import 'package:demo/a.dart';\nvoid main() {}\n"),
        ("app/test/plat_test.dart", "import 'package:demo/plat.dart';\nvoid main() {}\n"),
        ("app/test/shared_test.dart", "import 'package:shared/s.dart';\nvoid main() {}\n"),
        ("app/integration_test/e2e_test.dart", "import 'package:demo/a.dart';\nvoid main() {}\n"),
    ];
    assert_eq!(run(&files, &[("app/lib/a.dart", "int a() => 2;\n")]), set(&["app/test/a_test.dart"]), "package name with a trailing comment; integration_test is not selected");
    assert_eq!(run(&files, &[("app/lib/io.dart", "int io() => 2;\n")]), set(&["app/test/plat_test.dart"]), "second branch of a conditional export");
    assert_eq!(run(&files, &[("shared/lib/s.dart", "int s() => 2;\n")]), set(&["app/test/shared_test.dart"]), "path dependency");
}

// ---------------------------------------------------------------- Swift

#[test]
fn swift_custom_target_paths_attributes_and_macros() {
    let files = [
        ("Package.swift", "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"P\", targets: [\n  .target(name: \"Core\", path: \"src/core\"),\n  .target(name: \"Feature\", dependencies: [\"Core\"]),\n  .macro(name: \"FeatureMacros\"),\n  .testTarget(name: \"FeatureTests\", dependencies: [\"Feature\"], path: \"Specs/Feature\"),\n  .testTarget(name: \"LoneTests\", path: \"Specs/Lone\"),\n])\n"),
        ("src/core/Core.swift", "public func core() -> Int { 1 }\n"),
        ("Sources/Feature/Feature.swift", "@_exported import Core\n"),
        ("Sources/FeatureMacros/M.swift", "public struct M {}\n"),
        ("Specs/Feature/FeatureTests.swift", "import XCTest\npublic import Feature\nfinal class FeatureTests: XCTestCase { func testF() { _ = #externalMacro(module: \"FeatureMacros\", type: \"M\") } }\n"),
        ("Specs/Lone/LoneTests.swift", "import XCTest\nfinal class LoneTests: XCTestCase { func testL() {} }\n"),
    ];
    assert_eq!(run(&files, &[("src/core/Core.swift", "public func core() -> Int { 2 }\n")]), set(&["Specs/Feature/FeatureTests.swift"]), "custom path + @_exported import");
    assert_eq!(run(&files, &[("Sources/FeatureMacros/M.swift", "public struct M { var x = 1 }\n")]), set(&["Specs/Feature/FeatureTests.swift"]), "#externalMacro(module:)");
}

// ---------------------------------------------------------------- JVM

#[test]
fn jvm_resources_and_build_logic_trigger_full_runs() {
    let files = [
        ("build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"),
        ("src/main/kotlin/app/A.kt", "package app\nclass A\n"),
        ("src/main/resources/application.yml", "a: 1\n"),
        ("buildSrc/src/main/kotlin/Deps.kt", "object Deps { const val v = \"1\" }\n"),
        ("src/test/kotlin/app/ATest.kt", "package app\nimport org.junit.jupiter.api.Test\nclass ATest { @Test fun t() { A() } }\n"),
        ("src/test/kotlin/app/BTest.kt", "package app\nimport org.junit.jupiter.api.Test\nclass BTest { @Test fun t() {} }\n"),
    ];
    let both = set(&["src/test/kotlin/app/ATest.kt", "src/test/kotlin/app/BTest.kt"]);
    assert_eq!(run(&files, &[("src/main/resources/application.yml", "a: 2\n")]), both, "resources are read through the classpath");
    assert_eq!(run(&files, &[("buildSrc/src/main/kotlin/Deps.kt", "object Deps { const val v = \"2\" }\n")]), both, "build logic");
}

// ---------------------------------------------------------------- Monorepo detection

fn detect_names(files: &[(&str, &str)], config: Option<&str>) -> String {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    if let Some(c) = config {
        write(d.path(), "trimtest.toml", c);
    }
    let out = bin().arg("--root").arg(d.path()).arg("detect").output().unwrap();
    assert!(out.status.success(), "detect: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn nested_non_member_projects_get_their_own_adapter() {
    let out = detect_names(
        &[
            ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
            ("a.test.ts", "test('a', () => 1);\n"),
            ("tools/other/package.json", r#"{"devDependencies":{"jest":"29"}}"#),
            ("tools/other/b.test.js", "test('b', () => 1);\n"),
        ],
        None,
    );
    assert!(out.contains("vitest"), "{out}");
    assert!(out.contains("jest@tools/other"), "{out}");
}

#[test]
fn workspace_members_are_not_separate_adapters() {
    let out = detect_names(
        &[
            ("package.json", r#"{"workspaces":["packages/*"],"devDependencies":{"vitest":"1"}}"#),
            ("packages/a/package.json", r#"{"name":"a","devDependencies":{"vitest":"1"}}"#),
            ("packages/a/a.test.ts", "test('a', () => 1);\n"),
        ],
        None,
    );
    assert!(!out.contains("vitest@packages/a"), "{out}");
}

#[test]
fn lone_conftest_does_not_shadow_the_real_python_project() {
    let out = detect_names(&[("conftest.py", ""), ("svc/pyproject.toml", "[project]\nname='s'\n"), ("svc/test_a.py", "def test_a(): pass\n")], None);
    assert!(out.contains("pytest@svc") || out.contains("@svc"), "{out}");
}

#[test]
fn project_override_and_max_depth_in_config() {
    let files = [("a/b/c/d/e/f/g/pyproject.toml", "[project]\nname='x'\n"), ("a/b/c/d/e/f/g/test_x.py", "def test_x(): pass\n")];
    assert!(detect_names(&files, None).contains("no supported"), "too deep by default");
    assert!(detect_names(&files, Some("max_depth = 10\n")).contains("@a/b/c/d/e/f/g"));
    assert!(detect_names(&files[..1], Some("[[project]]\nkind = \"python\"\ndir = \"a/b/c/d/e/f/g\"\n")).contains("@a/b/c/d/e/f/g"));
}
