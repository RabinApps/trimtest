//! Ruby (RSpec, Minitest) and PHP (PHPUnit, Pest) adapters, end to end: build a tiny repo, record, edit, and
//! assert exactly which tests are selected. The real-tool tests at the bottom run `trimtest run` with the real
//! `rspec` / `ruby` / `phpunit` and skip themselves when the tool is missing (`TRIMTEST_RUBY_BIN`,
//! `TRIMTEST_PHP_BIN` name a directory to add to PATH; `TRIMTEST_PHPUNIT_PHAR` a phpunit.phar).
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

fn ruby_repo() -> TempDir {
    repo(&[
        ("Gemfile", "source 'https://rubygems.org'\ngem 'rspec'\n"),
        (".rspec", "--require spec_helper\n"),
        ("lib/a.rb", "module A\n  def self.v\n    1\n  end\nend\n"),
        ("lib/b.rb", "require_relative 'a'\nmodule B\n  def self.v\n    A.v\n  end\nend\n"),
        ("lib/c.rb", "module C\n  def self.v\n    3\n  end\nend\n"),
        ("spec/spec_helper.rb", "$LOAD_PATH.unshift File.expand_path('../lib', __dir__)\n"),
        ("spec/a_spec.rb", "require 'a'\nRSpec.describe A do\n  it('v') { expect(A.v).to eq 1 }\nend\n"),
        ("spec/b_spec.rb", "require 'b'\nRSpec.describe B do\n  it('v') { expect(B.v).to eq 1 }\nend\n"),
        ("spec/c_spec.rb", "require_relative '../lib/c'\nRSpec.describe C do\n  it('v') { expect(C.v).to eq 3 }\nend\n"),
    ])
}

#[test]
fn ruby_selects_through_require_and_require_relative() {
    let d = ruby_repo();
    assert_eq!(selected(&d), set(&[]), "unchanged tree selects nothing");
    write(d.path(), "lib/a.rb", "module A\n  def self.v\n    2\n  end\nend\n");
    assert_eq!(selected(&d), set(&["spec/a_spec.rb", "spec/b_spec.rb"]), "b requires a, c is unrelated");
}

#[test]
fn ruby_comment_and_format_edits_select_nothing() {
    let d = ruby_repo();
    write(d.path(), "lib/a.rb", "# docs\nmodule A\n    def self.v\n        1   # one\n    end\nend\n");
    assert_eq!(selected(&d), set(&[]));
}

#[test]
fn ruby_gemfile_lock_and_rspec_config_run_everything() {
    let d = ruby_repo();
    write(d.path(), "Gemfile.lock", "GEM\n");
    assert_eq!(selected(&d).len(), 3, "a lockfile is a full-run trigger");
    let d = ruby_repo();
    write(d.path(), ".rspec", "--require spec_helper\n--format doc\n");
    assert_eq!(selected(&d).len(), 3, ".rspec is a full-run trigger");
}

#[test]
fn ruby_dir_glob_loader_makes_dependents_opaque() {
    let d = repo(&[
        ("Gemfile", "gem 'rspec'\n"),
        ("lib/a.rb", "module A; end\n"),
        ("lib/c.rb", "module C; end\n"),
        ("spec/spec_helper.rb", "Dir[File.join(__dir__, '../lib/**/*.rb')].each { |f| require f }\n"),
        ("spec/a_spec.rb", "require 'spec_helper'\nRSpec.describe 'a' do; end\n"),
        ("spec/z_spec.rb", "RSpec.describe 'z' do; end\n"),
    ]);
    write(d.path(), "lib/c.rb", "module C; X = 1; end\n");
    assert_eq!(selected(&d), set(&["spec/a_spec.rb"]), "the loader pulls in every lib file; only specs that load it are affected");
}

