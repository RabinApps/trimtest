//! End-to-end checks: build a tiny repo per ecosystem, record a baseline, apply scripted
//! edits, and assert exactly which tests are selected.
mod common;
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

#[test]
fn python_selection() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("pkg/core.py", "from pkg.util import f\n\ndef g():\n    return f()\n"),
        ("pkg/other.py", "def h():\n    return 2\n"),
        ("tests/test_core.py", "from pkg.core import g\n\ndef test_g():\n    assert g() == 1\n"),
        ("tests/test_other.py", "from pkg import other\n\ndef test_h():\n    assert other.h() == 2\n"),
        ("tests/sub/conftest.py", "import pytest\n"),
        ("tests/sub/test_sub.py", "def test_x():\n    assert True\n"),
    ]);
    assert_eq!(selected(&d), set(&[]), "unchanged tree selects nothing");

    // Comment/format-only edit: nothing.
    write(d.path(), "pkg/util.py", "# docs\ndef f():\n    return  1   # one\n");
    assert_eq!(selected(&d), set(&[]), "format/comment-only edit selects nothing");

    // Real edit to a leaf: transitive dependents only.
    write(d.path(), "pkg/util.py", "def f():\n    return 3\n");
    assert_eq!(selected(&d), set(&["tests/test_core.py"]));

    // Back to baseline, then touch conftest: its directory's tests only.
    write(d.path(), "pkg/util.py", "def f():\n    return 1\n");
    write(d.path(), "tests/sub/conftest.py", "import pytest\nX = 1\n");
    assert_eq!(selected(&d), set(&["tests/sub/test_sub.py"]));

    // New test files are always selected.
    write(d.path(), "tests/sub/conftest.py", "import pytest\n");
    write(d.path(), "tests/test_new.py", "def test_n():\n    pass\n");
    assert_eq!(selected(&d), set(&["tests/test_new.py"]));
    std::fs::remove_file(d.path().join("tests/test_new.py")).unwrap();

    // Dependency manifest change: full run.
    write(d.path(), "pyproject.toml", "[project]\nname='x'\nversion='2'\n");
    assert_eq!(selected(&d), set(&["tests/sub/test_sub.py", "tests/test_core.py", "tests/test_other.py"]));
}

#[test]
fn vitest_and_playwright_selection() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"vitest":"1","@playwright/test":"1"}}"#),
        ("tsconfig.json", r#"{"compilerOptions":{"baseUrl":".","paths":{"@/*":["src/*"]}}}"#),
        ("playwright.config.ts", "export default { testDir: './e2e' };\n"),
        ("src/a.ts", "export const a = 1;\n"),
        ("src/b.ts", "import { a } from './a';\nexport const b = a + 1;\n"),
        ("src/c.ts", "export const c = 1;\n"),
        ("src/b.test.ts", "import { b } from '@/b';\nimport { test } from 'vitest';\ntest('b', () => b);\n"),
        ("src/c.test.ts", "import { c } from './c';\nimport { test } from 'vitest';\ntest('c', () => c);\n"),
        ("e2e/pages/home.ts", "export class Home {}\n"),
        ("e2e/home.spec.ts", "import { Home } from './pages/home';\nimport { test } from '@playwright/test';\ntest('home', () => new Home());\n"),
    ]);
    assert_eq!(selected(&d), set(&[]));
    write(d.path(), "src/a.ts", "export const a = 2;\n");
    assert_eq!(selected(&d), set(&["src/b.test.ts"]), "alias import + transitive dep");
    write(d.path(), "src/a.ts", "export const a = 1;\n");
    write(d.path(), "e2e/pages/home.ts", "export class Home { go() {} }\n");
    assert_eq!(selected(&d), set(&["e2e/home.spec.ts"]), "page object -> spec");
    write(d.path(), "e2e/pages/home.ts", "export class Home {}\n");
    write(d.path(), "src/c.ts", "export const c = 1; // comment\n");
    assert_eq!(selected(&d), set(&[]), "comment-only edit");
    write(d.path(), "package.json", r#"{"devDependencies":{"vitest":"2","@playwright/test":"1"}}"#);
    assert_eq!(selected(&d), set(&["e2e/home.spec.ts", "src/b.test.ts", "src/c.test.ts"]));
}

#[test]
fn rust_selection() {
    let d = repo(&[
        ("Cargo.toml", "[package]\nname = \"mycrate\"\nversion = \"0.1.0\"\n"),
        ("src/lib.rs", "pub mod a;\npub mod b;\n"),
        ("src/a.rs", "pub fn f() -> i32 { 1 }\n"),
        ("src/b.rs", "pub fn g() -> i32 { 2 }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::g(), 2); }\n}\n"),
        ("tests/uses_a.rs", "use mycrate::a::f;\n#[test]\nfn it() { assert_eq!(f(), 1); }\n"),
        ("tests/uses_b.rs", "use mycrate::b::g;\n#[test]\nfn it() { assert_eq!(g(), 2); }\n"),
    ]);
    assert_eq!(selected(&d), set(&[]));
    write(d.path(), "src/a.rs", "pub fn f() -> i32 { 1 + 0 }\n");
    assert_eq!(selected(&d), set(&["tests/uses_a.rs"]));
    write(d.path(), "src/a.rs", "pub fn f() -> i32 { 1 }\n");
    write(d.path(), "src/b.rs", "pub fn g() -> i32 { 3 }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::g(), 3); }\n}\n");
    assert_eq!(selected(&d), set(&["src/b.rs", "tests/uses_b.rs"]), "inline tests + integration dependent");
    write(d.path(), "Cargo.lock", "# lock\n");
    assert_eq!(selected(&d).len(), 3, "Cargo.lock forces a full run");
}

#[test]
fn go_selection() {
    let d = repo(&[
        ("go.mod", "module example.com/x\n\ngo 1.22\n"),
        ("util/util.go", "package util\n\nfunc F() int { return 1 }\n"),
        ("util/util_test.go", "package util\n\nimport \"testing\"\n\nfunc TestF(t *testing.T) {}\n"),
        ("app/app.go", "package app\n\nimport \"example.com/x/util\"\n\nfunc G() int { return util.F() }\n"),
        ("app/app_test.go", "package app\n\nimport \"testing\"\n\nfunc TestG(t *testing.T) {}\n"),
        ("solo/solo_test.go", "package solo\n\nimport \"testing\"\n\nfunc TestS(t *testing.T) {}\n"),
    ]);
    write(d.path(), "util/util.go", "package util\n\nfunc F() int { return 2 }\n");
    assert_eq!(selected(&d), set(&["app/app_test.go", "util/util_test.go"]));
}

#[test]
fn dart_zig_jvm_swift_selection() {
    let d = repo(&[
        ("pubspec.yaml", "name: demo\ndependencies:\n  flutter:\n    sdk: flutter\n"),
        ("lib/a.dart", "int a() => 1;\n"),
        ("lib/b.dart", "import 'package:demo/a.dart';\nint b() => a();\n"),
        ("lib/c.dart", "int c() => 3;\n"),
        ("test/b_test.dart", "import 'package:demo/b.dart';\nvoid main() {}\n"),
        ("test/c_test.dart", "import '../lib/c.dart';\nvoid main() {}\n"),
    ]);
    write(d.path(), "lib/a.dart", "int a() => 2;\n");
    assert_eq!(selected(&d), set(&["test/b_test.dart"]));

    let z = repo(&[
        ("build.zig", "pub fn build(b: *std.Build) void { _ = b; }\n"),
        ("src/a.zig", "pub fn a() i32 { return 1; }\ntest \"a\" { }\n"),
        ("src/b.zig", "const a = @import(\"a.zig\");\npub fn b() i32 { return a.a(); }\ntest \"b\" { }\n"),
        ("src/c.zig", "pub fn c() i32 { return 3; }\ntest \"c\" { }\n"),
    ]);
    write(z.path(), "src/a.zig", "pub fn a() i32 { return 2; }\ntest \"a\" { }\n");
    assert_eq!(selected(&z), set(&["src/a.zig", "src/b.zig"]));

    let j = repo(&[
        ("build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"),
        ("src/main/kotlin/app/Repo.kt", "package app\nclass Repo { fun load() = 1 }\n"),
        ("src/main/kotlin/app/Other.kt", "package app\nclass Other\n"),
        ("src/test/kotlin/app/RepoTest.kt", "package app\nimport org.junit.jupiter.api.Test\nclass RepoTest { @Test fun t() { Repo().load() } }\n"),
        ("src/test/kotlin/app/OtherTest.kt", "package app\nimport org.junit.jupiter.api.Test\nclass OtherTest { @Test fun t() { Other() } }\n"),
    ]);
    write(j.path(), "src/main/kotlin/app/Repo.kt", "package app\nclass Repo { fun load() = 2 }\n");
    assert_eq!(selected(&j), set(&["src/test/kotlin/app/RepoTest.kt"]));

    let s = repo(&[
        ("Package.swift", "// swift-tools-version:5.9\n"),
        ("Sources/Core/Core.swift", "public func core() -> Int { 1 }\n"),
        ("Sources/Feature/Feature.swift", "import Core\npublic func feature() -> Int { core() }\n"),
        ("Sources/Lone/Lone.swift", "public func lone() {}\n"),
        ("Tests/FeatureTests/FeatureTests.swift", "import XCTest\n@testable import Feature\nfinal class FeatureTests: XCTestCase { func testF() {} }\n"),
        ("Tests/LoneTests/LoneTests.swift", "import XCTest\n@testable import Lone\nfinal class LoneTests: XCTestCase { func testL() {} }\n"),
    ]);
    write(s.path(), "Sources/Core/Core.swift", "public func core() -> Int { 2 }\n");
    assert_eq!(selected(&s), set(&["Tests/FeatureTests/FeatureTests.swift"]));
}

