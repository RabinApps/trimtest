//! Soundness of the static tier around unobserved changes and process-spawning tests.
//! A test that starts a process can run any project file, so a static selection must not miss it
//! just because no import links them. And a changed file no test reaches is reported as unobserved;
//! under the default `warn` only the listing happens, while `on_unobserved = "full"` runs everything.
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

/// `select --json` value after the edits were applied.
fn select_json(d: &TempDir) -> serde_json::Value {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--json"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Paths of the selected tests across all adapters.
fn selected(v: &serde_json::Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for a in v["adapters"].as_array().into_iter().flatten() {
        for t in a["selected"].as_array().into_iter().flatten() {
            if let Some(s) = t["test"].as_str() {
                out.insert(s.to_string());
            }
        }
    }
    out
}

fn unobserved(v: &serde_json::Value) -> BTreeSet<String> {
    v["unobserved"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn python_test_that_spawns_a_script_is_selected_when_the_script_changes() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("scripts/tool.py", "print('v1')\n"),
        // Runs the script in a child process: no import links the test to the script.
        ("tests/test_cli.py", "import subprocess, sys\n\ndef test_cli():\n    subprocess.run([sys.executable, 'scripts/tool.py'], check=True)\n"),
        ("tests/test_plain.py", "def test_plain():\n    assert True\n"),
    ]);
    write(d.path(), "scripts/tool.py", "print('v2')\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("tests/test_cli.py"), "spawning test must run when the script it starts changes: {v}");
}

#[test]
fn go_test_that_execs_a_command_is_selected_when_the_command_source_changes() {
    let d = repo(&[
        ("go.mod", "module example.com/x\n\ngo 1.22\n"),
        ("cmd/tool/main.go", "package main\n\nfunc main() {}\n"),
        // Builds and runs the tool in a child process: the import graph has no edge to cmd/tool.
        ("app/app_test.go", "package app\n\nimport (\n\t\"os/exec\"\n\t\"testing\"\n)\n\nfunc TestApp(t *testing.T) {\n\texec.Command(\"go\", \"run\", \"example.com/x/cmd/tool\").Run()\n}\n"),
        ("solo/solo_test.go", "package solo\n\nimport \"testing\"\n\nfunc TestS(t *testing.T) {}\n"),
    ]);
    write(d.path(), "cmd/tool/main.go", "package main\n\nfunc main() { println(\"v2\") }\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("app/app_test.go"), "spawning test must run when the command it execs changes: {v}");
}

/// Recorded with coverage: only a test that ran code which starts a process depends on every file.
#[test]
fn go_recording_ignores_processes_that_only_code_that_did_not_run_would_start() {
    if !std::process::Command::new("go").arg("version").output().is_ok_and(|o| o.status.success()) {
        return;
    }
    let d = repo(&[
        ("go.mod", "module example.com/x\n\ngo 1.21\n"),
        ("cmd/tool/main.go", "package main\n\nfunc main() {}\n"),
        // Loaded by every test of `app`; only `Convert` starts a process.
        ("conv/conv.go", "package conv\n\nimport \"os/exec\"\n\nvar Name = \"conv\"\n\nfunc Convert() error {\n\treturn exec.Command(\"go\", \"version\").Run()\n}\n"),
        ("app/app.go", "package app\n\nimport (\n\t\"example.com/x/conv\"\n\t\"example.com/x/other\"\n)\n\nvar one = other.One()\n\nfunc Name() string {\n\treturn conv.Name\n}\n\nfunc Run() error {\n\treturn conv.Convert()\n}\n"),
        ("app/plain_test.go", "package app\n\nimport \"testing\"\n\nfunc TestPlain(t *testing.T) {\n\tif Name() != \"conv\" {\n\t\tt.Fatal()\n\t}\n}\n"),
        ("app/calls_test.go", "package app\n\nimport \"testing\"\n\nfunc TestCalls(t *testing.T) {\n\tif err := Run(); err != nil {\n\t\tt.Fatal(err)\n\t}\n}\n"),
        ("app/starts_test.go", "package app\n\nimport (\n\t\"os/exec\"\n\t\"testing\"\n)\n\nfunc TestStarts(t *testing.T) {\n\texec.Command(\"go\", \"version\").Run()\n}\n"),
        // `app` uses the package, but Go never compiles its test file into the tests of `app`. The helper runs outside any test function.
        ("other/other.go", "package other\n\nfunc One() int {\n\treturn 1\n}\n"),
        (
            "other/other_test.go",
            "package other\n\nimport (\n\t\"os/exec\"\n\t\"testing\"\n)\n\nfunc start() {\n\texec.Command(\"go\", \"version\").Run()\n}\n\nfunc TestOther(t *testing.T) {\n\tstart()\n}\n",
        ),
    ]);
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    write(d.path(), "cmd/tool/main.go", "package main\n\nfunc main() { println(\"v2\") }\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["app/calls_test.go", "app/starts_test.go", "other/other_test.go"]), "{v}");
}

#[test]
fn unreached_source_is_listed_and_full_mode_runs_everything() {
    let files: &[(&str, &str)] = &[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("pkg/lonely.py", "def f():\n    return 1\n"),
        ("tests/test_a.py", "def test_a():\n    assert True\n"),
        ("tests/test_b.py", "def test_b():\n    assert True\n"),
    ];
    // Default `warn`: the change is listed as unobserved and only the selected tests run.
    let d = repo(files);
    write(d.path(), "pkg/lonely.py", "def f():\n    return 2\n");
    let v = select_json(&d);
    assert_eq!(unobserved(&v), set(&["pkg/lonely.py"]), "{v}");
    assert!(selected(&v).is_empty(), "warn mode selects nothing for an unreached file: {v}");

    // `on_unobserved = "full"`: the same change runs every test.
    let mut full: Vec<(&str, &str)> = files.to_vec();
    full.push(("trimtest.toml", "on_unobserved = \"full\"\n"));
    let d = repo(&full);
    write(d.path(), "pkg/lonely.py", "def f():\n    return 2\n");
    let v = select_json(&d);
    assert_eq!(unobserved(&v), set(&["pkg/lonely.py"]), "{v}");
    assert_eq!(selected(&v), set(&["tests/test_a.py", "tests/test_b.py"]), "full mode must run everything: {v}");
}

/// Static tier, no execution record: a spawning test depends on every other project file, not only the ones
/// it imports. `pkg/lonely.py` is imported by nothing, so before the static edge the change was unobserved and
/// the spawning test was not selected.
#[test]
fn python_spawning_test_is_selected_for_an_unimported_project_file() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("scripts/tool.py", "print('v1')\n"),
        ("pkg/lonely.py", "def f():\n    return 1\n"),
        ("tests/test_cli.py", "import subprocess, sys\n\ndef test_cli():\n    subprocess.run([sys.executable, 'scripts/tool.py'], check=True)\n"),
        ("tests/test_plain.py", "def test_plain():\n    assert True\n"),
    ]);
    write(d.path(), "pkg/lonely.py", "def f():\n    return 2\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("tests/test_cli.py"), "a spawning test depends on every project file, imported or not: {v}");
    assert!(!unobserved(&v).contains("pkg/lonely.py"), "the spawning test reaches the file, so it is not unobserved: {v}");
}

/// Static tier: the spawn sits in a helper that a test imports, and the changed file is the script it starts.
/// The edge is only added for test files, so this checks whether the helper's spawn is traced through the import.
#[test]
fn python_test_using_a_spawning_helper_is_selected_when_the_script_changes() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("scripts/tool.py", "print('v1')\n"),
        ("tests/helpers.py", "import subprocess, sys\n\ndef run_tool():\n    subprocess.run([sys.executable, 'scripts/tool.py'], check=True)\n"),
        ("tests/test_uses_helper.py", "from helpers import run_tool\n\ndef test_uses_helper():\n    run_tool()\n"),
        ("tests/test_plain.py", "def test_plain():\n    assert True\n"),
    ]);
    write(d.path(), "scripts/tool.py", "print('v2')\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("tests/test_uses_helper.py"), "a test that reaches a spawning helper must run when the script it starts changes: {v}");
}