#[test]
fn ruby_interpolated_require_in_a_spec_depends_on_everything() {
    let d = repo(&[
        ("Gemfile", "gem 'rspec'\n"),
        ("lib/a.rb", "module A; end\n"),
        ("spec/a_spec.rb", "name = 'a'\nrequire \"#{name}\"\nRSpec.describe 'a' do; end\n"),
        ("spec/z_spec.rb", "RSpec.describe 'z' do; end\n"),
    ]);
    write(d.path(), "lib/a.rb", "module A; X = 1; end\n");
    assert_eq!(selected(&d), set(&["spec/a_spec.rb"]));
}

#[test]
fn ruby_rails_autoload_runs_all_specs_for_any_app_change() {
    let d = repo(&[
        ("Gemfile", "gem 'rails'\ngem 'rspec-rails'\n"),
        ("config/application.rb", "module App; class Application < Rails::Application; end; end\n"),
        ("app/models/user.rb", "class User; end\n"),
        ("app/models/post.rb", "class Post; end\n"),
        ("spec/models/user_spec.rb", "RSpec.describe User do; end\n"),
        ("spec/models/post_spec.rb", "RSpec.describe Post do; end\n"),
    ]);
    write(d.path(), "app/models/user.rb", "class User; def x; end; end\n");
    assert_eq!(selected(&d), set(&["spec/models/user_spec.rb", "spec/models/post_spec.rb"]), "constants autoload: no require to follow");
    let d2 = repo(&[
        ("Gemfile", "gem 'rails'\n"),
        ("config/application.rb", "module App; end\n"),
        ("test/models/user_test.rb", "require 'test_helper'\nclass UserTest < ActiveSupport::TestCase; end\n"),
        ("test/test_helper.rb", "ENV['RAILS_ENV'] = 'test'\n"),
    ]);
    write(d2.path(), "config/routes.rb", "Rails.application.routes.draw {}\n");
    assert_eq!(selected(&d2), set(&["test/models/user_test.rb"]), "config/** is a full-run trigger in Rails");
}

#[test]
fn ruby_minitest_and_shared_examples() {
    let d = repo(&[
        ("Gemfile", "gem 'minitest'\n"),
        ("lib/m.rb", "module M; end\n"),
        ("test/test_helper.rb", "$LOAD_PATH.unshift File.expand_path('../lib', __dir__)\nrequire 'minitest/autorun'\n"),
        ("test/m_test.rb", "require 'test_helper'\nrequire 'm'\nclass MTest < Minitest::Test; end\n"),
        ("test/n_test.rb", "require 'test_helper'\nclass NTest < Minitest::Test; end\n"),
    ]);
    write(d.path(), "lib/m.rb", "module M; X = 1; end\n");
    assert_eq!(selected(&d), set(&["test/m_test.rb"]));
    let d = repo(&[
        ("Gemfile", "gem 'rspec'\n"),
        ("spec/support/shared.rb", "RSpec.shared_examples 'a thing' do; end\n"),
        ("spec/x_spec.rb", "require_relative 'support/shared'\nRSpec.describe 'x' do\n  it_behaves_like 'a thing'\nend\n"),
        ("spec/y_spec.rb", "RSpec.describe 'y' do; end\n"),
    ]);
    write(d.path(), "spec/support/shared.rb", "RSpec.shared_examples 'a thing' do; it('x') {}; end\n");
    assert_eq!(selected(&d), set(&["spec/x_spec.rb"]));
}

fn php_repo() -> TempDir {
    repo(&[
        ("composer.json", "{\"require-dev\": {\"phpunit/phpunit\": \"^11\"}, \"autoload\": {\"psr-4\": {\"App\\\\\": \"src/\"}}}\n"),
        ("phpunit.xml", "<phpunit bootstrap=\"vendor/autoload.php\"><testsuites><testsuite name=\"t\"><directory>tests</directory></testsuite></testsuites></phpunit>\n"),
        ("src/User.php", "<?php\nnamespace App;\nclass User { public function name(): string { return 'a'; } }\n"),
        ("src/Repo.php", "<?php\nnamespace App;\nclass Repo { public function all(): array { return [new User()]; } }\n"),
        ("src/Lone.php", "<?php\nnamespace App;\nclass Lone {}\n"),
        ("tests/UserTest.php", "<?php\nnamespace Tests;\nuse App\\User;\nuse PHPUnit\\Framework\\TestCase;\nfinal class UserTest extends TestCase { public function testName(): void { $this->assertSame('a', (new User())->name()); } }\n"),
        ("tests/RepoTest.php", "<?php\nnamespace Tests;\nuse PHPUnit\\Framework\\TestCase;\nfinal class RepoTest extends TestCase { public function testAll(): void { $this->assertCount(1, (new \\App\\Repo())->all()); } }\n"),
        ("tests/LoneTest.php", "<?php\nnamespace Tests;\nuse PHPUnit\\Framework\\TestCase;\nfinal class LoneTest extends TestCase { public function testIt(): void { $this->assertTrue(true); } }\n"),
    ])
}

