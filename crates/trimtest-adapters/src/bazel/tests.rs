use super::Bazel;
use std::collections::BTreeSet;
use trimtest_core::{glob, Adapter};

fn load(files: &[(&str, &str)], taken: &dyn Fn(&str) -> bool) -> Vec<Bazel> {
    let d = tempfile::tempdir().unwrap();
    for (rel, text) in files {
        let p = d.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    Bazel::load(d.path(), "", vec!["bazel".into()], taken)
}

fn read(files: &[(&str, &str)]) -> Bazel {
    load(files, &|_| false).into_iter().next().expect("a workspace with tests")
}

/// The tests that a change to `file` can reach.
fn selected<'a>(b: &'a Bazel, file: &str) -> Vec<&'a str> {
    let reaches = |test: &String| {
        let (mut seen, mut todo) = (BTreeSet::new(), vec![test]);
        while let Some(f) = todo.pop() {
            if seen.insert(f) {
                todo.extend(b.edges.get(f).into_iter().flatten());
            }
        }
        seen.iter().any(|f| *f == file)
    };
    b.tests.keys().filter(|t| reaches(t)).map(String::as_str).collect()
}

fn runs_all(b: &Bazel, file: &str) -> bool {
    b.full_run_triggers().iter().any(|g| glob::matches_trigger(g, file))
}

fn command(b: &Bazel, tests: &[&str]) -> String {
    let tests: Vec<String> = tests.iter().map(|t| t.to_string()).collect();
    b.run_commands(&tests, tests.is_empty())[0].argv.join(" ")
}

/// The workspace whose answers were compared with `bazel query 'tests(rdeps(//..., file))'` of Bazel 7.6.1.
const COMPARED: &[(&str, &str)] = &[
    ("WORKSPACE", "workspace(name = \"ws\")\nlocal_repository(name = \"inner\", path = \"nested\")\n"),
    ("nested/WORKSPACE", ""),
    ("nested/src/BUILD", "cc_library(name = \"deep\", srcs = [\"deep.cc\"], hdrs = [\"deep.h\"])\n"),
    ("nested/src/deep.cc", ""),
    ("nested/src/deep.h", ""),
    (
        "base/BUILD",
        "HDRS = [\"a.h\"]\ncc_library(name = \"base\", srcs = [\"a.cc\"], hdrs = HDRS)\nalias(name = \"base_alias\", actual = \":base\")\n\
         filegroup(name = \"data\", srcs = glob([\"*.txt\"], exclude = [\"skip.txt\"]))\nMAIN = [\"//macros:main\"]\n\
         cc_test(name = \"base_test\", srcs = [\"base_test.cc\"], deps = [\":base\"] + MAIN)\n",
    ),
    ("base/a.h", ""),
    ("base/a.cc", ""),
    ("base/one.txt", ""),
    ("base/skip.txt", ""),
    ("base/base_test.cc", ""),
    ("macros/BUILD", "cc_library(name = \"main\", srcs = [\"main.cc\"])\ncc_library(name = \"implicit\", srcs = [\"implicit.cc\"])\ncc_library(name = \"unused\", srcs = [\"unused.cc\"])\n"),
    ("macros/main.cc", ""),
    ("macros/implicit.cc", ""),
    ("macros/unused.cc", ""),
    (
        "macros/defs.bzl",
        "load(\":more.bzl\", \"MORE\", _gen = \"gen\")\n\ndef my_cc_test(name, deps = [], **kwargs):\n    native.cc_library(name = name + \"_lib\", srcs = [name + \".cc\"], deps = deps)\n    \
         native.cc_test(name = name, deps = [\":\" + name + \"_lib\", \"//macros:main\"] + MORE, **kwargs)\n\ndef gen_cc(name, src):\n    _gen(name, src)\n\ndef other(name):\n    native.cc_test(name = name, deps = [\"//macros:unused\"])\n",
    ),
    ("macros/more.bzl", "MORE = [\"//macros:implicit\"]\n\ndef gen(name, src):\n    native.genrule(name = name + \"_gen\", srcs = [src], outs = [name + \".cc\"], cmd = \"cp $< $@\")\n    native.cc_library(name = name + \"_cc\", srcs = [name + \".cc\"])\n"),
    (
        "lib/BUILD",
        "load(\"//macros:defs.bzl\", \"gen_cc\", \"my_cc_test\")\ngen_cc(name = \"made\", src = \"made.in\")\nmy_cc_test(name = \"lib_test\", deps = [\":lib\"])\n\
         cc_library(\n    name = \"lib\",\n    srcs = [\"lib.cc\"] + select({\"//base:mac\": [\"mac.cc\"], \"//conditions:default\": []}),\n    hdrs = glob([\"*.h\"]),\n    deps = [\"//base:base_alias\", \":made_cc\", \"@inner//src:deep\"],\n)\n\
         [cc_test(name = \"%s_test\" % n, srcs = [\"%s_test.cc\" % n], deps = [\"//macros:main\", \":\" + n]) for n in [\"x\", \"y\"]]\n[cc_library(name = n, srcs = [n + \".cc\"]) for n in [\"x\", \"y\"]]\n",
    ),
    ("lib/made.in", ""),
    ("lib/lib.cc", ""),
    ("lib/lib.h", ""),
    ("lib/mac.cc", ""),
    ("lib/lib_test.cc", ""),
    ("lib/x.cc", ""),
    ("lib/y.cc", ""),
    ("lib/x_test.cc", ""),
    ("lib/y_test.cc", ""),
    (
        "lib/sub/BUILD",
        "cc_test(name = \"sub_test\", srcs = glob([\"sub*.cc\"]), data = [\"//base:data\", \"data.json\"], deps = [\"//macros:main\", \"//lib\", \"//lib:made_cc\"])\ncc_test(name = \"by_hand_test\", srcs = [\"by_hand_test.cc\"], tags = [\"manual\"])\n",
    ),
    ("lib/sub/sub_test.cc", ""),
    ("lib/sub/by_hand_test.cc", ""),
    ("lib/sub/data.json", ""),
    ("sh/BUILD", "sh_test(name = \"sh_test\", srcs = [\"sh_test.sh\"], data = [\"//base:data\"], args = [\"x\"])\ntest_suite(name = \"all_tests\", tests = [\":sh_test\"])\n"),
    ("sh/sh_test.sh", ""),
];