#[test]
fn git_base_mode_and_run_dry() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "pyproject.toml", "[project]\nname='x'\n");
    write(p, "m.py", "def f():\n    return 1\n");
    write(p, "test_m.py", "from m import f\n\ndef test_f():\n    assert f() == 1\n");
    write(p, "test_free.py", "def test_z():\n    pass\n");
    let git = |args: &[&str]| {
        let s = Command::new("git").args(args).current_dir(p).output().unwrap();
        assert!(s.status.success(), "{}", String::from_utf8_lossy(&s.stderr));
    };
    git(&["init", "-q"]);
    git(&["-c", "user.email=a@b.c", "-c", "user.name=t", "add", "-A"]);
    git(&["-c", "user.email=a@b.c", "-c", "user.name=t", "commit", "-qm", "init"]);
    write(p, "m.py", "def f():\n    return 2\n");
    let out = bin().arg("--root").arg(p).args(["select", "--paths", "--base", "HEAD"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "test_m.py");
    let out = bin().arg("--root").arg(p).args(["run", "--base", "HEAD", "--dry-run"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("python3 -m pytest test_m.py"), "{text}");
}

/// Edit `.trimtest/map.json` to simulate a `record --coverage` result without needing the
/// ecosystem's coverage tooling installed.
fn inject_rec(d: &TempDir, adapter: &str, test: &str, files: &[&str], stale_fp: bool) {
    let p = d.path().join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let fp = if stale_fp { "stale".to_string() } else { m["cache"][adapter][test]["fp"].as_str().unwrap().to_string() };
    m["rec"] = serde_json::json!({ adapter: { test: { "fp": fp, "files": files } } });
    std::fs::write(p, serde_json::to_string(&m).unwrap()).unwrap();
}

fn selected_tier(d: &TempDir, tier: &str) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--paths", "--tier", tier]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

#[test]
fn recorded_tier_overrides_static_graph() {
    let files: &[(&str, &str)] = &[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("pkg/dyn.py", "def d():\n    return 1\n"),
        ("pkg/core.py", "from pkg.util import f\n\ndef g():\n    return f()\n"),
        ("tests/test_core.py", "from pkg.core import g\n\ndef test_g():\n    assert g() == 1\n"),
    ];
    // Measured: the test never executed util.py (e.g. erased import) but did execute dyn.py
    // through a dynamic import that the static graph cannot see.
    let d = repo(files);
    inject_rec_exec(&d, "tests/test_core.py", &["pkg/core.py", "pkg/dyn.py", "tests/test_core.py"], serde_json::json!({"pkg/core.py": ["g"], "pkg/dyn.py": ["d"], "tests/test_core.py": ["test_g"]}));

    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    assert_eq!(selected_tier(&d, "auto"), set(&[]), "measured execution says util.py is not reached");
    assert_eq!(selected_tier(&d, "static"), set(&["tests/test_core.py"]), "--tier static ignores recordings");

    write(d.path(), "pkg/util.py", "def f():\n    return 1\n");
    write(d.path(), "pkg/dyn.py", "def d():\n    return 2\n");
    assert_eq!(selected_tier(&d, "auto"), set(&["tests/test_core.py"]), "dynamic dependency caught");
    assert_eq!(selected_tier(&d, "static"), set(&[]), "static graph is blind to it");

    // A recording made against an older version of the test is ignored (falls back to static).
    let d = repo(files);
    inject_rec(&d, "pytest", "tests/test_core.py", &["tests/test_core.py"], true);
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    assert_eq!(selected_tier(&d, "auto"), set(&["tests/test_core.py"]), "stale recording must not hide dependents");
}

fn inject_rec_exec(d: &TempDir, test: &str, files: &[&str], exec: serde_json::Value) {
    let p = d.path().join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let fp = m["cache"]["pytest"][test]["fp"].as_str().unwrap().to_string();
    m["rec"] = serde_json::json!({ "pytest": { test: { "fp": fp, "files": files, "exec": exec } } });
    std::fs::write(p, serde_json::to_string(&m).unwrap()).unwrap();
}

const UTIL: &str =
    "LIMIT = 5\n\ndef f():\n    return 1\n\ndef g():\n    return LIMIT\n\nclass Box:\n    size = 2\n\n    def area(self):\n        return self.size\n\nif __name__ == \"__main__\":\n    print(f())\n";

#[test]
fn function_level_selection() {
    let files: &[(&str, &str)] = &[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", UTIL),
        ("pkg/star.py", "from pkg.util import *\n"),
        ("tests/test_a.py", "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n"),
    ];
    let d = repo(files);
    // The test ran only `f` (+ module code) in util.py.
    inject_rec_exec(&d, "tests/test_a.py", &["pkg/util.py", "tests/test_a.py"], serde_json::json!({ "pkg/util.py": ["f"] }));

    let edit = |from: &str, to: &str| write(d.path(), "pkg/util.py", &UTIL.replacen(from, to, 1));

    edit("return LIMIT", "return LIMIT + 1");
    assert_eq!(selected(&d), set(&[]), "an unexecuted function changed");
    edit("    return 1\n", "    return 2\n");
    assert_eq!(selected(&d), set(&["tests/test_a.py"]), "the executed function changed");
    edit("LIMIT = 5", "LIMIT = 6");
    assert_eq!(selected(&d), set(&[]), "a constant nothing executed reads");
    edit("size = 2", "size = 3");
    assert_eq!(selected(&d), set(&[]), "class header changed but none of its methods ran");
    edit("print(f())", "print(f(), 1)");
    assert_eq!(selected(&d), set(&[]), "__main__ block never runs on import");
    edit("LIMIT = 5\n", "LIMIT = 5\nregister()\n");
    assert_eq!(selected(&d), set(&["tests/test_a.py"]), "new import-time statement can have side effects");
    write(d.path(), "pkg/util.py", UTIL);

    // A wildcard importer that ran makes every changed name relevant.
    inject_rec_exec(&d, "tests/test_a.py", &["pkg/star.py", "pkg/util.py", "tests/test_a.py"], serde_json::json!({ "pkg/util.py": ["f"] }));
    edit("LIMIT = 5", "LIMIT = 6");
    assert_eq!(selected(&d), set(&["tests/test_a.py"]), "`from util import *` may use LIMIT");

    // A function that reads the changed constant and ran => selected, even without the wildcard.
    inject_rec_exec(&d, "tests/test_a.py", &["pkg/util.py", "tests/test_a.py"], serde_json::json!({ "pkg/util.py": ["g"] }));
    edit("LIMIT = 5", "LIMIT = 6");
    assert_eq!(selected(&d), set(&["tests/test_a.py"]), "g ran and reads LIMIT");
}

/// Issue #106: a test that starts processes is recorded as depending on every file, with no executed-function data
/// (a child's execution is never measured). A changed function in any of those files must select it: "no function of
/// this file ran" is only true of a recording that measured the file.
#[test]
fn a_recording_widened_by_a_spawn_selects_on_any_function_edit() {
    let files: &[(&str, &str)] =
        &[("pyproject.toml", "[project]\nname='x'\n"), ("pkg/__init__.py", ""), ("pkg/util.py", UTIL), ("tests/test_a.py", "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n")];
    let d = repo(files);
    inject_rec_exec(&d, "tests/test_a.py", &["pkg/util.py", "tests/test_a.py"], serde_json::json!({}));
    write(d.path(), "pkg/util.py", &UTIL.replacen("return LIMIT", "return LIMIT + 1", 1));
    assert_eq!(selected(&d), set(&["tests/test_a.py"]), "a child process may have run the changed function");
}

/// Full path with the real toolchain; skipped when pytest/coverage are not installed.
#[test]
fn function_level_with_real_coverage() {
    let ok = |m: &str| trimtest_core::proc::command(&["python3".to_string(), "-c".to_string(), format!("import {m}")], std::path::Path::new(".")).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok("pytest") || !ok("coverage") {
        common::skip_or_fail("python", "python3 with pytest and coverage not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n\ndef h():\n    return 3\n"),
        ("tests/test_f.py", "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n"),
        ("tests/test_h.py", "from pkg.util import h\n\ndef test_h():\n    assert h() == 3\n"),
    ] {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "pkg/util.py", "def f():\n    return 1\n\ndef h():\n    return 4\n");
    assert_eq!(selected(&d), set(&["tests/test_h.py"]));
}

/// Real `cargo llvm-cov`; skipped when it is not installed.
#[test]
fn rust_recording_with_real_llvm_cov() {
    let ok = Command::new("cargo").args(["llvm-cov", "--version"]).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok {
        common::skip_or_fail("cargo-llvm-cov", "cargo-llvm-cov not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("Cargo.toml", "[package]\nname = \"mycrate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("src/lib.rs", "pub mod a;\npub mod heavy;\npub mod konst;\n"),
        ("src/a.rs", "use crate::heavy::h;\npub fn f() -> i32 { 1 }\npub fn uses_heavy() -> i32 { h() }\n"),
        ("src/heavy.rs", "pub fn h() -> i32 { 7 }\n"),
        ("src/konst.rs", "pub const K: i32 = 5;\n"),
        ("tests/uses_a.rs", "use mycrate::a::f;\nuse mycrate::konst::K;\n#[test]\nfn it() { assert_eq!(f() + K, 6); }\n"),
        // Starts a process: coverage cannot see the child, so it must depend on everything.
        ("tests/spawns.rs", "#[test]\nfn it() { let _ = std::process::Command::new(\"true\").status(); }\n"),
    ] {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let rd = TempDirRef(d.path());
    // `heavy.rs::h` never ran for uses_a. Only the spawning test depends on it: its child may run anything, and its
    // recording holds no per-function data, so any change to a file it lists selects it (#106).
    write(d.path(), "src/heavy.rs", "pub fn h() -> i32 { 8 }\n");
    assert_eq!(rd.sel(), set(&["tests/spawns.rs"]));
    write(d.path(), "src/heavy.rs", "pub fn h() -> i32 { 7 }\n");
    // `uses_heavy` shares a file with `f`, but uses_a never calls it: function-level, not just file-level.
    let a = "use crate::heavy::h;\npub fn f() -> i32 { 1 }\npub fn uses_heavy() -> i32 { h() }\n";
    write(d.path(), "src/a.rs", &a.replace("{ h() }", "{ h() + 1 }"));
    assert_eq!(rd.sel(), set(&["tests/spawns.rs"]));
    write(d.path(), "src/a.rs", a);
    // A constant is folded into callers: still selected for the test that uses it.
    write(d.path(), "src/konst.rs", "pub const K: i32 = 6;\n");
    assert_eq!(rd.sel(), set(&["tests/spawns.rs", "tests/uses_a.rs"]));
}

/// A comment or docstring that mentions `subprocess` starts no process, so the recording stays narrow.
#[test]
fn python_recording_ignores_subprocess_in_comments() {
    let ok = |m: &str| trimtest_core::proc::command(&["python3".to_string(), "-c".to_string(), format!("import {m}")], std::path::Path::new(".")).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok("pytest") || !ok("coverage") {
        common::skip_or_fail("python", "python3 with pytest and coverage not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("pkg/other.py", "def g():\n    return 2\n"),
        ("tests/test_f.py", "from pkg.util import f\n\n# Unlike subprocess.run, this runs in process.\ndef test_f():\n    \"\"\"No subprocess.Popen here.\"\"\"\n    assert f() == 1\n"),
    ] {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("starts other processes"), "{}", String::from_utf8_lossy(&out.stdout));
    write(d.path(), "pkg/other.py", "def g():\n    return 3\n");
    assert_eq!(selected(&d), set(&[]));
}

const LIB_RS: &str = "pub const LIMIT: i32 = 5;\n\npub fn used(x: i32) -> i32 {\n    x + LIMIT\n}\n\npub fn unused(x: i32) -> i32 {\n    x * 2\n}\n\npub struct Svc {\n    pub calls: i32,\n}\n\nimpl Svc {\n    pub fn run(&mut self) -> i32 {\n        self.calls += 1;\n        self.calls\n    }\n\n    pub fn stop(&self) -> i32 {\n        2\n    }\n}\n";

#[test]
fn rust_function_level_selection() {
    let (lib, test) = ("src/lib.rs", "tests/t.rs");
    let files: &[(&str, &str)] = &[
        ("Cargo.toml", "[package]\nname = \"rk\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        (lib, LIB_RS),
        (test, "use rk::*;\n#[test]\nfn t() {\n    let mut s = Svc { calls: 0 };\n    used(1);\n    s.run();\n}\n"),
    ];
    let d = repo(files);
    inject_rec_for(&d, "cargo", test, &[lib, test], serde_json::json!({ lib: ["used", "impl Svc.run"] }));
    let edit = |from: &str, to: &str| write(d.path(), lib, &LIB_RS.replacen(from, to, 1));

    edit("x * 2", "x * 3");
    assert_eq!(selected(&d), set(&[]), "unexecuted function");
    edit("        2\n", "        3\n");
    assert_eq!(selected(&d), set(&[]), "unexecuted method");
    edit("x + LIMIT", "x + LIMIT + 0");
    assert_eq!(selected(&d), set(&[test]), "executed function");
    edit("self.calls += 1;", "self.calls += 2;");
    assert_eq!(selected(&d), set(&[test]), "executed method");
    edit("LIMIT: i32 = 5", "LIMIT: i32 = 6");
    assert_eq!(selected(&d), set(&[test]), "a constant an executed function reads");
    edit("pub calls: i32,", "pub calls: i64,");
    assert_eq!(selected(&d), set(&[test]), "a struct the test builds");
    edit("pub fn stop(&self)", "pub fn halt(&self)");
    assert_eq!(selected(&d), set(&[test]), "a renamed method changes the impl header");
}

const LIB_DART: &str = "import 'b.dart';\n\nconst limit = 5;\n\nint used(int x) {\n  return x + limit;\n}\n\nint unused(int x) {\n  return x * 2;\n}\n\nclass Svc {\n  int calls = 0;\n  int run() => calls++;\n  int stop() => 2;\n}\n";

#[test]
fn dart_function_level_selection() {
    let (lib, test) = ("lib/a.dart", "test/a_test.dart");
    let files: &[(&str, &str)] = &[
        ("pubspec.yaml", "name: dpk\nenvironment:\n  sdk: ^3.0.0\n"),
        (lib, LIB_DART),
        ("lib/b.dart", "int other() => 7;\n"),
        (test, "import 'package:dpk/a.dart';\nvoid main() { used(1); Svc().run(); }\n"),
    ];
    let d = repo(files);
    inject_rec_for(&d, "dart", test, &[lib, test], serde_json::json!({ lib: ["used", "Svc.run"] }));
    let edit = |from: &str, to: &str| write(d.path(), lib, &LIB_DART.replacen(from, to, 1));

    edit("x * 2", "x * 3");
    assert_eq!(selected(&d), set(&[]), "unexecuted function");
    edit("=> 2;", "=> 3;");
    assert_eq!(selected(&d), set(&[]), "unexecuted method");
    edit("x + limit", "x + limit + 0");
    assert_eq!(selected(&d), set(&[test]), "executed function");
    edit("=> calls++;", "=> calls--;");
    assert_eq!(selected(&d), set(&[test]), "executed method");
    edit("int calls = 0;", "int calls = 1;");
    assert_eq!(selected(&d), set(&[test]), "field initializer, with a method of the class executed");
    edit("limit = 5", "limit = 6");
    assert_eq!(selected(&d), set(&[test]), "a constant an executed function reads");
    edit("import 'b.dart';", "import 'b.dart' as b;");
    assert_eq!(selected(&d), set(&[test]), "an import is never skipped");
    edit("int stop() => 2;", "int stop() => 2;\n  int extra() => 4;");
    assert_eq!(selected(&d), set(&[test]), "a new member changes the class header");
}

#[test]
fn flutter_non_dart_inputs_are_not_skipped() {
    let spec = "name: fapp\nenvironment:\n  sdk: ^3.0.0\ndependencies:\n  flutter:\n    sdk: flutter\nflutter:\n  assets:\n    - assets/images/\n    - assets/data.json\n  fonts:\n    - family: F\n      fonts:\n        - asset: fonts/F.ttf\n";
    let (t1, t2, t3) = ("test/a_test.dart", "test/b_test.dart", "test/c_test.dart");
    let d = repo(&[
        ("pubspec.yaml", spec),
        ("lib/a.dart", "int a() => 1;\n"),
        ("lib/b.dart", "int b() => 2;\n"),
        ("lib/model.dart", "part 'model.g.dart';\nclass M {}\n"),
        ("lib/model.g.dart", "part of 'model.dart';\nint gen() => 1;\n"),
        ("assets/images/logo.png", "png0"),
        ("assets/data.json", "{}"),
        ("fonts/F.ttf", "ttf0"),
        ("lib/l10n/app_en.arb", "{\"hi\": \"Hi\"}"),
        ("test/goldens/a.png", "g0"),
        ("test/fixtures/in.json", "{}"),
        (t1, "import 'package:fapp/a.dart';\nvoid main() { matchesGoldenFile('goldens/a.png'); }\n"),
        (t2, "import 'dart:io';\nimport 'package:fapp/b.dart';\nvoid main() { File('test/fixtures/in.json'); }\n"),
        (t3, "import 'package:fapp/model.dart';\nvoid main() {}\n"),
    ]);
    assert_eq!(selected(&d), set(&[]));
    let all = set(&[t1, t2, t3]);
    // Declared assets and fonts are loaded by name at run time from anywhere: run everything.
    for (f, orig) in [("assets/images/logo.png", "png0"), ("assets/data.json", "{}"), ("fonts/F.ttf", "ttf0"), ("lib/l10n/app_en.arb", "{\"hi\": \"Hi\"}")] {
        write(d.path(), f, "changed");
        assert_eq!(selected(&d), all, "{f}");
        write(d.path(), f, orig);
        assert_eq!(selected(&d), set(&[]), "{f} restored");
    }
    // A golden or fixture a test names by literal belongs to that test.
    write(d.path(), "test/goldens/a.png", "g1");
    assert_eq!(selected(&d), set(&[t1]), "golden");
    let o = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(o.status.success());
    write(d.path(), "test/fixtures/in.json", "{\"a\":1}");
    assert_eq!(selected(&d), set(&[t2]), "fixture read by literal path");
    let o = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(o.status.success());
    // Part files stay file-level: the part and its owner are one unit.
    write(d.path(), "lib/model.g.dart", "part of 'model.dart';\nint gen() => 2;\n");
    assert_eq!(selected(&d), set(&[t3]), "part file");
}

#[test]
fn recorded_test_that_ran_a_reader_is_selected_when_its_data_file_changes() {
    let (lib, test, data) = ("lib/loader.dart", "test/a_test.dart", "data/rows.csv");
    let d = repo(&[
        ("pubspec.yaml", "name: dpk\nenvironment:\n  sdk: ^3.0.0\n"),
        (lib, "import 'dart:io';\nString load() => File('data/rows.csv').readAsStringSync();\n"),
        (data, "a,b\n"),
        (test, "import 'package:dpk/loader.dart';\nvoid main() { load(); }\n"),
    ]);
    inject_rec_for(&d, "dart", test, &[lib, test], serde_json::json!({ lib: ["load"] }));
    write(d.path(), data, "a,c\n");
    assert_eq!(selected(&d), set(&[test]), "a measured test that executed the reader of a changed data file");
}

const LIB_SWIFT: &str = "import Foundation\n\npublic let limit = 5\n\npublic func used(_ x: Int) -> Int {\n    return x + limit\n}\n\npublic func unused(_ x: Int) -> Int {\n    return x * 2\n}\n\npublic final class Svc {\n    var calls = 0\n    public init() {}\n    public func run() -> Int { calls += 1; return calls }\n    public func stop() -> Int { 2 }\n}\n";

#[test]
fn swift_function_level_selection() {
    let (lib, test) = ("Sources/Lib/A.swift", "Tests/LibTests/ATests.swift");
    let files: &[(&str, &str)] = &[
        (
            "Package.swift",
            "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"sk\", targets: [.target(name: \"Lib\"), .testTarget(name: \"LibTests\", dependencies: [\"Lib\"])])\n",
        ),
        (lib, LIB_SWIFT),
        (test, "import XCTest\n@testable import Lib\n\nfinal class ATests: XCTestCase {\n    func testIt() { _ = used(1); _ = Svc().run() }\n}\n"),
    ];
    let d = repo(files);
    inject_rec_for(&d, "swiftpm", test, &[lib, test], serde_json::json!({ lib: ["used", "Svc.init", "Svc.run"] }));
    let edit = |from: &str, to: &str| write(d.path(), lib, &LIB_SWIFT.replacen(from, to, 1));

    edit("x * 2", "x * 3");
    assert_eq!(selected(&d), set(&[]), "unexecuted function");
    edit("{ 2 }", "{ 3 }");
    assert_eq!(selected(&d), set(&[]), "unexecuted method");
    edit("x + limit", "x + limit + 0");
    assert_eq!(selected(&d), set(&[test]), "executed function");
    edit("calls += 1;", "calls += 2;");
    assert_eq!(selected(&d), set(&[test]), "executed method");
    edit("var calls = 0", "var calls = 1");
    assert_eq!(selected(&d), set(&[test]), "stored property initializer, with a method of the type executed");
    edit("limit = 5", "limit = 6");
    assert_eq!(selected(&d), set(&[test]), "a constant an executed function reads");
    edit("import Foundation", "import Foundation\nimport Dispatch");
    assert_eq!(selected(&d), set(&[test]), "an import is never skipped");
    edit("public func stop() -> Int { 2 }", "public func stop() -> Int { 2 }\n    public func extra() -> Int { 4 }");
    assert_eq!(selected(&d), set(&[test]), "a new member changes the type header");
    edit("public func stop()", "public func halt()");
    assert_eq!(selected(&d), set(&[test]), "a renamed method changes the type header");
}

const SVC_JAVA: &str = "package com.acme;\n\npublic class Svc {\n    static final int LIMIT = 5;\n    private int calls = 0;\n\n    public int used(int x) {\n        calls++;\n        return x + LIMIT;\n    }\n\n    public int unused(int x) {\n        return x * 2;\n    }\n\n    public int unused(String s) {\n        return s.length();\n    }\n}\n";

#[test]
fn java_function_level_selection() {
    let test = "src/test/java/com/acme/SvcTest.java";
    let files: &[(&str, &str)] = &[
        ("build.gradle.kts", "plugins { java }\n"),
        ("src/main/java/com/acme/Svc.java", SVC_JAVA),
        (test, "package com.acme;\n\nimport org.junit.jupiter.api.Test;\n\nclass SvcTest {\n    @Test\n    void t() { new Svc().used(1); }\n}\n"),
    ];
    let d = repo(files);
    let main = "src/main/java/com/acme/Svc.java";
    inject_rec_for(&d, "gradle", test, &[main, test], serde_json::json!({ main: ["Svc.used(int)"], test: ["SvcTest.t()"] }));
    let edit = |from: &str, to: &str| write(d.path(), main, &SVC_JAVA.replacen(from, to, 1));

    edit("x * 2", "x * 3");
    assert_eq!(selected(&d), set(&[]), "unexecuted method");
    edit("s.length()", "s.length() + 1");
    assert_eq!(selected(&d), set(&[]), "unexecuted overload");
    edit("calls++;", "calls += 2;");
    assert_eq!(selected(&d), set(&[test]), "executed method");
    edit("private int calls = 0;", "private int calls = 1;");
    assert_eq!(selected(&d), set(&[test]), "field initializer");
    edit("LIMIT = 5", "LIMIT = 6");
    assert_eq!(selected(&d), set(&[test]), "constant");
    edit("public int unused(int x) {", "public int unused(int x, int y) {");
    assert_eq!(selected(&d), set(&[test]), "a new overload signature is a changed method set, not a silent skip");
}

const SVC_KT: &str = "package com.acme

val topLevel = 5

class Svc(val seed: Int = 0) : Base() {
    val label = \"svc\"
    var calls = 0

    init {
        calls = 0
    }

    val doubled: Int
        get() = calls * 2

    fun used(x: Int): Int {
        calls++
        return x + seed
    }

    fun unused(x: Int): Int {
        return x * 2
    }

    fun unused(s: String): Int = s.length

    inline fun twice(f: () -> Int): Int = f() + f()
}
";

#[test]
fn kotlin_function_level_selection() {
    let test = "src/test/kotlin/com/acme/SvcTest.kt";
    let main = "src/main/kotlin/com/acme/Svc.kt";
    let files: &[(&str, &str)] = &[
        ("build.gradle.kts", "plugins { kotlin(\"jvm\") version \"2.0.0\" }\n"),
        (main, SVC_KT),
        (test, "package com.acme\n\nimport org.junit.jupiter.api.Test\n\nclass SvcTest {\n    @Test\n    fun t() {\n        Svc().used(1)\n    }\n}\n"),
    ];
    let d = repo(files);
    inject_rec_for(&d, "gradle", test, &[main, test], serde_json::json!({ main: ["Svc.used(Int)"], test: ["SvcTest.t()"] }));
    let edit = |from: &str, to: &str| {
        assert!(SVC_KT.contains(from), "{from}");
        write(d.path(), main, &SVC_KT.replacen(from, to, 1));
    };

    edit("x * 2", "x * 3");
    assert_eq!(selected(&d), set(&[]), "unexecuted function");
    edit("s.length", "s.length + 1");
    assert_eq!(selected(&d), set(&[]), "unexecuted overload with an expression body");
    edit("calls * 2", "calls * 3");
    assert_eq!(selected(&d), set(&[]), "unexecuted custom getter");
    edit("calls++", "calls += 2");
    assert_eq!(selected(&d), set(&[test]), "executed function");
    edit("val label = \"svc\"", "val label = \"other\"");
    assert_eq!(selected(&d), set(&[test]), "property initializer");
    edit("calls = 0\n    }", "calls = 1\n    }");
    assert_eq!(selected(&d), set(&[test]), "init block");
    edit("Base()", "Other()");
    assert_eq!(selected(&d), set(&[test]), "supertypes");
    edit("val seed: Int = 0", "val seed: Int = 1");
    assert_eq!(selected(&d), set(&[test]), "primary constructor default");
    edit("    fun unused(s: String)", "    fun extra() {}\n\n    fun unused(s: String)");
    assert_eq!(selected(&d), set(&[test]), "a new member changes the member set");
    edit("fun unused(x: Int): Int {", "fun unused(x: Int, y: Int): Int {");
    assert_eq!(selected(&d), set(&[test]), "a new overload signature is a changed method set, not a silent skip");
    edit("f() + f()", "f() + f() + 1");
    assert_eq!(selected(&d), set(&[test]), "an inline function is credited to its callers, so it always counts");
    edit("val topLevel = 5", "val topLevel = 6");
    assert_eq!(selected(&d), set(&[test]), "a top-level property");
}

/// Real `go test -coverprofile`; skipped when `go` is not installed.
#[test]
fn go_recording_with_real_go() {
    let ok = Command::new("go").arg("version").output().map(|o| o.status.success()).unwrap_or(false);
    if !ok {
        common::skip_or_fail("go", "go not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("go.mod", "module example.com/m\n\ngo 1.20\n"),
        ("a/a.go", "package a\n\nimport \"example.com/m/heavy\"\n\nfunc F() int { return 1 }\n\nfunc Unused() int {\n\treturn 3\n}\n\nfunc UsesHeavy() int { return heavy.H() }\n"),
        ("heavy/heavy.go", "package heavy\n\nfunc H() int { return 7 }\n"),
        ("a/a_test.go", "package a\n\nimport \"testing\"\n\nfunc TestF(t *testing.T) {\n\tif F() != 1 {\n\t\tt.Fatal(\"f\")\n\t}\n}\n"),
        ("b/b_test.go", "package b\n\nimport (\n\t\"testing\"\n\n\t\"example.com/m/heavy\"\n)\n\nfunc TestH(t *testing.T) {\n\tif heavy.H() != 7 {\n\t\tt.Fatal(\"h\")\n\t}\n}\n"),
    ] {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let rd = TempDirRef(d.path());
    // `a_test.go` never runs `heavy.H`, though its package imports it.
    write(d.path(), "heavy/heavy.go", "package heavy\n\nfunc H() int { return 8 }\n");
    assert_eq!(rd.sel(), set(&["b/b_test.go"]));
    write(d.path(), "heavy/heavy.go", "package heavy\n\nfunc H() int { return 7 }\n");
    // A function in the same file that the test never calls: editing it selects nothing.
    write(d.path(), "a/a.go", "package a\n\nimport \"example.com/m/heavy\"\n\nfunc F() int { return 1 }\n\nfunc Unused() int {\n\treturn 4\n}\n\nfunc UsesHeavy() int { return heavy.H() }\n");
    assert_eq!(rd.sel(), set(&[]), "unexecuted function in a file the test executed");
    // Code a test does run is still selected.
    write(d.path(), "a/a.go", "package a\n\nimport \"example.com/m/heavy\"\n\nfunc F() int { return 2 }\n\nfunc Unused() int {\n\treturn 3\n}\n\nfunc UsesHeavy() int { return heavy.H() }\n");
    assert_eq!(rd.sel(), set(&["a/a_test.go"]));
}

const LIB_GO: &str = "package svc\n\nimport \"fmt\"\n\nconst Limit = 5\n\ntype Svc struct {\n\tCalls int\n}\n\nfunc Used(x int) int {\n\treturn x + Limit\n}\n\nfunc Unused(x int) int {\n\treturn x * 2\n}\n\nfunc (s *Svc) Run() int {\n\ts.Calls++\n\treturn s.Calls\n}\n\nfunc (s *Svc) Stop() int {\n\treturn 2\n}\n\nfunc Show() {\n\tfmt.Println(1)\n}\n\nfunc Noop() {}\n";

#[test]
fn go_function_level_selection() {
    let (lib, test) = ("svc/svc.go", "svc/svc_test.go");
    let files: &[(&str, &str)] =
        &[("go.mod", "module example.com/m\n\ngo 1.20\n"), (lib, LIB_GO), (test, "package svc\n\nimport \"testing\"\n\nfunc TestIt(t *testing.T) {\n\tUsed(1)\n\ts := &Svc{}\n\ts.Run()\n}\n")];
    let d = repo(files);
    inject_rec_for(&d, "go", test, &[lib, test], serde_json::json!({ lib: ["Used", "(*Svc).Run"] }));
    let edit = |from: &str, to: &str| write(d.path(), lib, &LIB_GO.replacen(from, to, 1));

    edit("x * 2", "x * 3");
    assert_eq!(selected(&d), set(&[]), "unexecuted function");
    edit("return 2\n", "return 3\n");
    assert_eq!(selected(&d), set(&[]), "unexecuted method");
    edit("x + Limit", "x + Limit + 0");
    assert_eq!(selected(&d), set(&[test]), "executed function");
    edit("s.Calls++", "s.Calls += 2");
    assert_eq!(selected(&d), set(&[test]), "executed method");
    edit("Limit = 5", "Limit = 6");
    assert_eq!(selected(&d), set(&[test]), "a constant an executed function reads");
    edit("import \"fmt\"", "import f \"fmt\"");
    assert_eq!(selected(&d), set(&[test]), "an import is never skipped");
    edit("Calls int", "Calls int64");
    assert_eq!(selected(&d), set(&[test]), "a struct field an executed method reads");
    edit("func Show()", "func (s *Svc) Extra() int {\n\treturn 4\n}\n\nfunc Show()");
    assert_eq!(selected(&d), set(&[test]), "a new method changes the type");
    edit("func (s *Svc) Stop()", "func (s *Svc) Halt()");
    assert_eq!(selected(&d), set(&[test]), "a renamed method changes the type");
    // A function with no statements never shows in a coverage profile, so an edit to it is never skipped.
    edit("func Noop() {}", "func Noop() { Used(1) }");
    assert_eq!(selected(&d), set(&[test]), "a statement-less function that gained a body");
}

struct TempDirRef<'a>(&'a Path);
impl TempDirRef<'_> {
    fn sel(&self) -> BTreeSet<String> {
        let out = bin().arg("--root").arg(self.0).args(["select", "--paths"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
    }
}

fn inject_rec_for(d: &TempDir, adapter: &str, test: &str, files: &[&str], exec: serde_json::Value) {
    let p = d.path().join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let fp = m["cache"][adapter][test]["fp"].as_str().unwrap().to_string();
    m["rec"] = serde_json::json!({ adapter: { test: { "fp": fp, "files": files, "exec": exec } } });
    if adapter == "gradle" {
        // A JVM recording without a version is from before test helpers were kept apart, and is not trusted.
        m["rec"][adapter][test]["tool"] = "jacoco (test helpers apart)".into();
    }
    std::fs::write(p, serde_json::to_string(&m).unwrap()).unwrap();
}

const LIB_TS: &str = "export const LIMIT = 5;\nexport function used(x: number): number { return x + LIMIT; }\nexport function unused(x: number): number { return x * 2; }\nexport const arrow = (x: number) => x + 1;\nexport class Svc {\n  static LABEL = 'a';\n  run() { return 1; }\n  stop() { return 2; }\n}\n";

#[test]
fn js_function_level_selection() {
    let files: &[(&str, &str)] = &[
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("src/lib.ts", LIB_TS),
        ("src/barrel.ts", "export * from './lib';\n"),
        ("src/a.test.ts", "import { used } from './lib';\nimport { test } from 'vitest';\ntest('a', () => used(1));\n"),
    ];
    let d = repo(files);
    inject_rec_for(&d, "vitest", "src/a.test.ts", &["src/lib.ts", "src/a.test.ts"], serde_json::json!({ "src/lib.ts": ["used"] }));
    let edit = |from: &str, to: &str| write(d.path(), "src/lib.ts", &LIB_TS.replacen(from, to, 1));

    edit("x * 2", "x * 3");
    assert_eq!(selected(&d), set(&[]), "unexecuted function");
    edit("x + 1", "x + 2");
    assert_eq!(selected(&d), set(&[]), "unexecuted arrow function");
    edit("return 2;", "return 22;");
    assert_eq!(selected(&d), set(&[]), "unexecuted method");
    edit("static LABEL = 'a'", "static LABEL = 'b'");
    assert_eq!(selected(&d), set(&[]), "class header changed, no method ran");
    edit("x + LIMIT", "x + LIMIT + 0");
    assert_eq!(selected(&d), set(&["src/a.test.ts"]), "executed function");
    edit("LIMIT = 5", "LIMIT = 6");
    assert_eq!(selected(&d), set(&["src/a.test.ts"]), "`used` ran and reads LIMIT");

    // `export *` re-exports names invisibly: a recorded barrel makes every changed name relevant.
    inject_rec_for(&d, "vitest", "src/a.test.ts", &["src/barrel.ts", "src/lib.ts", "src/a.test.ts"], serde_json::json!({ "src/lib.ts": ["arrow"] }));
    edit("LIMIT = 5", "LIMIT = 7");
    assert_eq!(selected(&d), set(&["src/a.test.ts"]), "barrel re-exports everything");
}

/// A test that ran `run` of a file behind `export *`, whose file then gains or loses `added`.
fn behind_a_barrel(before: &str, after: &str) -> BTreeSet<String> {
    let lib = |extra: &str| format!("{extra}export function run() {{ return 1; }}\nexport function other() {{ return 2; }}\n");
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("vitest.config.ts", "export default { test: { include: ['src/**/*.test.ts'] } };\n"),
        ("src/lib.ts", &lib(before)),
        ("src/barrel.ts", "export * from './lib';\n"),
        ("src/a.test.ts", "import { run } from './barrel';\nimport { test } from 'vitest';\ntest('a', () => run());\n"),
    ]);
    inject_rec_for(&d, "vitest", "src/a.test.ts", &["src/barrel.ts", "src/lib.ts", "src/a.test.ts"], serde_json::json!({ "src/lib.ts": ["run"] }));
    write(d.path(), "src/lib.ts", &lib(after));
    selected(&d)
}

#[test]
fn a_private_constant_does_not_pass_through_export_star() {
    let quiet = [
        "const A = 1;\n",
        "const A = new Set(['x', 'y']);\n",
        "let A;\n",
        "const A = { a: [/x/, -1], f: () => boom() } as const;\n",
        "const A = new Map([['x', 1]]), B = `t`;\n",
        "const A = { run(x = missing) { return boom(); }, get b() { return boom(); }, async *c() {} };\n",
    ];
    for code in quiet {
        assert_eq!(behind_a_barrel("", code), set(&[]), "added: {code}");
        assert_eq!(behind_a_barrel(code, ""), set(&[]), "removed: {code}");
    }
    assert_eq!(behind_a_barrel("const A = 1;\n", "const A = 2;\n"), set(&[]), "changed, and nothing that ran reads it");
}

/// Shaped after zod commits a68a1aee, d941e959 and 410dd264: Vitest type-checks, and a function gains a private helper.
#[test]
fn a_private_name_used_in_a_typed_body_does_not_pass_through_export_star() {
    let select = |before: &str, after: &str| {
        let lib = |extra: &str| format!("{extra}export function run(): number {{ return 1; }}\n");
        let d = repo(&[
            ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
            ("vitest.config.ts", "export default { test: { include: ['src/**/*.test.ts'], typecheck: { enabled: true } } };\n"),
            ("src/lib.ts", &lib(before)),
            ("src/barrel.ts", "export * from './lib';\n"),
            ("src/a.test.ts", "import { run } from './barrel';\nimport { test } from 'vitest';\ntest('a', () => run());\n"),
        ]);
        inject_rec_for(&d, "vitest", "src/a.test.ts", &["src/barrel.ts", "src/lib.ts", "src/a.test.ts"], serde_json::json!({ "src/lib.ts": ["run"] }));
        write(d.path(), "src/lib.ts", &lib(after));
        selected(&d)
    };
    let all = set(&["src/a.test.ts"]);
    let plain = "export function other(s: string): boolean { return !s; }\n";
    for quiet in [
        "const bad = /x/;\nexport function other(s: string): boolean { return !s || bad.test(s); }\n",
        "type Bad = string;\nexport function other(s: string): boolean { const t: Bad = s; return !t; }\n",
        "interface Bad { s: string }\nexport const other2 = (s: string): boolean => ({ s } as Bad).s === '';\n",
    ] {
        assert_eq!(select(plain, quiet), set(&[]), "added: {quiet}");
        assert_eq!(select(quiet, plain), set(&[]), "removed: {quiet}");
    }
    for seen in [
        "const bad = /x/;\nexport function other(s: string) { return bad; }\n",
        "type Bad = string;\nexport function other(s: Bad): boolean { return !s; }\n",
        "type Bad = string;\nexport type Good = Bad;\n",
        "export type Bad = string;\nexport function other(s: string): boolean { const t: Bad = s; return !t; }\n",
    ] {
        assert_eq!(select(plain, seen), all, "added: {seen}");
        assert_eq!(select(seen, plain), all, "removed: {seen}");
    }
}

/// Shaped after zod 65475541, which widened the parameter of three functions that are written with overloads.
#[test]
fn an_overload_is_a_type_not_code_that_runs() {
    let lib = |over: &str, body: &str| format!("{over}export function pick(x: any): any {{ return {body}; }}\nexport function run() {{ return 1; }}\n");
    let one = "export function pick(x: string): string;\n";
    let two = "export function pick(x: string | null): string;\nexport function pick(x: number): number;\n";
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("vitest.config.ts", "export default { test: { include: ['src/**/*.test.ts'] } };\n"),
        ("src/lib.ts", &lib(one, "x")),
        ("src/a.test.ts", "import { run } from './lib';\nimport { test } from 'vitest';\ntest('a', () => run());\n"),
    ]);
    let ran = |f: &str| inject_rec_for(&d, "vitest", "src/a.test.ts", &["src/lib.ts", "src/a.test.ts"], serde_json::json!({ "src/lib.ts": [f] }));
    ran("run");
    for over in ["", two] {
        write(d.path(), "src/lib.ts", &lib(over, "x"));
        assert_eq!(selected(&d), set(&[]), "overloads: {over:?}");
    }
    // The body behind them still counts for a test that ran it.
    ran("pick");
    write(d.path(), "src/lib.ts", &lib(two, "[x]"));
    assert_eq!(selected(&d), set(&["src/a.test.ts"]));
}

#[test]
fn a_constant_that_others_may_notice_still_passes_through_export_star() {
    let all = set(&["src/a.test.ts"]);
    let loud = [
        "export const A = 1;\n",
        "const A = 1;\nexport { A };\n",
        "const A = 1;\nexport const B = A;\n",
        "const A = register();\n",
        "const A = missing;\n",
        "const A = `${missing}`;\n",
        "const A = [...missing];\n",
        "const A = { [missing()]: 1 };\n",
        "const A = { [missing()]() {} };\n",
        "const A = { run() {}, ...missing };\n",
        "const A = missing.x;\n",
        "const A = new Set(5);\n",
        "const A = new Map(['x']);\n",
        "import { Set } from './mine';\nconst A = new Set();\n",
        "const { A } = { A: 1 };\n",
    ];
    for code in loud {
        assert_eq!(behind_a_barrel("", code), all, "added: {code}");
    }
    assert_eq!(behind_a_barrel("export const A = 1;\n", "const A = 1;\n"), all, "no longer exported");
    assert_eq!(behind_a_barrel("const A = 1;\n", "export const A = 1;\n"), all, "exported now");
    // The code that ran reads it.
    let user = |v: u8| format!("const run2 = 0;\nconst A = {v};\nexport {{ run2 }};\nexport const f = () => A;\nexport const g = [A];\n");
    assert_eq!(behind_a_barrel(&user(1), &user(2)), all, "a statement reads it");
}

#[test]
fn kotlin_top_level_functions_are_package_wide() {
    let d = repo(&[
        ("build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"),
        ("src/main/kotlin/app/Util.kt", "package app\n\nfun helper() = 1\n"),
        ("src/main/kotlin/app/Repo.kt", "package app\n\nclass Repo { fun load() = helper() }\n"),
        ("src/main/kotlin/other/Lone.kt", "package other\n\nclass Lone\n"),
        ("src/test/kotlin/app/RepoTest.kt", "package app\n\nimport org.junit.jupiter.api.Test\n\nclass RepoTest { @Test fun t() { Repo().load() } }\n"),
        ("src/test/kotlin/other/LoneTest.kt", "package other\n\nimport org.junit.jupiter.api.Test\n\nclass LoneTest { @Test fun t() { Lone() } }\n"),
    ]);
    // `helper()` is used from Repo.kt with no import and no class name.
    write(d.path(), "src/main/kotlin/app/Util.kt", "package app\n\nfun helper() = 2\n");
    assert_eq!(selected(&d), set(&["src/test/kotlin/app/RepoTest.kt"]));
}

#[test]
fn jest_and_vitest_in_one_project_do_not_double_claim_tests() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"jest":"29","vitest":"1"}}"#),
        ("src/a.ts", "export const a = 1;\n"),
        ("src/v.test.ts", "import { test } from 'vitest';\nimport { a } from './a';\ntest('v', () => a);\n"),
        ("src/j.test.ts", "import { a } from './a';\ntest('j', () => a);\n"),
    ]);
    write(d.path(), "src/a.ts", "export const a = 2;\n");
    let out = bin().arg("--root").arg(d.path()).args(["select", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut owners: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for a in v["adapters"].as_array().unwrap() {
        for t in a["selected"].as_array().unwrap() {
            owners.entry(t["test"].as_str().unwrap().to_string()).or_default().push(a["adapter"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(owners["src/v.test.ts"], vec!["vitest"]);
    assert_eq!(owners["src/j.test.ts"], vec!["jest"]);
}

#[test]
fn playwright_path_mapping_from_config() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"@playwright/test":"1"}}"#),
        ("playwright.config.ts", "export default { testDir: './e2e' };\n"),
        ("trimtest.toml", "[map]\n\"app/**\" = [\"e2e/home.spec.ts\"]\n"),
        ("app/price.ts", "export const price = 5;\n"),
        ("e2e/home.spec.ts", "import { test } from '@playwright/test';\ntest('home', async () => {});\n"),
        ("e2e/other.spec.ts", "import { test } from '@playwright/test';\ntest('other', async () => {});\n"),
    ]);
    write(d.path(), "app/price.ts", "export const price = 6;\n");
    assert_eq!(selected(&d), set(&["e2e/home.spec.ts"]), "E2E specs have no import link to app code; [map] supplies it");
}

