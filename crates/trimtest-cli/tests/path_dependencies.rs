//! Two projects of one repo, `app` built from `core` by a path: a change in `core` runs the tests of `app`.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

struct Repo(tempfile::TempDir);

impl Repo {
    fn new(files: &[(&str, &str)]) -> Repo {
        let d = tempfile::tempdir().unwrap();
        for (p, c) in files {
            write(d.path(), p, c);
        }
        git(d.path(), &["init", "-q"]);
        git(d.path(), &["add", "-A"]);
        git(d.path(), &["commit", "-qm", "base"]);
        Repo(d)
    }

    /// The tests selected after `file` gets one more line, which is taken away again.
    fn after_edit(&self, file: &str, line: &str) -> BTreeSet<String> {
        let path = self.0.path().join(file);
        let before = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{before}{line}\n")).unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(self.0.path()).args(["select", "--paths", "--base", "HEAD"]).output().unwrap();
        std::fs::write(&path, before).unwrap();
        String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect()
    }
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn python_projects_installed_from_a_directory() {
    let app = |sources: &str| format!("[project]\nname = \"app\"\nversion = \"1\"\n{sources}\n[tool.pytest.ini_options]\ntestpaths = [\"tests\"]\n");
    let core = "[project]\nname = \"core\"\nversion = \"1\"\n[tool.uv.sources]\nbase = { path = \"../base\", editable = true }\n[tool.pytest.ini_options]\ntestpaths = [\"tests\"]\n";
    let r = Repo::new(&[
        ("base/pyproject.toml", "[project]\nname = \"base\"\nversion = \"1\"\n"),
        ("base/base/__init__.py", "def b(): return 1\n"),
        ("core/pyproject.toml", core),
        ("core/core/__init__.py", "from base import b\n"),
        ("core/tests/test_core.py", "from core import b\ndef test_b(): assert b() == 1\n"),
        ("core/README.md", "core\n"),
        ("app/pyproject.toml", &app("[tool.uv.sources]\ncore = { path = \"../core\", editable = true }")),
        ("app/tests/test_app.py", "from core import b\ndef test_app(): assert b() == 1\n"),
        ("other/pyproject.toml", &app("")),
        ("other/tests/test_other.py", "def test_other(): pass\n"),
    ]);
    let both = set(&["app/tests/test_app.py", "core/tests/test_core.py"]);
    assert_eq!(r.after_edit("core/core/__init__.py", "x = 1"), both);
    assert_eq!(r.after_edit("base/base/__init__.py", "x = 1"), both, "a dependency of a dependency");
    assert_eq!(r.after_edit("core/tests/test_core.py", "x = 1"), set(&["core/tests/test_core.py"]), "the tests of a dependency are not part of it");
    assert!(!r.after_edit("core/README.md", "x").contains("app/tests/test_app.py"));
    assert_eq!(r.after_edit("app/tests/test_app.py", "x = 1"), set(&["app/tests/test_app.py"]));
}

#[test]
fn crates_outside_the_workspace() {
    let core = "[package]\nname = \"corex\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n";
    let r = Repo::new(&[
        ("core/Cargo.toml", core),
        // The unit test in it makes the file a test file, and it is still what `app` is built from.
        ("core/src/lib.rs", "pub fn v() -> i32 { 1 }\n#[cfg(test)]\nmod t { #[test] fn v() { assert_eq!(super::v(), 1) } }\n"),
        ("core/tests/api.rs", "#[test]\nfn api() { assert_eq!(corex::v(), 1) }\n"),
        ("app/Cargo.toml", "[workspace]\nmembers = [\"one\"]\n[workspace.dependencies]\ncorex = { path = \"../core\" }\n"),
        ("app/one/Cargo.toml", "[package]\nname = \"one\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dev-dependencies]\ncorex = { workspace = true }\n"),
        ("app/one/src/lib.rs", ""),
        ("app/one/tests/a.rs", "#[test]\nfn a() { assert_eq!(corex::v(), 1) }\n"),
    ]);
    assert_eq!(r.after_edit("core/src/lib.rs", "pub fn w() {}"), set(&["app/one/tests/a.rs", "core/src/lib.rs", "core/tests/api.rs"]));
    assert_eq!(r.after_edit("core/tests/api.rs", "fn w() {}"), set(&["core/tests/api.rs"]));
}

#[test]
fn gems_builds_packages_and_mix_projects() {
    let r = Repo::new(&[
        ("rb/core/core.gemspec", "Gem::Specification.new { |s| s.name = 'core' }\n"),
        ("rb/core/lib/core.rb", "module Core; end\n"),
        ("rb/app/Gemfile", "source 'https://rubygems.org'\ngem 'rspec'\ngem 'core', path: '../core'\n"),
        ("rb/app/.rspec", "--color\n"),
        ("rb/app/spec/a_spec.rb", "require 'core'\nRSpec.describe(Core) { it('a') {} }\n"),
        ("jvm/core/settings.gradle.kts", "rootProject.name = \"core\"\n"),
        ("jvm/core/build.gradle.kts", "plugins { java }\n"),
        ("jvm/core/src/main/java/core/C.java", "package core;\npublic class C {}\n"),
        ("jvm/app/settings.gradle.kts", "includeBuild(\"../core\")\n"),
        ("jvm/app/build.gradle.kts", "plugins { java }\n"),
        ("jvm/app/src/test/java/app/ATest.java", "package app;\nimport org.junit.Test;\npublic class ATest { @Test public void a() { new core.C(); } }\n"),
        ("sw/core/Package.swift", "let package = Package(name: \"Core\", targets: [.target(name: \"Core\")])\n"),
        ("sw/core/Sources/Core/C.swift", "public struct C {}\n"),
        ("sw/app/Package.swift", "let package = Package(name: \"App\", dependencies: [.package(path: \"../core\")], targets: [.testTarget(name: \"AppTests\", dependencies: [\"Core\"])])\n"),
        ("sw/app/Tests/AppTests/A.swift", "import XCTest\nimport Core\nfinal class A: XCTestCase { func testA() { _ = C() } }\n"),
        ("ex/core/mix.exs", "defmodule Core.MixProject do\n  def project, do: [app: :core]\nend\n"),
        ("ex/core/lib/core.ex", "defmodule Core do\nend\n"),
        ("ex/app/mix.exs", "defmodule App.MixProject do\n  def project, do: [app: :app, deps: [{:core, path: \"../core\"}]]\nend\n"),
        ("ex/app/test/app_test.exs", "defmodule AppTest do\n  use ExUnit.Case\n  test \"a\", do: Core\nend\n"),
        ("zig/core/build.zig.zon", ".{ .name = .core }\n"),
        ("zig/core/src/root.zig", "pub const a = 1;\n"),
        ("zig/app/build.zig", "pub fn build() void {}\n"),
        ("zig/app/build.zig.zon", ".{ .name = .app, .dependencies = .{ .core = .{ .path = \"../core\" } } }\n"),
        ("zig/app/src/a.zig", "test \"a\" {}\n"),
    ]);
    assert_eq!(r.after_edit("rb/core/lib/core.rb", "X = 1"), set(&["rb/app/spec/a_spec.rb"]));
    assert_eq!(r.after_edit("jvm/core/src/main/java/core/C.java", "class D {}"), set(&["jvm/app/src/test/java/app/ATest.java"]));
    assert_eq!(r.after_edit("sw/core/Sources/Core/C.swift", "public struct D {}"), set(&["sw/app/Tests/AppTests/A.swift"]));
    assert_eq!(r.after_edit("ex/core/lib/core.ex", "# x\ndefmodule D do\nend"), set(&["ex/app/test/app_test.exs"]));
    assert_eq!(r.after_edit("zig/core/src/root.zig", "pub const b = 1;"), set(&["zig/app/build.zig", "zig/app/src/a.zig"]));
}

#[test]
fn npm_and_composer_packages() {
    let phpunit = "<phpunit><testsuites><testsuite name=\"a\"><directory>tests</directory></testsuite></testsuites></phpunit>";
    let r = Repo::new(&[
        // Tests of its own, so that no fallback to the directory hides a missing link.
        ("js/core/package.json", r#"{"name": "@x/core", "main": "index.js", "devDependencies": {"vitest": "1"}}"#),
        ("js/core/index.js", "export const v = 1;\n"),
        ("js/core/c.test.js", "import { v } from './index.js';\nimport { test } from 'vitest';\ntest('c', () => v);\n"),
        ("js/app/package.json", r#"{"name": "app", "dependencies": {"@x/core": "file:../core"}, "devDependencies": {"vitest": "1"}}"#),
        ("js/app/a.test.js", "import { v } from '@x/core';\nimport { test } from 'vitest';\ntest('a', () => v);\n"),
        ("php/core/composer.json", r#"{"name": "x/core", "require-dev": {"phpunit/phpunit": "^11"}, "autoload": {"psr-4": {"Core\\": "src/"}}}"#),
        ("php/core/phpunit.xml", phpunit),
        ("php/core/src/C.php", "<?php\nnamespace Core;\nclass C {}\n"),
        ("php/core/tests/CTest.php", "<?php\nuse Core\\C;\nclass CTest extends PHPUnit\\Framework\\TestCase { function testC() { new C(); } }\n"),
        ("php/app/composer.json", r#"{"name": "x/app", "repositories": [{"type": "path", "url": "../core"}], "require": {"x/core": "*"}, "require-dev": {"phpunit/phpunit": "^11"}}"#),
        ("php/app/phpunit.xml", phpunit),
        ("php/app/tests/ATest.php", "<?php\nuse Core\\C;\nclass ATest extends PHPUnit\\Framework\\TestCase { function testA() { new C(); } }\n"),
    ]);
    assert_eq!(r.after_edit("js/core/index.js", "export const w = 1;"), set(&["js/app/a.test.js", "js/core/c.test.js"]));
    assert_eq!(r.after_edit("php/core/src/C.php", "class D {}"), set(&["php/app/tests/ATest.php", "php/core/tests/CTest.php"]));
}

#[test]
fn a_dependency_inside_the_project() {
    let r = Repo::new(&[
        ("js/package.json", r#"{"name": "app", "dependencies": {"@x/core": "file:./libs/core"}, "devDependencies": {"vitest": "1"}}"#),
        ("js/libs/core/package.json", r#"{"name": "@x/core", "main": "index.js"}"#),
        ("js/libs/core/index.js", "export const v = 1;\n"),
        ("js/a.test.js", "import { v } from '@x/core';\nimport { test } from 'vitest';\ntest('a', () => v);\n"),
        ("py/pyproject.toml", "[project]\nname = \"app\"\n[tool.uv.sources]\ncore = { path = \"libs/core\" }\n[tool.pytest.ini_options]\ntestpaths = [\"tests\"]\n"),
        ("py/libs/core/pyproject.toml", "[project]\nname = \"core\"\n"),
        ("py/libs/core/src/core/__init__.py", "v = 1\n"),
        ("py/tests/test_a.py", "from core import v\ndef test_a(): assert v\n"),
        ("rs/Cargo.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ncorex = { path = \"vendor/core\" }\n"),
        ("rs/src/lib.rs", ""),
        ("rs/vendor/core/Cargo.toml", "[package]\nname = \"corex\"\nversion = \"0.1.0\"\n"),
        ("rs/vendor/core/src/lib.rs", "pub fn v() {}\n"),
        ("rs/tests/a.rs", "#[test]\nfn a() { corex::v() }\n"),
        ("rb/Gemfile", "gem 'rspec'\ngem 'core', path: 'libs/core'\n"),
        ("rb/.rspec", "--color\n"),
        ("rb/libs/core/core.gemspec", "Gem::Specification.new { |s| s.name = 'core' }\n"),
        ("rb/libs/core/lib/core.rb", "module Core; end\n"),
        ("rb/spec/a_spec.rb", "require 'core'\nRSpec.describe(Core) { it('a') {} }\n"),
        ("rb/spec/b_spec.rb", "RSpec.describe('b') { it('b') {} }\n"),
    ]);
    assert_eq!(r.after_edit("js/libs/core/index.js", "export const w = 1;"), set(&["js/a.test.js"]));
    assert_eq!(r.after_edit("py/libs/core/src/core/__init__.py", "w = 1"), set(&["py/tests/test_a.py"]));
    assert_eq!(r.after_edit("rs/vendor/core/src/lib.rs", "pub fn w() {}"), set(&["rs/tests/a.rs"]));
    assert_eq!(r.after_edit("rb/libs/core/lib/core.rb", "X = 1"), set(&["rb/spec/a_spec.rb"]), "the `require` finds the gem, so only its readers run");
}