#[test]
fn a_change_selects_what_bazel_says_depends_on_it() {
    let b = read(COMPARED);
    let (base, lib, sub, x, y, sh) = ("base/base_test.cc", "lib/lib_test.cc", "lib/sub/sub_test.cc", "lib/x_test.cc", "lib/y_test.cc", "sh/sh_test.sh");
    let all: &[(&str, &[&str])] = &[
        ("base/a.h", &[base, lib, sub]),
        ("base/a.cc", &[base, lib, sub]),
        ("base/one.txt", &[sub, sh]),
        ("base/skip.txt", &[]),
        ("nested/src/deep.h", &[lib, sub]),
        ("nested/src/BUILD", &[lib, sub]),
        ("lib/lib.h", &[lib, sub]),
        ("lib/mac.cc", &[lib, sub]),
        ("lib/made.in", &[lib, sub]),
        ("lib/x.cc", &[x]),
        ("lib/y_test.cc", &[y]),
        ("lib/sub/data.json", &[sub]),
        ("lib/sub/by_hand_test.cc", &[]),
        ("macros/main.cc", &[base, lib, sub, x, y]),
        ("macros/implicit.cc", &[lib]),
        ("macros/unused.cc", &[]),
        ("base/BUILD", &[base, lib, sub, sh]),
        ("sh/BUILD", &[sh]),
        ("macros/more.bzl", &[lib, sub, x, y]),
    ];
    for (file, want) in all {
        assert_eq!(selected(&b, file), *want, "{file}");
    }
}

#[test]
fn tests_run_by_their_labels() {
    let b = read(COMPARED);
    assert_eq!(command(&b, &["lib/x_test.cc", "base/base_test.cc"]), "bazel test -- //base:base_test //lib:x_test");
    assert_eq!(command(&b, &[]), "bazel test --build_tests_only //...");
    let b = read(&[("MODULE.bazel", ""), ("p/BUILD.bazel", "NAMES = glob([\"*_test.py\"])\n[py_test(name = n[:-3], srcs = [n]) for n in NAMES]\n"), ("p/a_test.py", "")]);
    assert_eq!(command(&b, &["p/a_test.py"]), "bazel test --build_tests_only -- //p:all", "its name is only known to Bazel");
}

#[test]
fn a_build_file_is_no_reason_to_run_everything() {
    let b = read(COMPARED);
    assert!(b.traces("lib/BUILD") && b.traces("macros/defs.bzl"));
    assert!(!b.traces("WORKSPACE") && !b.traces("other/BUILD") && !b.traces("lib/lib.cc"));
    let b = read(&[("WORKSPACE", "load(\"//:deps.bzl\", \"deps\")\ndeps()\n"), ("deps.bzl", "def deps():\n    pass\n"), ("BUILD", "sh_test(name = \"a\", srcs = [\"a.sh\"])\n"), ("a.sh", "")]);
    assert!(!b.traces("deps.bzl") && runs_all(&b, "deps.bzl") && !runs_all(&b, "x/deps.bzl"), "it says where other code comes from");
    assert_ne!(b.fingerprint("BUILD", "a(\"x\")"), b.fingerprint("BUILD", "a(\"y\")"));
    assert_ne!(b.fingerprint("BUILD", "a(1)"), b.fingerprint("BUILD", "a(2)"));
    assert_ne!(b.fingerprint("x.bzl", "if a:\n    b()\n    c()\n"), b.fingerprint("x.bzl", "if a:\n    b()\nc()\n"));
}

