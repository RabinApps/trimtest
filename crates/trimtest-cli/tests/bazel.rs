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
    select_after(d.path(), files, &|root| {
        let old = std::fs::read_to_string(root.join(changed)).unwrap();
        std::fs::write(root.join(changed), old + edit).unwrap();
    })
}

/// Commit `files` in `d`, change them, and give (adapter, full run?, selected tests).
fn select_after(d: &Path, files: &[(&str, &str)], change: &dyn Fn(&Path)) -> Vec<(String, bool, Vec<String>)> {
    for (p, c) in files {
        let p = d.join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, c).unwrap();
    }
    git(d, &["init", "-q"]);
    git(d, &["add", "-A"]);
    git(d, &["commit", "-qm", "x"]);
    change(d);
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(["select", "--base", "HEAD", "--json"]).output().unwrap();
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

/// Go tests read files that their code does not name. That a Bazel rule names one too takes nothing from them.
#[test]
fn data_that_a_bazel_test_reaches_still_selects_the_tests_around_it() {
    let files = [
        ("WORKSPACE", ""),
        ("go.mod", "module x\n"),
        ("p/BUILD", "sh_test(name = \"s\", srcs = [\"s.sh\"], data = [\"golden/a.json\"])\n"),
        ("p/s.sh", ""),
        ("p/p_test.go", "package p\n\nimport \"testing\"\n\nfunc TestP(t *testing.T) { load() }\n"),
        ("p/golden/a.json", "{}\n"),
        ("q/q_test.go", "package q\n\nimport \"testing\"\n\nfunc TestQ(t *testing.T) {}\n"),
    ];
    let found = select(&files, "p/golden/a.json", "\n");
    assert_eq!(of(&found, "bazel"), (false, vec!["p/s.sh".to_string()]), "{found:?}");
    assert_eq!(of(&found, "go"), (false, vec!["p/p_test.go".to_string()]), "{found:?}");
}

#[test]
fn a_build_file_that_is_gone_runs_everything() {
    let d = tempfile::tempdir().unwrap();
    let found = select_after(d.path(), REPO, &|root| std::fs::remove_file(root.join("b/BUILD")).unwrap());
    assert!(of(&found, "bazel").0, "{found:?}");
}

#[test]
fn a_renamed_header_that_a_glob_takes_selects_its_users() {
    let mut files = REPO.to_vec();
    files.push(("g/BUILD", "cc_test(name = \"g_test\", srcs = [\"g_test.cc\"] + glob([\"*.h\"]))\n"));
    files.push(("g/g_test.cc", "int t;\n"));
    files.push(("g/x.h", "int x;\n"));
    let d = tempfile::tempdir().unwrap();
    let found = select_after(d.path(), &files, &|root| std::fs::remove_file(root.join("g/x.h")).unwrap());
    assert_eq!(of(&found, "bazel"), (false, vec!["g/g_test.cc".to_string()]), "{found:?}");
}

#[test]
fn a_workspace_that_bazel_ignores_is_a_project_of_its_own() {
    let files = [
        ("WORKSPACE", ""),
        (".bazelignore", "examples/one\n"),
        ("BUILD", "sh_test(name = \"a\", srcs = [\"a.sh\"])\n"),
        ("a.sh", ""),
        ("examples/one/WORKSPACE", ""),
        ("examples/one/p/BUILD", "cc_test(name = \"e_test\", srcs = [\"e_test.cc\"], deps = [\"//lib\"])\n"),
        ("examples/one/p/e_test.cc", "int main() {}\n"),
        ("examples/one/lib/BUILD", "cc_library(name = \"lib\", srcs = [\"lib.cc\"])\n"),
        ("examples/one/lib/lib.cc", "int a;\n"),
    ];
    let found = select(&files, "examples/one/lib/lib.cc", "int b;\n");
    assert_eq!(of(&found, "bazel@examples/one"), (false, vec!["examples/one/p/e_test.cc".to_string()]));
    assert_eq!(of(&found, "bazel"), (false, vec![]));
}
