//! .NET (xUnit via `dotnet test`) and Elixir (ExUnit via `mix test`).
//!
//! Selection tests run everywhere. The real-tool tests skip themselves when the tool is missing: `dotnet` on PATH (or
//! `TRIMTEST_DOTNET_BIN=/path/to/dotnet-dir`; restores xunit from nuget.org), `mix` on PATH (or
//! `TRIMTEST_MIX_BIN=/path/to/elixir/bin`; Erlang/OTP must be installed).
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn path_env() -> std::ffi::OsString {
    let mut dirs: Vec<std::path::PathBuf> = ["TRIMTEST_DOTNET_BIN", "TRIMTEST_MIX_BIN"].iter().filter_map(std::env::var_os).map(std::path::PathBuf::from).collect();
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(dirs).unwrap()
}

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false)
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
        .env("PATH", path_env())
        .env("DOTNET_NOLOGO", "1")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        // A machine with only a newer runtime than the net8.0 test projects target still runs them.
        .env("DOTNET_ROLL_FORWARD", "Major")
        .env("CI", "true")
        .arg("--root")
        .arg(d)
        .args(args)
        .output()
        .unwrap()
}

fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let o = tm(d.path(), &["record"]);
    assert!(o.status.success(), "record failed: {}", String::from_utf8_lossy(&o.stderr));
    d
}