#[test]
fn targets_that_a_macro_makes_are_found_by_how_it_names_them() {
    let ops = "def gen_ops(names, deps = []):\n    for n in names:\n        native.cc_library(name = \"%s_op_lib\" % n, srcs = [\"ops/%s.cc\" % n], deps = deps)\n\ndef wrap(name, deps = []):\n    native.py_library(name = name + \"_py\", deps = deps)\n";
    let b = read(&[
        ("WORKSPACE", ""),
        ("ops.bzl", ops),
        (
            "a/BUILD",
            "load(\"//:ops.bzl\", \"gen_ops\", \"wrap\")\ngen_ops(names = [\"trt\", \"more\"], deps = [\":base\"])\nwrap(name = \"trt\", deps = [\":python\"])\ncc_library(name = \"base\", srcs = [\"base.cc\"])\npy_library(name = \"python\", srcs = [\"python.py\"])\n\
             MOVED = [\"old\"]\n[alias(name = n, actual = \"//b:\" + n) for n in MOVED]\nCOMPUTED = f()\n[alias(name = n, actual = \"//b:far\") for n in COMPUTED]\n",
        ),
        ("a/base.cc", ""),
        ("a/python.py", ""),
        ("b/BUILD", "cc_library(name = \"old\", srcs = [\"old.cc\"])\ncc_library(name = \"far\", srcs = [\"far.cc\"])\ncc_test(name = \"x_test\", srcs = [\"x_test.cc\"], deps = [\"//a:trt_op_lib\"])\ncc_test(name = \"y_test\", srcs = [\"y_test.cc\"], deps = [\"//a:old\"])\ncc_test(name = \"z_test\", srcs = [\"z_test.cc\"], deps = [\"//a:who_knows\"])\n"),
        ("b/old.cc", ""),
        ("b/far.cc", ""),
        ("b/x_test.cc", ""),
        ("b/y_test.cc", ""),
        ("b/z_test.cc", ""),
    ]);
    assert_eq!(selected(&b, "a/base.cc"), ["b/x_test.cc"]);
    assert!(selected(&b, "a/python.py").is_empty(), "`trt_py` is another target of the same word");
    assert_eq!(selected(&b, "b/old.cc"), ["b/y_test.cc"], "an alias from a list");
    assert_eq!(selected(&b, "b/far.cc"), ["b/z_test.cc"], "a name that cannot be read may be any");
}

#[test]
fn macros_of_other_repositories_may_make_any_target_of_their_package() {
    let b = read(&[
        ("MODULE.bazel", ""),
        ("p/BUILD", "load(\"@rules_x//:x.bzl\", \"x_library\")\nx_library(name = \"svc\", srcs = [\"svc.proto\"])\nx_library(srcs = [\"odd.proto\"], id = \"odd\")\ncc_library(name = \"plain\", srcs = [\"plain.cc\"])\n"),
        ("p/svc.proto", ""),
        ("p/odd.proto", ""),
        ("p/plain.cc", ""),
        ("t/BUILD", "cc_test(name = \"a_test\", srcs = [\"a_test.cc\"], deps = [\"//p:svc_cc_grpc\"])\ncc_test(name = \"b_test\", srcs = [\"b_test.cc\"], deps = [\"//p:unheard_of\"])\n"),
        ("t/a_test.cc", ""),
        ("t/b_test.cc", ""),
    ]);
    assert_eq!(selected(&b, "p/svc.proto"), ["t/a_test.cc", "t/b_test.cc"]);
    assert_eq!(selected(&b, "p/odd.proto"), ["t/b_test.cc"]);
    assert!(selected(&b, "p/plain.cc").is_empty(), "a rule of Bazel makes the one target it names");
}

#[test]
fn a_test_that_another_runner_has_stays_there() {
    let files = [
        ("WORKSPACE", ""),
        ("BUILD", "py_test(name = \"a_test\", srcs = [\"a_test.py\", \"helper.py\"])\nrust_test(name = \"t\", srcs = [\"tests/it.rs\", \"tests/support.rs\"])\n"),
        ("a_test.py", ""),
        ("helper.py", ""),
        ("tests/it.rs", ""),
        ("tests/support.rs", ""),
    ];
    assert_eq!(read(&files).tests.keys().collect::<Vec<_>>(), ["a_test.py", "tests/it.rs", "tests/support.rs"]);
    let b = load(&files, &|f| f == "tests/it.rs").remove(0);
    assert_eq!(b.tests.keys().collect::<Vec<_>>(), ["a_test.py"], "what is left of its files are helpers");
    assert!(load(&files, &|_| true).is_empty());
}