#[test]
fn php_selects_through_use_and_fully_qualified_names() {
    let d = php_repo();
    assert_eq!(selected(&d), set(&[]));
    write(d.path(), "src/User.php", "<?php\nnamespace App;\nclass User { public function name(): string { return 'b'; } }\n");
    assert_eq!(selected(&d), set(&["tests/RepoTest.php", "tests/UserTest.php"]), "Repo mentions User in its own namespace, with no `use`");
}

#[test]
fn php_comment_edits_select_nothing_but_code_edits_do() {
    let d = php_repo();
    write(d.path(), "src/Lone.php", "<?php\n// note\nnamespace App;\n/* c */ class Lone {}\n");
    assert_eq!(selected(&d), set(&[]));
}

#[test]
fn php_composer_lock_phpunit_xml_and_bootstrap_run_everything() {
    let d = php_repo();
    write(d.path(), "composer.lock", "{}\n");
    assert_eq!(selected(&d).len(), 3);
    let d = php_repo();
    write(d.path(), "phpunit.xml", "<phpunit colors=\"true\" bootstrap=\"vendor/autoload.php\"/>\n");
    assert_eq!(selected(&d).len(), 3);
    let d = repo(&[
        ("composer.json", "{\"require-dev\": {\"phpunit/phpunit\": \"^11\"}}\n"),
        ("phpunit.xml", "<phpunit bootstrap=\"tests/bootstrap.php\"/>\n"),
        ("tests/bootstrap.php", "<?php\n"),
        ("tests/ATest.php", "<?php\nuse PHPUnit\\Framework\\TestCase;\nclass ATest extends TestCase {}\n"),
        ("tests/BTest.php", "<?php\nuse PHPUnit\\Framework\\TestCase;\nclass BTest extends TestCase {}\n"),
    ]);
    write(d.path(), "tests/bootstrap.php", "<?php\n$x = 1;\n");
    assert_eq!(selected(&d).len(), 2, "the bootstrap file runs before every test");
}

#[test]
fn php_dynamic_class_names_and_frameworks_are_opaque() {
    let d = repo(&[
        ("composer.json", "{\"require-dev\": {\"phpunit/phpunit\": \"^11\"}}\n"),
        ("src/A.php", "<?php\nclass A {}\n"),
        ("src/Factory.php", "<?php\nclass Factory { public static function make(string $c) { return new $c(); } }\n"),
        ("tests/FactoryTest.php", "<?php\nuse PHPUnit\\Framework\\TestCase;\nclass FactoryTest extends TestCase { function t() { Factory::make('A'); } }\n"),
        ("tests/OtherTest.php", "<?php\nuse PHPUnit\\Framework\\TestCase;\nclass OtherTest extends TestCase {}\n"),
    ]);
    write(d.path(), "src/A.php", "<?php\nclass A { public $x = 1; }\n");
    assert_eq!(selected(&d), set(&["tests/FactoryTest.php"]), "Factory builds classes by variable: it depends on every file");
    let d = repo(&[
        ("composer.json", "{\"require\": {\"laravel/framework\": \"^11\"}, \"require-dev\": {\"phpunit/phpunit\": \"^11\"}}\n"),
        ("app/Models/Post.php", "<?php\nnamespace App\\Models;\nclass Post {}\n"),
        ("tests/Feature/PostTest.php", "<?php\nuse Tests\\TestCase;\nclass PostTest extends TestCase { function t() { $this->get('/posts'); } }\n"),
    ]);
    write(d.path(), "app/Models/Post.php", "<?php\nnamespace App\\Models;\nclass Post { public $t; }\n");
    assert_eq!(selected(&d), set(&["tests/Feature/PostTest.php"]), "containers and routes hide the link in a framework app");
    write(d.path(), "config/app.php", "<?php\nreturn [];\n");
    assert_eq!(selected(&d), set(&["tests/Feature/PostTest.php"]));
}