fn rec_tests(d: &TempDir) -> Vec<String> {
    let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    m["rec"]["pytest"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default()
}

#[test]
fn rebaselining_keeps_recordings_that_are_still_valid() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def f():\n    return 1\n"),
        ("pkg/other.py", "def g():\n    return 2\n"),
        ("tests/test_a.py", "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n"),
    ]);
    inject_rec_exec(&d, "tests/test_a.py", &["pkg/util.py", "tests/test_a.py"], serde_json::json!({ "pkg/util.py": ["f"] }));
    assert_eq!(rec_tests(&d), vec!["tests/test_a.py"]);
    let record = |d: &TempDir| {
        let o = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    };

    // A file the test never executed changes: its recording survives the re-baseline.
    write(d.path(), "pkg/other.py", "def g():\n    return 3\n");
    record(&d);
    assert_eq!(rec_tests(&d), vec!["tests/test_a.py"], "recording of an unaffected test is kept");

    // A file it executed changes: the old measurement no longer describes it, so it is dropped.
    write(d.path(), "pkg/util.py", "def f():\n    return 1  # same\n    \n");
    record(&d); // formatting-only: fingerprint unchanged, still valid
    assert_eq!(rec_tests(&d), vec!["tests/test_a.py"]);
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    record(&d);
    assert!(rec_tests(&d).is_empty(), "recording dropped once an executed file changed");
}

