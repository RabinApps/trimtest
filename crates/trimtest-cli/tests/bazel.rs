//! Bazel test rules beside the projects of other runners, selected from git without a recording.
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// Commit `files`, append `edit` to `changed`, and give (adapter, full run?, selected tests).
fn select(files: &[(&str, &str)], changed: &str, edit: &str) -> Vec<(String, bool, Vec<String>)> {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        let p = d.path().join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, c).unwrap();
    }
    git(d.path(), &["init", "-q"]);
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-qm", "x"]);
    let old = std::fs::read_to_string(d.path().join(changed)).unwrap();
    std::fs::write(d.path().join(changed), old + edit).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["select", "--base", "HEAD", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&o.stderr)));
    let text = |x: &serde_json::Value| x.as_str().unwrap().to_string();
    let adapters = v["adapters"].as_array().unwrap().iter();
    adapters.map(|a| (text(&a["adapter"]), !a["full"].is_null(), a["selected"].as_array().unwrap().iter().map(|t| text(&t["test"])).collect())).collect()
}

const REPO: &[(&str, &str)] = &[
    ("WORKSPACE", ""),
    ("Dockerfile", "FROM x\n"),
    ("a/BUILD", "cc_library(name = \"a\", srcs = [\"a.cc\"])\ncc_test(name = \"a_test\", srcs = [\"a_test.cc\"], deps = [\":a\"])\n"),
    ("a/a.cc", "int a;\n"),
    ("a/a_test.cc", "int t;\n"),
    ("b/BUILD", "cc_test(name = \"b_test\", srcs = [\"b_test.cc\"])\n"),
    ("b/b_test.cc", "int t;\n"),
    ("py/pyproject.toml", "[project]\nname = \"p\"\n"),
    ("py/tests/test_p.py", "def test_p():\n    pass\n"),
];

fn of(found: &[(String, bool, Vec<String>)], adapter: &str) -> (bool, Vec<String>) {
    let (_, full, tests) = found.iter().find(|(n, ..)| n == adapter).unwrap_or_else(|| panic!("no {adapter}: {found:?}"));
    (*full, tests.clone())
}

#[test]
fn a_build_file_selects_what_it_reaches_instead_of_everything() {
    for (file, edit) in [("a/a.cc", "int b;\n"), ("a/BUILD", "filegroup(name = \"more\")\n")] {
        let found = select(REPO, file, edit);
        assert_eq!(of(&found, "bazel"), (false, vec!["a/a_test.cc".to_string()]), "{file}");
    }
    assert!(of(&select(REPO, "WORKSPACE", "workspace(name = \"x\")\n"), "bazel").0);
}

#[test]
fn a_workspace_at_the_top_leaves_the_other_projects_their_full_runs() {
    let found = select(REPO, "Dockerfile", "RUN y\n");
    assert!(of(&found, "bazel").0, "{found:?}");
    assert!(of(&found, "pytest@py").0, "{found:?}");
}