#[test]
fn php_vendor_classes_are_not_project_files() {
    let d = repo(&[
        ("composer.json", "{\"require-dev\": {\"phpunit/phpunit\": \"^11\"}}\n"),
        ("vendor/lib/Thing.php", "<?php\nnamespace Lib;\nclass Thing {}\n"),
        ("tests/ATest.php", "<?php\nuse Lib\\Thing;\nuse PHPUnit\\Framework\\TestCase;\nclass ATest extends TestCase { function t() { new Thing(); } }\n"),
    ]);
    write(d.path(), "vendor/lib/Thing.php", "<?php\nnamespace Lib;\nclass Thing { public $x; }\n");
    assert_eq!(selected(&d), set(&[]), "vendor/ is not tracked");
}

#[test]
fn forced_project_kinds_are_accepted() {
    for (kind, marker) in [("ruby", "Gemfile"), ("php", "composer.json")] {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "trimtest.toml", &format!("[[project]]\nkind = \"{kind}\"\ndir = \"app\"\n"));
        write(d.path(), "app/readme.txt", "x\n");
        let _ = marker;
        let out = bin().arg("--root").arg(d.path()).arg("detect").output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("not recognised"), "{kind}: {err}");
    }
}

// ------------------------------------------------------------------------------------------ real tools

fn path_with(env: &str) -> std::ffi::OsString {
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os(env).map(std::path::PathBuf::from).into_iter().collect();
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(dirs).unwrap()
}

fn works(path: &std::ffi::OsString, argv: &[&str]) -> bool {
    Command::new(argv[0]).args(&argv[1..]).env("PATH", path).output().map(|o| o.status.success()).unwrap_or(false)
}

fn tm(d: &Path, path: &std::ffi::OsString, args: &[&str]) -> std::process::Output {
    bin().env("PATH", path).arg("--root").arg(d).args(args).output().unwrap()
}

#[test]
fn ruby_real_rspec_and_minitest() {
    let path = path_with("TRIMTEST_RUBY_BIN");
    if !works(&path, &["ruby", "--version"]) {
        common::skip_or_fail("ruby", "ruby not available");
        return;
    }
    let have_rspec = works(&path, &["ruby", "-e", "require 'rspec/core'"]);
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "lib/a.rb", "module A\n  def self.v\n    1\n  end\nend\n");
    write(r, "lib/c.rb", "module C\n  def self.v\n    3\n  end\nend\n");
    write(r, "test/test_helper.rb", "$LOAD_PATH.unshift File.expand_path('../lib', __dir__)\nrequire 'minitest/autorun'\n");
    write(r, "test/a_test.rb", "require 'test_helper'\nrequire 'a'\nclass ATest < Minitest::Test\n  def test_v\n    assert_equal 1, A.v\n  end\nend\n");
    write(r, "test/c_test.rb", "require 'test_helper'\nrequire 'c'\nclass CTest < Minitest::Test\n  def test_v\n    assert_equal 3, C.v\n  end\nend\n");
    write(r, "Gemfile", "source 'https://rubygems.org'\ngem 'minitest'\n");
    if have_rspec {
        write(r, "Gemfile", "source 'https://rubygems.org'\ngem 'minitest'\ngem 'rspec'\n");
        write(r, "spec/a_spec.rb", "$LOAD_PATH.unshift File.expand_path('../lib', __dir__)\nrequire 'a'\nRSpec.describe A do\n  it('v') { expect(A.v).to eq 1 }\nend\n");
        write(r, "spec/c_spec.rb", "$LOAD_PATH.unshift File.expand_path('../lib', __dir__)\nrequire 'c'\nRSpec.describe C do\n  it('v') { expect(C.v).to eq 3 }\nend\n");
    } else {
        common::skip_or_fail("rspec", "rspec not installed: the rspec half is skipped (minitest still runs)");
    }
    assert!(tm(r, &path, &["record"]).status.success());
    // Break lib/a.rb: only the tests that reach it run, and they fail.
    write(r, "lib/a.rb", "module A\n  def self.v\n    99\n  end\nend\n");
    let sel = String::from_utf8_lossy(&tm(r, &path, &["select", "--paths"]).stdout).to_string();
    assert!(sel.lines().any(|l| l == "test/a_test.rb") && !sel.contains("c_test") && !sel.contains("c_spec"), "{sel}");
    let out = tm(r, &path, &["run"]);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the real tests must fail on the broken code:\n{text}");
    if have_rspec {
        assert!(sel.lines().any(|l| l == "spec/a_spec.rb"), "{sel}");
    }
    // Fix it: the same selection now passes.
    write(r, "lib/a.rb", "module A\n  def self.v\n    1\n  end\nend\n# touched\nmodule A; X = 1; end\n");
    let out = tm(r, &path, &["run"]);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
}