#[test]
fn a_rule_without_a_source_of_its_own_is_reported() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("BUILD", "sh_test(name = \"a\", srcs = [\"a.sh\"])\ncc_library(name = \"code\", srcs = [\"b_test.cc\"])\ncc_test(name = \"b\", deps = [\":code\"])\nx_test(name = \"c\", deps = [\"@far//:c\"])\nbuild_test(name = \"d\", targets = [\":code\"])\n"),
        ("a.sh", ""),
        ("b_test.cc", ""),
        ("third_party/x/BUILD", "sh_test(name = \"theirs\", srcs = [\"theirs.sh\"])\n"),
        ("third_party/x/theirs.sh", ""),
    ]);
    assert_eq!(b.tests.keys().collect::<Vec<_>>(), ["a.sh", "b_test.cc"], "the library holds the code of `b`; someone else's tests are not ours");
    assert!(b.notes()[0].starts_with("1 test rules"), "{:?}", b.notes());
}

#[test]
fn only_the_topmost_workspace_is_a_project() {
    let markers = |dirs: &[(&str, &str)]| dirs.iter().map(|(d, f)| (d.to_string(), vec![f.to_string()])).collect();
    assert_eq!(super::roots(&markers(&[("", "MODULE.bazel"), ("nested", "WORKSPACE")])), [""]);
    assert_eq!(super::roots(&markers(&[("a", "WORKSPACE.bazel"), ("a/b", "WORKSPACE"), ("c", "WORKSPACE")])), ["a", "c"]);
    assert!(super::roots(&markers(&[("", "REPO.bazel"), ("third_party/x", "WORKSPACE"), ("d", "BUILD")])).is_empty());
}

#[test]
fn edges_that_another_edge_covers_are_left_out() {
    let files = [
        ("WORKSPACE", ""),
        ("BUILD", "cc_library(name = \"low\", srcs = [\"low.cc\"])\ncc_library(name = \"mid\", srcs = [\"mid.cc\"], deps = [\":low\"])\ncc_library(name = \"all\", deps = [\":mid\", \":low\"])\ncc_test(name = \"a_test\", srcs = [\"a_test.cc\"], deps = [\":all\"])\n"),
        ("low.cc", ""),
        ("mid.cc", ""),
        ("a_test.cc", ""),
    ];
    let b = read(&files);
    assert!(b.edges["a_test.cc"].contains("mid.cc") && !b.edges["a_test.cc"].contains("low.cc"), "{:?}", b.edges["a_test.cc"]);
    assert_eq!(selected(&b, "low.cc"), ["a_test.cc"]);
}

#[test]
fn targets_in_a_circle_still_reach_each_other() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("BUILD", "cc_library(name = \"x\", srcs = [\"x.cc\"], deps = [\":y\", \":z\"])\ncc_library(name = \"y\", srcs = [\"y.cc\"], deps = [\":x\"])\ncc_library(name = \"z\", srcs = [\"z.cc\"], deps = [\":y\"])\ncc_test(name = \"a_test\", srcs = [\"a_test.cc\"], deps = [\":x\"])\ncc_test(name = \"b_test\", srcs = [\"b_test.cc\"], deps = [\":y\"])\n"),
        ("x.cc", ""),
        ("y.cc", ""),
        ("z.cc", ""),
        ("a_test.cc", ""),
        ("b_test.cc", ""),
    ]);
    for f in ["x.cc", "y.cc", "z.cc"] {
        assert_eq!(selected(&b, f), ["a_test.cc", "b_test.cc"], "{f}");
    }
}

#[test]
fn a_test_file_does_not_stand_for_its_target() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("BUILD", "cc_library(name = \"low\", srcs = [\"low.cc\"])\ncc_library(name = \"code\", srcs = [\"b_test.cc\"], deps = [\":low\"])\ncc_test(name = \"b\", deps = [\":code\"])\ncc_test(name = \"a_test\", srcs = [\"a_test.cc\"], deps = [\":code\", \":low\"])\n"),
        ("low.cc", ""),
        ("a_test.cc", ""),
        ("b_test.cc", ""),
    ]);
    assert!(b.edges["a_test.cc"].contains("low.cc"), "{:?}", b.edges["a_test.cc"]);
}

/// The tests that `reads` selects when `file`, which is not there, was deleted or renamed.
fn selected_when_gone<'a>(b: &'a Bazel, file: &str) -> Vec<&'a str> {
    let readers: BTreeSet<&String> = b.edges.keys().filter(|f| b.extract(f, "").reads.iter().any(|g| !b.reads_skip(g, file) && trimtest_core::glob::matches(g, file))).collect();
    let found: BTreeSet<&str> = readers.iter().flat_map(|f| selected(b, f)).collect();
    found.into_iter().collect()
}

#[test]
fn comments_count_in_files_that_a_test_may_read() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("BUILD", "cc_library(name = \"l\", srcs = [\"l.cc\"])\nsh_test(name = \"a\", srcs = [\"a.sh\"], data = [\"golden.cc\"], deps = [\":l\"])\n"),
        ("a.sh", ""),
        ("l.cc", ""),
        ("golden.cc", ""),
    ]);
    let same = |f: &str| b.fingerprint(f, "int a;") == b.fingerprint(f, "int a;  // why");
    assert!(same("l.cc") && !same("golden.cc"));
}