fn selected(d: &Path) -> BTreeSet<String> {
    let o = tm(d, &["select", "--paths"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const LIB_CSPROJ: &str = "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n";
const TEST_CSPROJ: &str = "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup><TargetFramework>net8.0</TargetFramework><IsPackable>false</IsPackable></PropertyGroup>\n  <ItemGroup>\n    <PackageReference Include=\"Microsoft.NET.Test.Sdk\" Version=\"17.8.0\" />\n    <PackageReference Include=\"xunit\" Version=\"2.6.2\" />\n    <PackageReference Include=\"xunit.runner.visualstudio\" Version=\"2.5.4\" />\n    <ProjectReference Include=\"..\\src\\Lib\\Lib.csproj\" />\n  </ItemGroup>\n</Project>\n";

fn dotnet_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("App.sln", "Microsoft Visual Studio Solution File, Format Version 12.00\nProject(\"{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}\") = \"Lib\", \"src\\Lib\\Lib.csproj\", \"{11111111-1111-1111-1111-111111111111}\"\nEndProject\nProject(\"{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}\") = \"Lib.Tests\", \"tests\\Lib.Tests.csproj\", \"{22222222-2222-2222-2222-222222222222}\"\nEndProject\n"),
        ("src/Lib/Lib.csproj", LIB_CSPROJ),
        ("src/Lib/Calc.cs", "namespace Lib;\npublic static class Calc { public static int Add(int a, int b) => a + b; }\n"),
        ("src/Lib/Strings.cs", "namespace Lib.Text;\npublic static class Strings { public static string Up(string s) => s.ToUpperInvariant(); }\n"),
        ("src/Lib/Lonely.cs", "namespace Lib.Lonely;\npublic class Lonely { }\n"),
        ("tests/Lib.Tests.csproj", TEST_CSPROJ),
        ("tests/CalcTests.cs", "using Xunit;\nusing Lib;\nnamespace Lib.Tests;\npublic class CalcTests { [Fact] public void Adds() => Assert.Equal(3, Calc.Add(1, 2)); }\n"),
        ("tests/StringTests.cs", "using Xunit;\nnamespace Lib.Tests;\npublic class StringTests { [Fact] public void Up() => Assert.Equal(\"A\", Lib.Text.Strings.Up(\"a\")); }\n"),
    ]
}

#[test]
fn dotnet_static_selection() {
    let d = repo(&dotnet_files());
    let p = d.path();
    assert_eq!(selected(p), set(&[]));
    // Referenced project: every test project that references it is selected (project edge), not just name matches.
    write(p, "src/Lib/Lonely.cs", "namespace Lib.Lonely;\npublic class Lonely { public int X => 1; }\n");
    assert_eq!(selected(p), set(&["tests/CalcTests.cs", "tests/StringTests.cs"]));
    write(p, "src/Lib/Lonely.cs", "namespace Lib.Lonely;\npublic class Lonely { }\n");
    assert_eq!(selected(p), set(&[]));
    // Comment and layout only.
    write(p, "src/Lib/Calc.cs", "// note\nnamespace Lib;\npublic static class Calc {\n  public static int Add(int a, int b) => a + b;\n}\n");
    assert_eq!(selected(p), set(&[]));
    // A test file edit selects itself only.
    write(p, "tests/CalcTests.cs", "using Xunit;\nusing Lib;\nnamespace Lib.Tests;\npublic class CalcTests { [Fact] public void Adds() => Assert.Equal(4, Calc.Add(2, 2)); }\n");
    assert_eq!(selected(p), set(&["tests/CalcTests.cs"]));
    // Build output is not tracked.
    write(p, "src/Lib/obj/Debug/net8.0/Lib.AssemblyInfo.cs", "// generated\n");
    write(p, "tests/CalcTests.cs", dotnet_files()[6].1);
    assert_eq!(selected(p), set(&[]));
    // A project file edit is a full-run trigger.
    write(p, "src/Lib/Lib.csproj", &LIB_CSPROJ.replace("net8.0", "net9.0"));
    assert_eq!(selected(p), set(&["tests/CalcTests.cs", "tests/StringTests.cs"]));
}

#[test]
fn dotnet_run_commands_filter_by_class() {
    let d = repo(&dotnet_files());
    write(d.path(), "src/Lib/Strings.cs", "namespace Lib.Text;\npublic static class Strings { public static string Up(string s) => s.ToUpper(); }\n");
    let o = tm(d.path(), &["run", "--dry-run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(text.contains("dotnet test") && text.contains("FullyQualifiedName~Lib.Tests.StringTests"), "{text}");
}

const EX_FILES: &[(&str, &str)] = &[
    ("mix.exs", "defmodule Demo.MixProject do\n  use Mix.Project\n  def project, do: [app: :demo, version: \"0.1.0\", elixir: \"~> 1.14\", deps: []]\n  def application, do: [extra_applications: [:logger]]\nend\n"),
    ("lib/demo.ex", "defmodule Demo do\n  def add(a, b), do: a + b\nend\n"),
    ("lib/demo/text.ex", "defmodule Demo.Text do\n  def up(s), do: String.upcase(s)\nend\n"),
    ("lib/demo/lonely.ex", "defmodule Demo.Lonely do\n  def x, do: 1\nend\n"),
    ("test/test_helper.exs", "ExUnit.start()\n"),
    ("test/demo_test.exs", "defmodule DemoTest do\n  use ExUnit.Case\n  test \"add\", do: assert Demo.add(1, 2) == 3\nend\n"),
    ("test/text_test.exs", "defmodule TextTest do\n  use ExUnit.Case\n  alias Demo.Text\n  test \"up\", do: assert Text.up(\"a\") == \"A\"\nend\n"),
];

#[test]
fn elixir_static_selection() {
    let d = repo(EX_FILES);
    let p = d.path();
    assert_eq!(selected(p), set(&[]));
    write(p, "lib/demo/text.ex", "defmodule Demo.Text do\n  def up(s), do: String.upcase(s) <> \"\"\nend\n");
    assert_eq!(selected(p), set(&["test/text_test.exs"]));
    write(p, "lib/demo/text.ex", EX_FILES[2].1);
    write(p, "lib/demo/lonely.ex", "# only a comment changed\ndefmodule Demo.Lonely do\n  def x, do: 1\nend\n");
    assert_eq!(selected(p), set(&[]));
    write(p, "lib/demo.ex", "defmodule Demo do\n  def add(a, b), do: b + a\nend\n");
    assert_eq!(selected(p), set(&["test/demo_test.exs"]));
    write(p, "lib/demo.ex", EX_FILES[1].1);
    // deps/ and _build/ are not tracked.
    write(p, "deps/jason/lib/jason.ex", "defmodule Jason do\nend\n");
    assert_eq!(selected(p), set(&[]));
    // mix.lock / mix.exs / test_helper are full-run triggers.
    write(p, "mix.lock", "%{}\n");
    assert_eq!(selected(p), set(&["test/demo_test.exs", "test/text_test.exs"]));
}

#[test]
fn elixir_umbrella_runs_each_test_from_its_app() {
    let d = repo(&[
        ("mix.exs", "defmodule U.MixProject do\n  use Mix.Project\n  def project, do: [apps_path: \"apps\"]\nend\n"),
        ("apps/core/mix.exs", "defmodule Core.MixProject do\n  use Mix.Project\n  def project, do: [app: :core, version: \"0.1.0\"]\nend\n"),
        ("apps/core/lib/core.ex", "defmodule Core do\n  def one, do: 1\nend\n"),
        ("apps/core/test/core_test.exs", "defmodule CoreTest do\n  use ExUnit.Case\n  test \"one\", do: assert Core.one() == 1\nend\n"),
        ("apps/web/mix.exs", "defmodule Web.MixProject do\n  use Mix.Project\n  def project, do: [app: :web, version: \"0.1.0\", deps: [{:core, in_umbrella: true}]]\nend\n"),
        ("apps/web/lib/web.ex", "defmodule Web do\n  def two, do: Core.one() + 1\nend\n"),
        ("apps/web/test/web_test.exs", "defmodule WebTest do\n  use ExUnit.Case\n  test \"two\", do: assert Web.two() == 2\nend\n"),
    ]);
    let p = d.path();
    write(p, "apps/core/lib/core.ex", "defmodule Core do\n  def one, do: 1 + 0\nend\n");
    assert_eq!(selected(p), set(&["apps/core/test/core_test.exs", "apps/web/test/web_test.exs"]), "an umbrella child's dependents are selected across apps");
    let o = tm(p, &["run", "--dry-run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(text.contains("mix test"), "{text}");
}

/// Real `dotnet test`: restores xunit from nuget.org, so it needs network.
#[test]
fn dotnet_real_tool_runs_only_the_selected_class() {
    if !have("dotnet") {
        common::skip_or_fail("dotnet", "dotnet not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for (rel, body) in dotnet_files() {
        write(p, rel, body);
    }
    // Build output changes with every build; it is not source (and obj/*.props would read as a full-run trigger).
    write(p, "trimtest.toml", "ignore = [\"**/bin/**\", \"**/obj/**\"]\n");
    let o = tm(p, &["record", "--run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "full green run must record:\n{text}");
    // Editing one test class runs that class alone, through the real `dotnet test --filter`.
    write(
        p,
        "tests/StringTests.cs",
        "using Xunit;\nnamespace Lib.Tests;\npublic class StringTests { [Fact] public void Up() => Assert.Equal(\"A\", Lib.Text.Strings.Up(\"a\")); public int Spare => 1; }\n",
    );
    let o = tm(p, &["run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{text}");
    assert!(text.contains("Passed!") && text.contains("Total:     1"), "exactly one test must have run:\n{text}");
    write(p, "tests/StringTests.cs", dotnet_files()[7].1);
    write(p, "src/Lib/Calc.cs", "namespace Lib;\npublic static class Calc { public static int Add(int a, int b) => b + a; }\n");
    let o = tm(p, &["run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{text}");
    // A breaking change makes the selected test fail with the real runner.
    write(p, "src/Lib/Calc.cs", "namespace Lib;\npublic static class Calc { public static int Add(int a, int b) => a - b; }\n");
    let o = tm(p, &["run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "the selected test must fail the run:\n{text}");
}

/// Real `mix test`: no dependencies, so no network.
#[test]
fn mix_real_tool_runs_only_the_selected_test() {
    if !have("mix") {
        common::skip_or_fail("mix", "mix not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for (rel, body) in EX_FILES {
        write(p, rel, body);
    }
    let o = tm(p, &["record", "--run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "full green run must record:\n{text}");
    write(p, "lib/demo/text.ex", "defmodule Demo.Text do\n  def up(s), do: String.upcase(s) |> String.trim()\nend\n");
    let o = tm(p, &["run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{text}");
    assert!(text.contains("test/text_test.exs") && !text.contains("test/demo_test.exs"), "{text}");
    write(p, "lib/demo/text.ex", "defmodule Demo.Text do\n  def up(s), do: String.downcase(s)\nend\n");
    assert_eq!(tm(p, &["run"]).status.code(), Some(1), "the selected test must fail the run");
}

/// Real `dotnet test` with the coverlet collector: restores coverlet.collector from nuget.org, so it needs network.
#[test]
fn dotnet_recorded_coverage_drops_namespaces_the_test_never_ran() {
    if !have("dotnet") {
        common::skip_or_fail("dotnet", "dotnet not available (set TRIMTEST_DOTNET_BIN)");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let csproj = TEST_CSPROJ.replace("    <ProjectReference", "    <PackageReference Include=\"coverlet.collector\" Version=\"6.0.0\" />\n    <ProjectReference");
    for (rel, body) in dotnet_files() {
        write(p, rel, if rel == "tests/Lib.Tests.csproj" { &csproj } else { body });
    }
    // `Lib.Text` is imported but never called: the static graph keeps Strings.cs, the measurement does not.
    write(p, "tests/CalcTests.cs", "using Xunit;\nusing Lib;\nusing Lib.Text;\nnamespace Lib.Tests;\npublic class CalcTests { [Fact] public void Adds() => Assert.Equal(3, Calc.Add(1, 2)); }\n");
    write(p, "trimtest.toml", "ignore = [\"**/bin/**\", \"**/obj/**\"]\n");
    let o = tm(p, &["record"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = tm(p, &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    if text.contains("NU1301") || text.contains("Unable to load the service index") {
        common::skip_or_fail("dotnet", "nuget.org is not reachable, so coverlet.collector cannot be restored");
        return;
    }
    assert!(o.status.success(), "{text}");
    write(p, "src/Lib/Strings.cs", "namespace Lib.Text;\npublic static class Strings { public static string Up(string s) => s.ToUpper(); }\n");
    assert!(!selected(p).contains("tests/CalcTests.cs"), "Strings.cs ran nowhere in CalcTests: {text}");
    write(p, "src/Lib/Calc.cs", "namespace Lib;\npublic static class Calc { public static int Add(int a, int b) => b + a; }\n");
    assert!(selected(p).contains("tests/CalcTests.cs"), "Calc.cs ran");
}