// ---- Playwright recorded tier, with a stand-in runner that writes what the browser hook would ----

/// A stand-in for `npx playwright test <spec>`: for each spec it writes the files the real hook writes into
/// `$TRIMTEST_PW_COV_DIR`, as if the page had executed `public/used.js`. `c.spec` runs a bundle nobody can trace,
/// `b.spec` never opens a page.
const FAKE_PW: &str = r#"
const fs = require('fs'), path = require('path'), { pathToFileURL } = require('url');
const dir = process.env.TRIMTEST_PW_COV_DIR;
const spec = process.argv.slice(2).join(' ');
fs.mkdirSync(dir, { recursive: true });
const root = process.cwd();
const url = (p) => pathToFileURL(path.join(root, p)).href;
let page = null;
if (spec.includes('a\\.spec')) page = { pageUrls: [url('public/index.html')], scripts: [{ url: url('public/used.js') }] };
if (spec.includes('c\\.spec')) page = { pageUrls: ['http://localhost:9/'], scripts: [{ url: 'http://localhost:9/assets/index-9f8e7d.js' }] };
if (page) fs.writeFileSync(path.join(dir, 'page-1-0.json'), JSON.stringify(page));
"#;

fn playwright_repo(extra: &[(&str, &str)]) -> Option<TempDir> {
    if Command::new("node").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        common::skip_or_fail("node", "node is not installed");
        return None;
    }
    let d = tempfile::tempdir().unwrap();
    let mut files: Vec<(&str, &str)> = vec![
        ("package.json", r#"{"devDependencies":{"@playwright/test":"1"}}"#),
        ("playwright.config.ts", "export default { testDir: './e2e' };\n"),
        ("trimtest.toml", "[runner]\nplaywright = \"node fake-pw.js\"\n[map]\n\"api/**\" = [\"e2e/b.spec.ts\"]\n"),
        ("fake-pw.js", FAKE_PW),
        ("public/index.html", "<script src=\"used.js\"></script>\n"),
        ("public/used.js", "window.used = 1;\n"),
        ("public/unused.js", "window.unused = 1;\n"),
        ("api/handler.ts", "export const handler = () => 1;\n"),
        ("e2e/helpers/page.ts", "export const open = () => '/';\n"),
        ("e2e/a.spec.ts", "import { test } from '@playwright/test';\nimport { open } from './helpers/page';\ntest('a', async ({ page }) => { await page.goto(open()); });\n"),
        ("e2e/b.spec.ts", "import { test } from '@playwright/test';\ntest('b', async ({ request }) => { await request.get('/api'); });\n"),
    ];
    files.extend_from_slice(extra);
    for (p, c) in &files {
        write(d.path(), p, c);
    }
    let o = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(o.status.success(), "record failed: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    Some(d)
}

#[test]
fn playwright_recording_adds_browser_execution_to_the_static_graph() {
    let Some(d) = playwright_repo(&[]) else { return };
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    let a = &rec["rec"]["playwright"]["e2e/a.spec.ts"];
    assert!(a["files"].as_array().is_some_and(|f| f.iter().any(|x| x == "public/used.js")), "{a}");
    assert!(rec["rec"]["playwright"].get("e2e/b.spec.ts").is_none(), "a spec that never opened a page keeps the static graph");

    // The page never loaded this script: nothing to run.
    write(d.path(), "public/unused.js", "window.unused = 2;\n");
    assert_eq!(selected(&d), set(&[]));
    write(d.path(), "public/unused.js", "window.unused = 1;\n");

    // The page executed this one.
    write(d.path(), "public/used.js", "window.used = 2;\n");
    assert_eq!(selected(&d), set(&["e2e/a.spec.ts"]));
    write(d.path(), "public/used.js", "window.used = 1;\n");

    // Node-side code the spec imports is invisible to browser coverage: the static edge stays.
    write(d.path(), "e2e/helpers/page.ts", "export const open = () => '/home';\n");
    assert_eq!(selected(&d), set(&["e2e/a.spec.ts"]));
    write(d.path(), "e2e/helpers/page.ts", "export const open = () => '/';\n");

    // Backend code never runs in the browser: the [map] rule still applies.
    write(d.path(), "api/handler.ts", "export const handler = () => 2;\n");
    assert_eq!(selected(&d), set(&["e2e/b.spec.ts"]));
}

/// An abstract `@SpringBootTest` base has no test methods, so it is not itself a test, but a concrete
/// JUnit subclass inherits the context: the base must carry the context dependency for the inheritance
/// edge to select the subclass when a component it never names changes (CodeRabbit 4836399763). A second
/// test names the changed component directly, so core selection has a precise edge for the change and
/// the subclass can only be selected through the base.
#[test]
fn a_spring_context_on_an_abstract_base_selects_its_concrete_subclass() {
    let d = repo(&[
        ("pom.xml", "<project/>\n"),
        ("src/main/java/p/Mailer.java", "package p;\npublic class Mailer { public String send() { return \"a\"; } }\n"),
        ("src/test/java/p/BaseTest.java", "package p;\nimport org.springframework.boot.test.context.SpringBootTest;\n@SpringBootTest\npublic abstract class BaseTest {}\n"),
        ("src/test/java/p/SubTest.java", "package p;\nimport org.junit.jupiter.api.Test;\npublic class SubTest extends BaseTest { @Test void t() {} }\n"),
        ("src/test/java/p/DirectTest.java", "package p;\nimport org.junit.jupiter.api.Test;\npublic class DirectTest { @Test void t() { new Mailer(); } }\n"),
    ]);
    assert_eq!(selected(&d), set(&[]), "unchanged tree selects nothing");
    write(d.path(), "src/main/java/p/Mailer.java", "package p;\npublic class Mailer { public String send() { return \"b\"; } }\n");
    assert_eq!(
        selected(&d),
        set(&["src/test/java/p/DirectTest.java", "src/test/java/p/SubTest.java"]),
        "the direct test names the component; the subclass reaches it only through the base's context dependency"
    );
}

#[test]
fn playwright_scripts_that_cannot_be_traced_make_the_spec_depend_on_everything() {
    let Some(d) = playwright_repo(&[("e2e/c.spec.ts", "import { test } from '@playwright/test';\ntest('c', async ({ page }) => { await page.goto('http://localhost:9/'); });\n")]) else { return };
    write(d.path(), "public/unused.js", "window.unused = 2;\n");
    assert_eq!(selected(&d), set(&["e2e/c.spec.ts"]), "an untraceable bundle ran, so any project file may be part of it");
}

// ---- A node process that dies mid-write leaves an incomplete V8 coverage file (seen with Jest on Windows) ----

/// A stand-in for `npx jest <spec>`: writes the V8 coverage of a run that executed `src/a.js`. `flaky.test.js`
/// also leaves an empty coverage file the first time it runs, `broken.test.js` every time.
const FAKE_JEST: &str = r#"
const fs = require('fs'), path = require('path'), { pathToFileURL } = require('url');
const dir = process.env.NODE_V8_COVERAGE;
const spec = process.argv[process.argv.length - 1].replace(/\\/g, '');
fs.mkdirSync(dir, { recursive: true });
const ran = (p) => ({ url: pathToFileURL(path.join(process.cwd(), p)).href, functions: [{ functionName: 'f', ranges: [{ count: 1 }] }] });
const test = spec.slice(spec.indexOf('src'));
fs.writeFileSync(path.join(dir, 'coverage-1-0-0.json'), JSON.stringify({ result: [ran('src/a.js'), ran(test)] }));
const first = !fs.existsSync('.trimtest/flaky-ran');
if (spec.includes('broken') || (spec.includes('flaky') && first)) fs.writeFileSync(path.join(dir, 'coverage-2-0-0.json'), '');
if (spec.includes('flaky')) fs.writeFileSync('.trimtest/flaky-ran', '');
"#;

#[test]
fn incomplete_v8_coverage_is_measured_again_and_never_recorded() {
    if Command::new("node").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        common::skip_or_fail("node", "node is not installed");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let test = "const { f } = require('./a');\ntest('t', () => f());\n";
    for (p, c) in [
        ("package.json", r#"{"devDependencies":{"jest":"29"}}"#),
        ("trimtest.toml", "[runner]\njest = \"node fake-jest.js\"\n"),
        ("fake-jest.js", FAKE_JEST),
        ("src/a.js", "exports.f = function f() {};\n"),
        ("src/broken.test.js", test),
        ("src/flaky.test.js", test),
    ] {
        write(d.path(), p, c);
    }
    let o = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "record failed: {}{err}", String::from_utf8_lossy(&o.stdout));
    let map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    // Dropping only the bad file would record too few dependencies, so a still incomplete measurement is discarded.
    assert!(map["rec"]["jest"].get("src/broken.test.js").is_none(), "{map}");
    assert!(map["rec"]["jest"].get("src/flaky.test.js").is_some(), "{map}\n{err}");
    assert!(err.contains("src/broken.test.js") && err.contains("static graph"), "{err}");
}

/// A `conftest.py` added after the recording was made is not in the recording, so the valid recording cannot
/// speak for it: it applies to every test below it (fixtures, autouse hooks, import-time patches).
#[test]
fn a_new_conftest_applies_to_recorded_tests_below_it() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/__init__.py", ""),
        ("pkg/core.py", "def g():\n    return 1\n"),
        ("tests/test_core.py", "from pkg.core import g\n\ndef test_g():\n    assert g() == 1\n"),
        ("tests/other/test_o.py", "def test_o():\n    assert True\n"),
    ]);
    inject_rec(&d, "pytest", "tests/test_core.py", &["pkg/core.py", "tests/test_core.py"], false);
    assert_eq!(selected_tier(&d, "auto"), set(&[]));
    write(d.path(), "tests/conftest.py", "import pytest\n\n@pytest.fixture(autouse=True)\ndef boom():\n    raise RuntimeError\n");
    let got = selected_tier(&d, "auto");
    assert!(got.contains("tests/test_core.py"), "{got:?}");
}