#[test]
fn a_file_that_is_gone_counts_where_a_glob_or_list_would_take_it() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("p/BUILD", "cc_library(name = \"l\", hdrs = glob([\"*.h\"]))\ncc_test(name = \"a_test\", srcs = [\"a_test.cc\"], deps = [\":l\"])\nsh_test(name = \"b_test\", srcs = [\"b_test.sh\"], data = [\"gone.json\", \"dir\"])\n"),
        ("p/l.h", ""),
        ("p/a_test.cc", ""),
        ("p/b_test.sh", ""),
        ("p/dir/x.txt", ""),
    ]);
    assert_eq!(selected_when_gone(&b, "p/old.h"), ["p/a_test.cc"]);
    assert_eq!(selected_when_gone(&b, "p/gone.json"), ["p/b_test.sh"]);
    assert_eq!(selected_when_gone(&b, "p/dir/y.txt"), ["p/b_test.sh"]);
    assert_eq!(selected(&b, "p/dir/x.txt"), ["p/b_test.sh"], "a directory as a label");
    assert!(selected_when_gone(&b, "p/l.h").is_empty(), "it is there, so its edges decide");
}

#[test]
fn files_that_a_macro_names_itself_belong_to_its_target() {
    let defs = "def lib_and_test(name):\n    native.cc_library(name = name + \"_lib\", srcs = [name + \"_impl.cc\", \"common.cc\"], hdrs = native.glob([\"inc/*.h\"]))\n    native.cc_test(name = name, srcs = [name + \".cc\"], deps = [\":%s_lib\" % name, \"//base:made_lib\"])\n";
    let b = read(&[
        ("WORKSPACE", ""),
        ("defs.bzl", defs),
        ("base/BUILD", "load(\"@x//:y.bzl\", \"make\")\nmake(name = \"made\", srcs = [\"made.cc\"])\n"),
        ("base/made.cc", ""),
        ("p/BUILD", "load(\"//:defs.bzl\", \"lib_and_test\")\nlib_and_test(name = \"a_test\")\nlib_and_test(name = \"b_test\")\n"),
        ("p/a_test.cc", ""),
        ("p/b_test.cc", ""),
        ("p/a_test_impl.cc", ""),
        ("p/common.cc", ""),
        ("p/inc/x.h", ""),
    ]);
    for (file, want) in [
        ("p/a_test_impl.cc", vec!["p/a_test.cc"]),
        ("p/common.cc", vec!["p/a_test.cc", "p/b_test.cc"]),
        ("p/inc/x.h", vec!["p/a_test.cc", "p/b_test.cc"]),
        ("base/made.cc", vec!["p/a_test.cc", "p/b_test.cc"]),
    ] {
        assert_eq!(selected(&b, file), want, "{file}");
    }
}

#[test]
fn generated_files_and_computed_labels_lead_to_what_makes_them() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("gen.bzl", "def gen(name, src):\n    native.genrule(name = name + \"_gen\", srcs = [src], outs = [name + \".pb.cc\"])\n"),
        (
            "p/BUILD",
            "load(\"//:gen.bzl\", \"gen\")\nOUTS = [\"made.cc\"]\ngenrule(name = \"g\", srcs = [\"g.in\"], outs = OUTS)\ngen(name = \"m\", src = \"m.in\")\n\
             cc_test(name = \"a_test\", srcs = [\"a_test.cc\", \"made.cc\"])\ncc_test(name = \"b_test\", srcs = [\"b_test.cc\", \"m.pb.cc\"])\n\
             [cc_test(name = n + \"_test\", srcs = [\"c_test.cc\"], deps = [\"//q/%s:lib\" % n], data = [\"d/\" + n]) for n in f()]\n",
        ),
        ("p/g.in", ""),
        ("p/m.in", ""),
        ("p/a_test.cc", ""),
        ("p/b_test.cc", ""),
        ("p/c_test.cc", ""),
        ("p/d/e/x.json", ""),
        ("q/x/BUILD", "cc_library(name = \"lib\", srcs = [\"x.cc\"])\n"),
        ("q/x/x.cc", ""),
    ]);
    for (file, want) in [("p/g.in", "p/a_test.cc"), ("p/m.in", "p/b_test.cc"), ("q/x/x.cc", "p/c_test.cc"), ("p/d/e/x.json", "p/c_test.cc")] {
        assert_eq!(selected(&b, file), [want], "{file}");
    }
}

#[test]
fn a_package_below_takes_files_away_from_a_glob() {
    let files = [
        ("WORKSPACE", ""),
        ("p/BUILD", "sh_test(name = \"a\", srcs = [\"a.sh\"], data = glob([\"**/*.txt\"]))\nsh_test(name = \"b\", srcs = [\"b.sh\"], data = glob([\"*.txt\"]))\n"),
        ("p/a.sh", ""),
        ("p/b.sh", ""),
        ("p/sub/BUILD", ""),
        ("p/sub/x.txt", ""),
    ];
    assert_eq!(selected(&read(&files), "p/sub/BUILD"), ["p/a.sh"]);
}