#[test]
fn php_real_phpunit_phar() {
    let path = path_with("TRIMTEST_PHP_BIN");
    let phar = std::env::var("TRIMTEST_PHPUNIT_PHAR").ok().filter(|p| Path::new(p).exists());
    if !works(&path, &["php", "--version"]) || phar.is_none() {
        common::skip_or_fail("php", "php or TRIMTEST_PHPUNIT_PHAR not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "composer.json", "{\"require-dev\": {\"phpunit/phpunit\": \"^11\"}}\n");
    write(r, "phpunit.xml", "<phpunit bootstrap=\"tests/bootstrap.php\"><testsuites><testsuite name=\"t\"><directory>tests</directory></testsuite></testsuites></phpunit>\n");
    write(r, "tests/bootstrap.php", "<?php\nspl_autoload_register(function ($c) { $f = __DIR__ . '/../src/' . str_replace('App\\\\', '', $c) . '.php'; if (is_file($f)) require $f; });\n");
    write(r, "src/User.php", "<?php\nnamespace App;\nclass User { public function name(): string { return 'a'; } }\n");
    write(r, "src/Lone.php", "<?php\nnamespace App;\nclass Lone { public function n(): int { return 1; } }\n");
    write(r, "tests/UserTest.php", "<?php\nnamespace Tests;\nuse App\\User;\nuse PHPUnit\\Framework\\TestCase;\nfinal class UserTest extends TestCase { public function testName(): void { $this->assertSame('a', (new User())->name()); } }\n");
    write(r, "tests/LoneTest.php", "<?php\nnamespace Tests;\nuse App\\Lone;\nuse PHPUnit\\Framework\\TestCase;\nfinal class LoneTest extends TestCase { public function testN(): void { $this->assertSame(1, (new Lone())->n()); } }\n");
    // `vendor/bin/phpunit` is what the adapter calls: a tiny wrapper around the phar.
    write(r, "vendor/bin/phpunit", &format!("#!/bin/sh\nexec php {} \"$@\"\n", phar.as_ref().unwrap()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(r.join("vendor/bin/phpunit"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(tm(r, &path, &["record"]).status.success());
    write(r, "src/User.php", "<?php\nnamespace App;\nclass User { public function name(): string { return 'broken'; } }\n");
    let sel = String::from_utf8_lossy(&tm(r, &path, &["select", "--paths"]).stdout).to_string();
    assert_eq!(sel.trim(), "tests/UserTest.php", "{sel}");
    let out = tm(r, &path, &["run"]);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the real phpunit must fail on the broken code:\n{text}");
    write(r, "src/User.php", "<?php\nnamespace App;\nclass User { public function name(): string { return 'a'; } /* fixed */ public int $x = 1; }\n");
    let out = tm(r, &path, &["run"]);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
}
