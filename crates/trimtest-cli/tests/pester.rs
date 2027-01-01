//! Pester tests, selected from git and run with the real Pester when `pwsh` has it (`TRIMTEST_REQUIRE_TOOLS=pester` fails
//! without it).
mod common;
use std::path::Path;
use std::process::{Command, Output};

const REPO: &[(&str, &str)] = &[
    ("src/My.psm1", "Get-ChildItem \"$PSScriptRoot/Public/*.ps1\" | ForEach-Object { . $_.FullName }\nExport-ModuleMember -Function *\n"),
    ("src/Public/Get-One.ps1", "function Get-One { 1 }\n"),
    ("lib/Lib.ps1", "function Get-Lib { (Get-Content (Join-Path $PSScriptRoot 'data.json') -Raw | ConvertFrom-Json).a }\n"),
    ("lib/data.json", "{\"a\": 1}\n"),
    // Written so that every version of Pester runs them.
    ("tests/My.Tests.ps1", "Describe 'My' {\n  It 'is one' {\n    Import-Module (Join-Path (Split-Path $PSScriptRoot) 'src/My.psm1') -Force\n    if ((Get-One) -ne 1) { throw 'not one' }\n  }\n}\n"),
    ("tests/It's [a] lib.Tests.ps1", "Describe 'Lib' {\n  It 'reads' {\n    . \"$PSScriptRoot/../lib/Lib.ps1\"\n    if ((Get-Lib) -ne 1) { throw 'not one' }\n  }\n}\n"),
    ("web/pyproject.toml", "[project]\nname = \"p\"\n"),
    ("web/tests/test_p.py", "def test_p():\n    pass\n"),
    ("web/tests/p.yaml", "a: 1\n"),
    // Looks at every file there is.
    ("tests/All.Tests.ps1", "Describe 'All' {\n  It 'looks' { Get-ChildItem \"$PSScriptRoot/..\" -Recurse | Out-Null }\n}\n"),
    ("Dockerfile", "FROM x\n"),
];

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// The repository with one file changed.
fn changed(file: &str, text: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in REPO {
        let p = d.path().join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, c).unwrap();
    }
    git(d.path(), &["init", "-q"]);
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "x"]);
    std::fs::create_dir_all(d.path().join(file).parent().unwrap()).unwrap();
    std::fs::write(d.path().join(file), text).unwrap();
    d
}

fn trimtest(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).args(["--base", "HEAD"]).output().unwrap()
}

/// (full run?, selected tests) of an adapter.
fn select(file: &str, text: &str, adapter: &str) -> (bool, Vec<String>) {
    let d = changed(file, text);
    let o = trimtest(d.path(), &["select", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&o.stderr)));
    let a = v["adapters"].as_array().unwrap().iter().find(|a| a["adapter"] == adapter).unwrap_or_else(|| panic!("no {adapter}: {v}"));
    (!a["full"].is_null(), a["selected"].as_array().unwrap().iter().map(|t| t["test"].as_str().unwrap().to_string()).collect())
}

#[test]
fn a_test_follows_the_scripts_and_data_it_names() {
    for file in ["src/My.psm1", "src/Public/Get-One.ps1"] {
        assert_eq!(select(file, "# x\n", "pester"), (false, vec!["tests/All.Tests.ps1".to_string(), "tests/My.Tests.ps1".to_string()]), "{file}");
    }
    for file in ["lib/Lib.ps1", "lib/data.json"] {
        assert_eq!(select(file, "# x\n", "pester"), (false, vec!["tests/All.Tests.ps1".to_string(), "tests/It's [a] lib.Tests.ps1".to_string()]), "{file}");
    }
}

#[test]
fn the_other_projects_keep_their_full_runs() {
    assert!(select("Dockerfile", "FROM y\n", "pester").0);
    assert!(select("Dockerfile", "FROM y\n", "pytest@web").0);
}

#[test]
fn a_test_that_reads_everything_leaves_the_other_projects_their_data() {
    assert_eq!(select("web/tests/p.yaml", "a: 2\n", "pytest@web"), (false, vec!["web/tests/test_p.py".to_string()]));
    assert_eq!(select("web/tests/p.yaml", "a: 2\n", "pester"), (false, vec!["tests/All.Tests.ps1".to_string()]));
}

#[test]
fn a_script_that_no_test_reaches_is_reported() {
    let d = changed("tools/deploy.ps1", "'deploy'\n");
    std::fs::remove_file(d.path().join("tests/All.Tests.ps1")).unwrap();
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "y"]);
    for (file, unobserved) in [("tools/deploy.ps1", true), ("lib/Lib.ps1", false)] {
        std::fs::write(d.path().join(file), "'other'\n").unwrap();
        let v: serde_json::Value = serde_json::from_slice(&trimtest(d.path(), &["select", "--json"]).stdout).unwrap();
        assert_eq!(v["unobserved"].as_array().unwrap().iter().any(|f| f == file), unobserved, "{file}: {v}");
    }
}

#[test]
fn the_real_pester_passes_and_fails() {
    let has = Command::new("pwsh").args(["-NoProfile", "-Command", "if (-not (Get-Module -ListAvailable Pester)) { exit 1 }"]).output().is_ok_and(|o| o.status.success());
    if !has {
        return common::skip_or_fail("pester", "`pwsh` with Pester is not installed");
    }
    for (file, text, ok) in [
        ("lib/data.json", "{\"a\": 1, \"b\": 2}\n", true),
        ("lib/data.json", "{\"a\": 2}\n", false),
        ("src/Public/Get-One.ps1", "function Get-One { 2 }\n", false),
        // Not even loaded: version 5 reports no failed test for this.
        ("tests/My.Tests.ps1", "throw 'no'\nDescribe 'My' { }\n", false),
    ] {
        let o = trimtest(changed(file, text).path(), &["run"]);
        assert_eq!(o.status.success(), ok, "{file}: {text}\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    }
}