#[test]
fn repositories_inside_this_one_are_found_by_every_name_they_have() {
    let b = read(&[
        ("MODULE.bazel", "module(name = \"top\", repo_name = \"me\")\nbazel_dep(name = \"inner\", repo_name = \"in\")\nlocal_path_override(module_name = \"inner\", path = \"libs/inner\")\n"),
        ("WORKSPACE", "new_local_repository(name = \"old\", path = \"libs/old\", build_file = \"//libs:old.BUILD\")\n"),
        ("libs/BUILD", ""),
        ("libs/old.BUILD", ""),
        ("libs/old/src/o.c", ""),
        ("libs/inner/MODULE.bazel", "module(name = \"inner\")\n"),
        ("libs/inner/x/BUILD", "cc_library(name = \"x\", srcs = [\"x.cc\"])\ncc_test(name = \"x_test\", srcs = [\"x_test.cc\"], deps = [\"//x\"])\n"),
        ("libs/inner/x/x.cc", ""),
        ("libs/inner/x/x_test.cc", ""),
        ("p/BUILD", "cc_library(name = \"l\", srcs = [\"l.cc\"])\ncc_test(name = \"p_test\", srcs = [\"p_test.cc\"], deps = [\"@in//x\", \"@old//:o\", \"@me//p:l\"])\n"),
        ("p/l.cc", ""),
        ("p/p_test.cc", ""),
    ]);
    assert_eq!(selected(&b, "libs/inner/x/x.cc"), ["libs/inner/x/x_test.cc", "p/p_test.cc"]);
    assert_eq!((selected(&b, "libs/old/src/o.c"), selected(&b, "p/l.cc")), (vec!["p/p_test.cc"], vec!["p/p_test.cc"]));
    assert_eq!(command(&b, &["libs/inner/x/x_test.cc"]), "bazel test -- @in//x:x_test");
    assert_eq!(command(&b, &[]), "bazel test --build_tests_only //... @in//...");
    assert!(runs_all(&b, "libs/old.BUILD"));
}

#[test]
fn a_workspace_below_runs_on_its_own_only_when_bazel_ignores_it() {
    let files = [
        ("WORKSPACE", ""),
        (".bazelignore", "examples/one\n"),
        ("BUILD", "sh_test(name = \"a\", srcs = [\"a.sh\"], data = [\"//examples/two/p:lib\"] + glob([\"ws/**\"]))\n"),
        ("a.sh", ""),
        ("ws/MODULE.bazel", ""),
        ("ws/m.txt", ""),
        ("examples/one/WORKSPACE", ""),
        ("examples/one/p/BUILD", "sh_test(name = \"b\", srcs = [\"b.sh\"])\n"),
        ("examples/one/p/b.sh", ""),
        ("examples/two/WORKSPACE", ""),
        ("examples/two/p/BUILD", "sh_library(name = \"lib\", srcs = [\"lib.sh\"])\nsh_test(name = \"c\", srcs = [\"c.sh\"])\n"),
        ("examples/two/p/lib.sh", ""),
        ("examples/two/p/c.sh", ""),
    ];
    let all = load(&files, &|_| false);
    let listed: Vec<(String, Vec<&str>)> = all.iter().map(|b| (b.name(), b.tests.keys().map(String::as_str).collect())).collect();
    assert_eq!(listed, [("bazel".to_string(), vec!["a.sh", "examples/two/p/c.sh"]), ("bazel@examples/one".to_string(), vec!["examples/one/p/b.sh"])]);
    assert_eq!(command(&all[1], &["examples/one/p/b.sh"]), "bazel test -- //p:b");
    assert_eq!(command(&all[0], &["examples/two/p/c.sh"]), "bazel test -- //examples/two/p:c");
    for f in ["examples/two/p/lib.sh", "ws/m.txt"] {
        assert_eq!(selected(&all[0], f), ["a.sh"], "{f}");
    }
    assert!(all[0].traces("examples/two/p/BUILD"));
}

#[test]
fn repositories_are_found_however_they_are_declared() {
    let rest = [
        ("x/vend/WORKSPACE", ""),
        ("x/vend/BUILD", "cc_library(name = \"l\", srcs = [\"l.cc\"], deps = [\"//p:m\"])\n"),
        ("x/vend/l.cc", ""),
        ("x/vend/d.bzl", "def my_test(name, srcs):\n    native.cc_test(name = name, srcs = srcs)\n"),
        ("x/vend/p/BUILD", "cc_library(name = \"m\", srcs = [\"m.cc\"])\n"),
        ("x/vend/p/m.cc", ""),
        ("BUILD", "load(\"@v//:d.bzl\", \"my_test\")\nmy_test(name = \"a_test\", srcs = [\"a_test.cc\"], deps = [\"@v//:l\"])\n"),
        ("a_test.cc", ""),
    ];
    for (workspace, bzl) in [
        ("local_repository(name = \"v\", path = \"x/vend\")\n", ""),
        ("vendored(name = \"v\", path = \"x/vend\")\n", ""),
        ("load(\"//:w.bzl\", \"w\")\nw()\n", "def w():\n    native.local_repository(name = \"v\", path = \"x/vend\")\n"),
        ("load(\"//:w.bzl\", \"w\")\nw()\n", "def w():\n    if True:\n        tf_vendored(name = \"v\", path = \"x/vend\")\n"),
    ] {
        let files: Vec<(&str, &str)> = [("WORKSPACE", workspace), ("w.bzl", bzl)].into_iter().chain(rest).collect();
        let b = read(&files);
        for f in ["x/vend/l.cc", "x/vend/p/m.cc", "x/vend/d.bzl"] {
            assert_eq!(selected(&b, f), ["a_test.cc"], "{f} {workspace}{bzl}");
        }
    }
}

