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

/// TensorFlow has a CMake project beside hundreds of `BUILD` files that CMake never reads.
#[test]
fn a_build_file_leaves_a_project_in_another_folder_alone() {
    let more: &[(&str, &str)] = &[
        ("BUILD", ""),
        ("a/defs.bzl", "X = 1\n"),
        ("py/BUILD", ""),
        ("c/CMakeLists.txt", "project(c)\nenable_testing()\nadd_executable(t t_test.c)\nadd_test(NAME t COMMAND t)\n"),
        ("c/t_test.c", "int main(void) { return 0; }\n"),
    ];
    let repo: Vec<_> = REPO.iter().chain(more).copied().collect();
    let full = |repo: &[(&str, &str)], file: &str| {
        let found = select(repo, file, "# x\ny = 1\n");
        (of(&found, "pytest@py").0, of(&found, "ctest@c").0)
    };
    assert_eq!(full(&repo, "a/BUILD"), (false, false));
    assert_eq!(full(&repo, "a/defs.bzl"), (false, false));
    assert_eq!(full(&repo, "py/BUILD"), (true, false), "it lies in that project");
    assert_eq!(full(&repo, "BUILD"), (true, true), "it lies above both");
    // Bazel does not read this one, so it can belong to another tool.
    let ignored: Vec<_> = repo.iter().copied().chain([(".bazelignore", "third\n"), ("third/BUILD", "")]).collect();
    assert_eq!(full(&ignored, "third/BUILD"), (true, true));
    // Nothing says what these are for where Bazel has no tests: Pants and Buck have files with the same name.
    let without: Vec<_> = repo.iter().filter(|(f, _)| *f != "WORKSPACE").copied().collect();
    assert_eq!(full(&without, "a/BUILD"), (true, true));
}

