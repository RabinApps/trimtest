//! The repositories of languages themselves: their standard library is used without an import that says so.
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
fn a_standard_library_and_what_uses_it_without_importing_it() {
    let crate_named = |n: &str| format!("[package]\nname = \"{n}\"\nversion = \"0.0.0\"\n");
    let (core, alloc, std, tests) = (crate_named("core"), crate_named("alloc"), crate_named("std"), crate_named("coretests"));
    let r = Repo::new(&[
        ("rs/Cargo.toml", "[workspace]\nmembers = [\"core\", \"alloc\", \"std\", \"coretests\"]\n"),
        ("rs/core/Cargo.toml", &core),
        ("rs/core/src/lib.rs", "pub mod option;\n"),
        ("rs/core/src/option.rs", "pub enum Option<T> { None, Some(T) }\n"),
        ("rs/alloc/Cargo.toml", &alloc),
        ("rs/alloc/src/lib.rs", ""),
        ("rs/std/Cargo.toml", &std),
        ("rs/std/src/lib.rs", ""),
        ("rs/coretests/Cargo.toml", &tests),
        ("rs/coretests/tests/a.rs", "#[test]\nfn a() { assert!(Some(1).is_some()) }\n"),
        ("kt/build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"),
        ("kt/src/main/kotlin/Strings.kt", "package kotlin.text\nfun String.twice() = this + this\n"),
        ("kt/src/main/kotlin/Pair.kt", "package kotlin\nclass Pair\n"),
        ("kt/src/test/kotlin/ATest.kt", "package test\nimport org.junit.Test\nclass ATest { @Test fun a() { \"a\".twice(); Pair() } }\n"),
        ("zig/build.zig", "pub fn build() void {}\n"),
        ("zig/lib/std/std.zig", "pub const mem = @import(\"mem.zig\");\n"),
        ("zig/lib/std/mem.zig", "pub const a = 1;\n"),
        ("zig/test/a.zig", "const std = @import(\"std\");\ntest \"a\" { _ = std.mem.a; }\n"),
        ("ex/lib/elixir/mix.exs", "defmodule Elixir.MixProject do\n  def project do\n    [\n      app: :elixir,\n      version: 1\n    ]\n  end\nend\n"),
        ("ex/lib/elixir/lib/string.ex", "defmodule String do\nend\n"),
        ("ex/lib/logger/mix.exs", "defmodule Logger.MixProject do\n  def project, do: [app: :logger]\nend\n"),
        ("ex/lib/logger/test/logger_test.exs", "defmodule LoggerTest do\n  use ExUnit.Case\n  test \"a\", do: :ok\nend\n"),
    ]);
    assert!(r.after_edit("rs/core/src/option.rs", "pub fn x() {}").contains("rs/coretests/tests/a.rs"));
    assert_eq!(r.after_edit("kt/src/main/kotlin/Strings.kt", "fun x() = 1"), set(&["kt/src/test/kotlin/ATest.kt"]));
    assert_eq!(r.after_edit("kt/src/main/kotlin/Pair.kt", "class X"), set(&["kt/src/test/kotlin/ATest.kt"]));
    assert!(r.after_edit("zig/lib/std/mem.zig", "pub const b = 1;").contains("zig/test/a.zig"));
    assert_eq!(r.after_edit("ex/lib/elixir/lib/string.ex", "defmodule X do\nend"), set(&["ex/lib/logger/test/logger_test.exs"]));
}