#[test]
fn what_macros_and_functions_name_counts_like_what_a_build_file_names() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("t.bzl", "def my_test(name, srcs):\n    native.py_test(name = name, srcs = srcs + [name + \"_more.py\"], data = [\"//l:golden.cc\", \"here.cc\", \"tool\"])\n\ndef plugins():\n    return [\"//p/%s:l\" % n for n in [\"x\"]]\n"),
        ("l/BUILD", "exports_files([\"golden.cc\"])\n"),
        ("l/golden.cc", ""),
        ("p/x/BUILD", "cc_library(name = \"l\", srcs = [\"x.cc\"])\n"),
        ("p/x/x.cc", ""),
        ("q/BUILD", "load(\"//:t.bzl\", \"my_test\", \"plugins\")\nmy_test(name = \"a_test\", srcs = [\"a_test.py\"])\ncc_test(name = \"b_test\", srcs = [\"b_test.cc\"] + [n + \"_part.cc\" for n in f()], deps = plugins())\n"),
        ("q/a_test.py", ""),
        ("q/b_test.cc", ""),
        ("q/here.cc", ""),
        ("q/tool", ""),
    ]);
    for f in ["l/golden.cc", "q/here.cc"] {
        assert_ne!(b.fingerprint(f, "int a;"), b.fingerprint(f, "int a;  // why"), "{f}");
    }
    for (file, want) in [("l/golden.cc", "q/a_test.py"), ("q/here.cc", "q/a_test.py"), ("q/tool", "q/a_test.py"), ("p/x/x.cc", "q/b_test.cc")] {
        assert_eq!(selected(&b, file), [want], "{file}");
    }
    assert_eq!(selected_when_gone(&b, "q/a_test_more.py"), ["q/a_test.py"]);
    assert_eq!(selected_when_gone(&b, "q/one_part.cc"), ["q/b_test.cc"]);
}

#[test]
fn what_the_workspace_files_point_at_runs_everything() {
    let b = read(&[
        ("MODULE.bazel", "include(\"//:more.MODULE.bazel\")\npip.parse(name = \"pip\", lock = \"//:requirements.txt\")\n"),
        ("WORKSPACE", "load(\"//:deps.bzl\", \"deps\")\n"),
        ("more.MODULE.bazel", "register_toolchains(\"//tc:all\")\n"),
        ("deps.bzl", "def deps():\n    http_archive(name = \"z\", patches = [\"//patches:z.patch\"])\n"),
        (".bazelrc", "# no/such.sh\nimport %workspace%/tools/ci.rc\n"),
        ("tools/ci.rc", "build --workspace_status_command=tools/status.sh\nbuild --platforms //plat:arm\n"),
        ("tools/status.sh", ""),
        ("requirements.txt", ""),
        ("patches/BUILD", ""),
        ("patches/z.patch", ""),
        ("patches/other.patch", ""),
        ("plat/BUILD", "platform(name = \"arm\")\n"),
        ("tc/BUILD", "toolchain(name = \"t\", toolchain = \":impl\")\nmy_toolchain(name = \"impl\", tool = \"run.sh\")\n"),
        ("tc/run.sh", ""),
        ("BUILD", "sh_test(name = \"a\", srcs = [\"a.sh\"])\n"),
        ("a.sh", ""),
    ]);
    for f in ["requirements.txt", "deps.bzl", "patches/z.patch", "tools/ci.rc", "tools/status.sh", "plat/BUILD", "tc/BUILD", "tc/run.sh"] {
        assert!(runs_all(&b, f) && !b.traces(f), "{f}");
    }
    assert!(!runs_all(&b, "patches/other.patch") && !runs_all(&b, "a.sh"));
}

#[test]
fn a_macro_for_a_suite_makes_tests_and_tests_without_files_are_never_silent() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("BUILD", "load(\"@r//:j.bzl\", \"java_test_suite\")\njava_test_suite(name = \"s\", srcs = [\"ATest.java\", \"BTest.java\"])\n"),
        ("ATest.java", ""),
        ("BTest.java", ""),
    ]);
    assert_eq!(command(&b, &["ATest.java"]), "bazel test -- //:s");
    assert_eq!(b.tests.len(), 2);
    let b = read(&[("WORKSPACE", ""), ("BUILD", "x_test(name = \"a\", deps = [\"@far//:a\"])\n")]);
    assert!(b.tests.is_empty() && b.notes()[0].starts_with("1 test rules"), "{:?}", b.notes());
}