#[test]
fn a_build_file_that_another_project_uses_runs_it_in_full() {
    let cmake = "project(c)\nenable_testing()\nadd_executable(t t_test.c)\nadd_test(NAME t COMMAND t)\n";
    let full = |more: &[(&str, &str)], file: &str| {
        let repo: Vec<_> = REPO.iter().copied().chain([("a/defs.bzl", "X = 1\n"), ("c/t_test.c", "int main(void) { return 0; }\n")]).chain(more.iter().copied()).collect();
        let repo: Vec<_> = repo.into_iter().map(|(f, s)| if f == "a/BUILD" { (f, "load(\":defs.bzl\", \"X\")\n") } else { (f, s) }).collect();
        let found = select(&repo, file, "# x\ny = 1\n");
        (of(&found, "pytest@py").0, of(&found, "ctest@c").0)
    };
    let reads = format!("{cmake}file(STRINGS ../a/defs.bzl SOURCES)\n");
    assert_eq!(full(&[("c/CMakeLists.txt", &reads)], "a/defs.bzl"), (false, true));
    assert_eq!(full(&[("c/CMakeLists.txt", &reads)], "a/BUILD"), (false, false));
    let folder = format!("{cmake}file(COPY ../a DESTINATION x)\n");
    assert_eq!(full(&[("c/CMakeLists.txt", &folder)], "a/BUILD"), (false, true));
    let plain = ("c/CMakeLists.txt", cmake);
    assert_eq!(full(&[plain, ("py/build.py", "import subprocess\nsubprocess.check_call(['bazel', 'build', '//a'])\n")], "a/BUILD"), (true, false));
    // A script that nobody runs says nothing about the tests.
    let script = ("c/tools/gen.sh", "#!/bin/sh\nbazel build //a\n");
    assert_eq!(full(&[plain, script], "a/BUILD"), (false, false));
    let runs = format!("{cmake}execute_process(COMMAND tools/gen.sh)\n");
    assert_eq!(full(&[("c/CMakeLists.txt", &runs), script], "a/BUILD"), (false, true));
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

#[test]
fn an_example_that_uses_the_repository_around_it_follows_both() {
    for declares in [("WORKSPACE", "local_repository(name = \"x\", path = \"../..\")\n"), ("MODULE.bazel", "bazel_dep(name = \"x\")\nlocal_path_override(module_name = \"x\", path = \"../..\")\n")] {
        let workspace = format!("examples/one/{}", declares.0);
        let files = [
            ("WORKSPACE", ""),
            (".bazelignore", "examples/one\nsamples/two\n"),
            ("lib/BUILD", "cc_library(name = \"lib\", srcs = [\"lib.cc\"])\ncc_test(name = \"l_test\", srcs = [\"l_test.cc\"], deps = [\":lib\"])\n"),
            ("lib/lib.cc", "int a;\n"),
            ("lib/l_test.cc", "int main() {}\n"),
            ("a/BUILD", "sh_test(name = \"a\", srcs = [\"a.sh\"])\n"),
            ("a/a.sh", ""),
            (workspace.as_str(), declares.1),
            ("examples/one/p/BUILD", "cc_test(name = \"e_test\", srcs = [\"e_test.cc\"], deps = [\"//own\", \"@x//lib\"])\ncc_test(name = \"f_test\", srcs = [\"f_test.cc\"])\n"),
            ("examples/one/p/e_test.cc", "int main() {}\n"),
            ("examples/one/p/f_test.cc", "int main() {}\n"),
            ("examples/one/own/BUILD", "cc_library(name = \"own\", srcs = [\"own.cc\"])\n"),
            ("examples/one/own/own.cc", "int o;\n"),
            ("samples/two/WORKSPACE", ""),
            ("samples/two/BUILD", "sh_test(name = \"t\", srcs = [\"t.sh\"])\n"),
            ("samples/two/t.sh", ""),
        ];
        let e = "examples/one/p/e_test.cc".to_string();
        let f = "examples/one/p/f_test.cc".to_string();
        let build = "cc_library(name = \"other\")\n";
        let all = |changed: &str, edit: &str| {
            let found = select(&files, changed, edit);
            ["bazel", "bazel@examples/one", "bazel@samples/two"].map(|a| of(&found, a))
        };
        let none = (false, vec![]);
        assert_eq!(all("examples/one/own/own.cc", "int p;\n"), [none.clone(), (false, vec![e.clone()]), none.clone()]);
        assert_eq!(all("lib/lib.cc", "int p;\n"), [(false, vec!["lib/l_test.cc".to_string()]), (false, vec![e.clone()]), none.clone()]);
        // A BUILD file says nothing to a workspace that doesn't use it.
        assert_eq!(all("a/BUILD", "sh_test(name = \"a\", srcs = [\"a.sh\"], size = \"small\")\n"), [(false, vec!["a/a.sh".to_string()]), none.clone(), none.clone()]);
        assert_eq!(all("examples/one/own/BUILD", build), [none.clone(), (false, vec![e.clone()]), none.clone()]);
        assert_eq!(all(&workspace, &format!("{}\n# x\n", declares.1)), [none.clone(), (true, vec![e, f]), none]);
    }
}

#[test]
fn what_an_example_takes_from_the_repository_around_it_runs_it_in_full() {
    let module = "bazel_dep(name = \"x\")\nlocal_path_override(module_name = \"x\", path = \"../..\")\nregister_toolchains(\"@x//own:all\")\n";
    let files = [
        ("MODULE.bazel", "module(name = \"x\")\ne = use_extension(\"//:ext.bzl\", \"e\")\nregister_toolchains(\"//tc:all\")\n"),
        (".bazelignore", "examples/one\n"),
        ("BUILD", ""),
        ("ext.bzl", "load(\":vers.bzl\", \"V\")\ndef e():\n    pass\n"),
        ("vers.bzl", "V = 1\n"),
        ("tc/BUILD", "toolchain(name = \"t\", toolchain = \":i\")\nsh_library(name = \"i\", srcs = [\"tool.sh\"])\n"),
        ("tc/tool.sh", ""),
        ("own/BUILD", "toolchain(name = \"t\", toolchain = \"//cmd\")\n"),
        ("cmd/BUILD", "cc_binary(name = \"cmd\", srcs = [\"main.cc\"])\n"),
        ("cmd/main.cc", "int main() {}\n"),
        ("rules/BUILD", ""),
        ("rules/defs.bzl", "def my_test(name):\n    native.sh_test(name = name, srcs = [name + \".sh\"])\n"),
        ("other/BUILD", "sh_library(name = \"o\", srcs = [\"o.sh\"])\n"),
        ("other/o.sh", ""),
        ("examples/one/MODULE.bazel", module),
        ("examples/one/p/BUILD", "load(\"@x//rules:defs.bzl\", \"my_test\")\nmy_test(name = \"e\")\n"),
        ("examples/one/p/e.sh", ""),
    ];
    for changed in ["MODULE.bazel", "ext.bzl", "vers.bzl", "tc/BUILD", "tc/tool.sh", "cmd/main.cc"] {
        let found = select(&files, changed, "# changed\n");
        assert!(of(&found, "bazel@examples/one").0, "{changed}: {found:?}");
    }
    for changed in ["other/BUILD", "other/o.sh"] {
        assert_eq!(of(&select(&files, changed, "# changed\n"), "bazel@examples/one"), (false, vec![]), "{changed}");
    }
    let d = tempfile::tempdir().unwrap();
    let found = select_after(d.path(), &files, &|d| std::fs::rename(d.join("rules/defs.bzl"), d.join("rules/defs2.bzl")).unwrap());
    assert!(of(&found, "bazel@examples/one").0, "{found:?}");
}

#[test]
fn a_target_that_is_gone_from_its_build_file_selects_who_still_uses_it() {
    let files = [
        ("WORKSPACE", ""),
        ("l/BUILD", "cc_library(name = \"k\", srcs = [\"k.cc\"])\ncc_library(name = \"o\", srcs = [\"o.cc\"])\ncc_test(name = \"l_test\", srcs = [\"l_test.cc\"], deps = [\":o\"])\n"),
        ("l/k.cc", ""),
        ("l/o.cc", ""),
        ("l/l_test.cc", ""),
        ("p/BUILD", "cc_test(name = \"e\", srcs = [\"e.cc\"], deps = [\"//l:k\"])\ncc_test(name = \"n\", srcs = [\"n.cc\"])\n"),
        ("p/e.cc", ""),
        ("p/n.cc", ""),
        ("q/BUILD", "cc_library(name = \"q\", srcs = [\"q.cc\"], deps = [\"//l:k\"])\n"),
        ("q/q.cc", ""),
        ("r/BUILD", "cc_test(name = \"g\", srcs = [\"g.cc\"], deps = [\"//q\"])\n"),
        ("r/g.cc", ""),
    ];
    let without = files[1].1.split_once('\n').unwrap().1.to_string();
    for build in [files[1].1.replace("\"k\"", "\"k2\""), without] {
        let d = tempfile::tempdir().unwrap();
        let found = select_after(d.path(), &files, &|d| std::fs::write(d.join("l/BUILD"), &build).unwrap());
        assert_eq!(of(&found, "bazel"), (false, ["l/l_test.cc", "p/e.cc", "r/g.cc"].map(String::from).to_vec()), "{build}");
    }
}

#[test]
fn a_target_that_is_gone_counts_however_it_was_found() {
    let files = [
        // The directory `l/io` has the name of the target.
        ("WORKSPACE", "register_toolchains(\"//tc:t\")\n"),
        ("l/BUILD", "py_library(name = \"io\", srcs = glob([\"io/*.py\"]))\npy_library(name = \"k\", srcs = [\"k.py\"])\npy_library(name = \"e_gen\", srcs = [\"g.py\"])\npy_library(name = \"o\", srcs = [\"o.py\"])\n"),
        ("l/io/a.py", ""),
        ("l/k.py", ""),
        ("l/g.py", ""),
        ("l/o.py", ""),
        ("d/BUILD", ""),
        ("d/defs.bzl", "def my_test(name):\n    native.py_test(name = name, srcs = [name + \".py\"], deps = [\"//l:k\"])\n\ndef gen_test(name):\n    native.py_test(name = name, srcs = [name + \".py\"], deps = [\"//l:%s_gen\" % name])\n"),
        ("p/BUILD", "py_test(name = \"io_test\", srcs = [\"io_test.py\"], deps = [\"//l:io\"])\n"),
        ("p/io_test.py", ""),
        ("q/BUILD", "load(\"//d:defs.bzl\", \"my_test\")\nmy_test(name = \"m\")\n"),
        ("q/m.py", ""),
        ("r/BUILD", "load(\"//d:defs.bzl\", \"gen_test\")\ngen_test(name = \"e\")\n"),
        ("r/e.py", ""),
        ("s/BUILD", "py_test(name = \"n\", srcs = [\"n.py\"])\n"),
        ("s/n.py", ""),
        ("tc/BUILD", "toolchain(name = \"t\")\n"),
    ];
    let without = |name: &str| files[1].1.lines().filter(|l| !l.contains(&format!("name = \"{name}\""))).map(|l| format!("{l}\n")).collect::<String>();
    for (name, test) in [("io", "p/io_test.py"), ("k", "q/m.py"), ("e_gen", "r/e.py")] {
        for build in [without(name), files[1].1.replace(&format!("name = \"{name}\""), "name = \"other\"")] {
            let d = tempfile::tempdir().unwrap();
            let (full, tests) = of(&select_after(d.path(), &files, &|d| std::fs::write(d.join("l/BUILD"), &build).unwrap()), "bazel");
            assert!(!full && tests.contains(&test.to_string()) && !tests.contains(&"s/n.py".to_string()), "{tests:?}\n{build}");
        }
    }
    let d = tempfile::tempdir().unwrap();
    let found = select_after(d.path(), &files, &|d| std::fs::write(d.join("tc/BUILD"), "toolchain(name = \"t2\")\n").unwrap());
    assert!(of(&found, "bazel").0, "{found:?}");
}

/// The script of an `sh_test` needs the folder that Bazel makes for it. Other scripts are still run by their shell.
#[test]
fn a_script_that_bazel_runs_is_not_run_by_its_shell_too() {
    let mut files = vec![
        ("WORKSPACE", ""),
        ("tests/BUILD", "sh_test(name = \"a_test\", srcs = [\"a_test.sh\"], data = [\"//lib:x.sh\"])\n"),
        ("tests/a_test.sh", "#!/bin/bash\n. lib/x.sh\n"),
        ("lib/BUILD", "exports_files([\"x.sh\"])\n"),
        ("lib/x.sh", "x=1\n"),
    ];
    let found = select(&files, "lib/x.sh", "x=2\n");
    assert_eq!(of(&found, "bazel"), (false, vec!["tests/a_test.sh".to_string()]), "{found:?}");
    assert!(found.iter().all(|(n, ..)| n != "shell"), "{found:?}");

    files.push(("tests/b_test.sh", "#!/bin/bash\n. lib/x.sh\n"));
    let found = select(&files, "lib/x.sh", "x=2\n");
    assert_eq!(of(&found, "bazel"), (false, vec!["tests/a_test.sh".to_string()]), "{found:?}");
    assert_eq!(of(&found, "shell"), (false, vec!["tests/b_test.sh".to_string()]), "{found:?}");
}

/// `shellcheck_test` and its like read a script without running it.
#[test]
fn a_script_that_bazel_only_checks_is_still_run_by_its_shell() {
    let sources = [
        "shellcheck_test(name = \"lint\", data = [\"a_test.sh\"])\n",
        "shellcheck_test(name = \"lint\", srcs = glob([\"*.sh\"]))\n",
        "shellcheck_test(name = \"lint\", srcs = [\"a_test.sh\"])\nsh_test(name = \"a_test\", srcs = [\"a_test.sh\"], tags = [\"manual\"])\n",
        "sh_test(name = \"other\", srcs = [\"@far//:run.sh\"], data = [\"a_test.sh\"])\n",
    ];
    for build in sources {
        let files = [("WORKSPACE", ""), ("tests/BUILD", build), ("tests/a_test.sh", "#!/bin/bash\n. lib/x.sh\n"), ("lib/x.sh", "x=1\n")];
        let found = select(&files, "lib/x.sh", "x=2\n");
        assert_eq!(of(&found, "shell"), (false, vec!["tests/a_test.sh".to_string()]), "{build}: {found:?}");
    }
}