/// A test whose spawn sits in an imported helper, and the script that helper starts.
const HELPER_SPAWN: &[(&str, &str)] = &[
    ("pyproject.toml", "[project]\nname='x'\n"),
    ("scripts/tool.py", "print('v1')\n"),
    ("tests/helpers.py", "import subprocess, sys\n\ndef run_tool():\n    subprocess.run([sys.executable, 'scripts/tool.py'], check=True)\n"),
    ("tests/test_uses_helper.py", "from helpers import run_tool\n\ndef test_uses_helper():\n    run_tool()\n"),
    ("tests/test_plain.py", "def test_plain():\n    assert True\n"),
];

/// Recorded tier: coverage cannot see inside the child process, so a test that spawns through a helper must be
/// recorded as depending on every file. Needs python3 with pytest and coverage; skipped otherwise.
#[test]
fn recorded_python_test_using_a_spawning_helper_is_selected_when_the_script_changes() {
    let ok = trimtest_core::proc::command(&["python3".to_string(), "-c".to_string(), "import pytest, coverage".to_string()], Path::new(".")).output().is_ok_and(|o| o.status.success());
    if !ok {
        common::skip_or_fail("python", "python3 with pytest and coverage not available");
        return;
    }
    let d = repo(HELPER_SPAWN);
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let map: serde_json::Value = serde_json::from_slice(&std::fs::read(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    let files = map["rec"]["pytest"]["tests/test_uses_helper.py"]["files"].to_string();
    assert!(files.contains("scripts/tool.py"), "the recording must be widened to every file: {files}");
    write(d.path(), "scripts/tool.py", "print('v2')\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("tests/test_uses_helper.py"), "{v}");
}

/// A library that can start a process in one function, and only mentions processes elsewhere.
const LIBRARY_SPAWN: &[(&str, &str)] = &[
    ("pyproject.toml", "[project]\nname='x'\n"),
    ("scripts/tool.py", "print('v1')\n"),
    ("lib.py", "def add(a, b):\n    \"\"\"Not a subprocess.\"\"\"\n    return a + b  # nor os.system(this)\n\n\nclass Runner:\n    \"\"\"Works like subprocess.\"\"\"\n\n    def run(self):\n        import subprocess, sys\n\n        subprocess.run([sys.executable, 'scripts/tool.py'], check=True)\n"),
    ("tests/conftest.py", "import pathlib, sys\nsys.path.insert(0, str(pathlib.Path(__file__).parent.parent))\n"),
    ("tests/test_add.py", "from lib import add\n\ndef test_add():\n    assert add(1, 2) == 3\n"),
    ("tests/test_run.py", "from lib import Runner\n\ndef test_run():\n    Runner().run()\n"),
];

/// Recorded tier: only a test that ran code which starts a process depends on every file. Importing a library that
/// could start one, or that mentions processes in comments and docstrings, must not.
#[test]
fn a_recording_is_widened_only_when_the_test_ran_code_that_spawns() {
    let ok = trimtest_core::proc::command(&["python3".to_string(), "-c".to_string(), "import pytest, coverage".to_string()], Path::new(".")).output().is_ok_and(|o| o.status.success());
    if !ok {
        common::skip_or_fail("python", "python3 with pytest and coverage not available");
        return;
    }
    let d = repo(LIBRARY_SPAWN);
    let out = bin().arg("--root").arg(d.path()).args(["record", "--coverage"]).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    write(d.path(), "scripts/tool.py", "print('v2')\n");
    let v = select_json(&d);
    assert_eq!(selected(&v), set(&["tests/test_run.py"]), "{v}");
}

/// A map written before recordings were widened holds a narrow one. It must not rule the spawning test out.
#[test]
fn a_narrow_recording_does_not_exclude_a_test_that_spawns_through_a_helper() {
    let d = repo(HELPER_SPAWN);
    let p = d.path().join(".trimtest/map.json");
    let mut map: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    let fp = map["cache"]["pytest"]["tests/test_uses_helper.py"]["fp"].as_str().unwrap().to_string();
    map["rec"] = serde_json::json!({ "pytest": { "tests/test_uses_helper.py": { "fp": fp, "files": ["tests/helpers.py", "tests/test_uses_helper.py"] } } });
    std::fs::write(&p, map.to_string()).unwrap();
    write(d.path(), "scripts/tool.py", "print('v2')\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("tests/test_uses_helper.py"), "a narrow recording cannot rule out a spawning test: {v}");
}

/// A spawning test depends on every file, which the map records as one broad marker. Naming each file instead would
/// store one edge per (test, file) in every map and every scan, which grows with the project.
#[test]
fn a_spawning_test_records_one_broad_marker_not_an_edge_per_file() {
    let mut files: Vec<(String, String)> = vec![
        ("pyproject.toml".into(), "[project]\nname='x'\n".into()),
        ("tests/test_cli.py".into(), "import subprocess, sys\n\ndef test_cli():\n    subprocess.run([sys.executable, 'scripts/tool.py'], check=True)\n".into()),
        ("scripts/tool.py".into(), "print('v1')\n".into()),
    ];
    for i in 0..40 {
        files.push((format!("pkg/m{i}.py"), format!("def f{i}():\n    return {i}\n")));
    }
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let d = repo(&refs);
    let map: serde_json::Value = serde_json::from_slice(&std::fs::read(d.path().join(".trimtest").join("map.json")).unwrap()).unwrap();
    let mut edges: Option<Vec<String>> = None;
    for files in map["cache"].as_object().into_iter().flat_map(|a| a.values()) {
        if let Some(e) = files.get("tests/test_cli.py") {
            edges = e["edges"].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect());
        }
    }
    let edges = edges.expect("the spawning test has a cache entry");
    assert!(edges.contains(&trimtest_core::adapter::ANY_SPEC.to_string()), "the broad marker is recorded: {edges:?}");
    assert!(edges.len() <= 2, "one marker, not an edge per project file: {} edges", edges.len());
}

/// A recording widened for a test that starts processes keeps no per-function data (`exec` is empty): what a child
/// ran is invisible, so every file counts as run. A changed function in such a file must still select the test; an
/// empty `exec` once read as "this function never ran" (the Libc.swift miss in #106).
#[test]
fn a_widened_recording_selects_the_spawning_test_for_a_changed_function_body() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("scripts/tool.py", "print('v1')\n"),
        ("lib.py", "def peer(uid):\n    return uid == 1\n\n\ndef other():\n    return 2\n"),
        ("tests/helpers.py", "import subprocess, sys\n\ndef run_tool():\n    subprocess.run([sys.executable, 'scripts/tool.py'], check=True)\n"),
        ("tests/test_spawns.py", "from helpers import run_tool\n\ndef test_spawns():\n    run_tool()\n"),
    ]);
    let p = d.path().join(".trimtest/map.json");
    let mut map: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    let fp = map["cache"]["pytest"]["tests/test_spawns.py"]["fp"].as_str().unwrap().to_string();
    let files: Vec<String> = map["snap"].as_object().unwrap().keys().cloned().collect();
    map["rec"] = serde_json::json!({ "pytest": { "tests/test_spawns.py": { "fp": fp, "files": files, "exec": {}, "spawn_checked": true } } });
    std::fs::write(&p, map.to_string()).unwrap();
    write(d.path(), "lib.py", "def peer(uid):\n    return uid != 1\n\n\ndef other():\n    return 2\n");
    let v = select_json(&d);
    assert!(selected(&v).contains("tests/test_spawns.py"), "a child process may run the changed function: {v}");
}