#[test]
fn a_declared_repository_counts_although_bazel_ignores_its_directory() {
    let declares =
        [("WORKSPACE", "local_repository(name = \"vend\", path = \"x/vend\")\n"), ("MODULE.bazel", "bazel_dep(name = \"vend\")\nlocal_path_override(module_name = \"vend\", path = \"x/vend\")\n")];
    for declared in declares {
        let b = read(&[
            declared,
            (".bazelignore", "x/vend\nx/other\n"),
            ("a/BUILD", "cc_test(name = \"t\", srcs = [\"t.cc\"], deps = [\"@vend//p:l\"])\n"),
            ("a/t.cc", ""),
            ("x/vend/MODULE.bazel", ""),
            ("x/vend/p/BUILD", "cc_library(name = \"l\", srcs = [\"l.cc\"], deps = [\"//m\"])\n"),
            ("x/vend/p/l.cc", ""),
            ("x/vend/m/BUILD", "cc_library(name = \"m\", srcs = [\"m.cc\"])\n"),
            ("x/vend/m/m.cc", ""),
            ("x/other/BUILD", "cc_test(name = \"o\", srcs = [\"o.cc\"])\n"),
            ("x/other/o.cc", ""),
        ]);
        assert_eq!(b.tests.keys().collect::<Vec<_>>(), ["a/t.cc"], "{}", declared.0);
        for f in ["x/vend/p/l.cc", "x/vend/m/m.cc"] {
            assert_eq!(selected(&b, f), ["a/t.cc"], "{} {f}", declared.0);
        }
    }
}

#[test]
fn labels_in_an_undeclared_workspace_may_mean_it_or_the_one_around_it() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("lib/BUILD", "cc_library(name = \"lib\", srcs = [\"lib.cc\"])\n"),
        ("lib/lib.cc", ""),
        ("x/one/WORKSPACE", ""),
        ("x/one/BUILD", "cc_library(name = \"top\", srcs = [\"top.cc\"])\n"),
        ("x/one/top.cc", ""),
        ("x/one/lib/BUILD", "cc_library(name = \"lib\", srcs = [\"lib.cc\"])\n"),
        ("x/one/lib/lib.cc", ""),
        ("x/one/d/BUILD", ""),
        ("x/one/d/d.bzl", "def my_test(name, srcs):\n    native.cc_test(name = name, srcs = srcs, deps = [\"//d:data.txt\"])\n"),
        ("x/one/d/data.txt", ""),
        ("x/one/p/BUILD", "load(\"//d:d.bzl\", \"my_test\")\nmy_test(name = \"e_test\", srcs = [\"e_test.cc\"], deps = [\"//lib\", \"//:top\"])\n"),
        ("x/one/p/e_test.cc", ""),
    ]);
    for f in ["lib/lib.cc", "x/one/lib/lib.cc", "x/one/top.cc", "x/one/d/d.bzl", "x/one/d/data.txt"] {
        assert_eq!(selected(&b, f), ["x/one/p/e_test.cc"], "{f}");
    }
}

#[test]
fn comments_count_in_what_a_macro_is_given() {
    let b = read(&[
        ("WORKSPACE", ""),
        ("BUILD", "load(\":g.bzl\", \"cc_golden_test\")\ncc_golden_test(name = \"g\", srcs = [\"g.cc\"])\ncc_test(name = \"t\", srcs = [\"t.cc\"])\n"),
        ("g.bzl", "def cc_golden_test(name, srcs):\n    native.sh_test(name = name, srcs = [\"g.sh\"], data = srcs)\n"),
        ("g.cc", ""),
        ("t.cc", ""),
    ]);
    let comment_counts = |f: &str| b.fingerprint(f, "int a; // x\n") != b.fingerprint(f, "int a; // y\n");
    assert!(comment_counts("g.cc") && !comment_counts("t.cc"));
}

#[test]
fn tests_keep_their_labels_beside_a_repository_around_them() {
    let all = load(
        &[
            ("WORKSPACE", ""),
            (".bazelignore", "examples/one"),
            ("BUILD", "sh_test(name = \"a\", srcs = [\"a.sh\"])\n"),
            ("a.sh", ""),
            ("examples/one/WORKSPACE", "local_repository(name = \"x\", path = \"../..\")\n"),
            ("examples/one/p/BUILD", "sh_test(name = \"b\", srcs = [\"b.sh\"])\n"),
            ("examples/one/p/b.sh", ""),
        ],
        &|_| false,
    );
    assert_eq!(all.iter().map(|b| b.tests.keys().cloned().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>(), ["a.sh", "examples/one/p/b.sh"]);
    assert_eq!(command(&all[1], &["examples/one/p/b.sh"]), "bazel test -- //p:b");
}
