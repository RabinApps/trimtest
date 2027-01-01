use super::Bazel;
use std::collections::BTreeSet;
use trimtest_core::Adapter;

fn load(files: &[(&str, &str)], taken: &dyn Fn(&str) -> bool) -> Option<Bazel> {
    let d = tempfile::tempdir().unwrap();
    for (rel, text) in files {
        let p = d.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    Bazel::load(d.path(), "", vec!["bazel".into()], taken)
}

fn read(files: &[(&str, &str)]) -> Bazel {
    load(files, &|_| false).expect("a workspace with tests")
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
    assert!(!b.traces("deps.bzl") && b.full_run_triggers().contains(&"deps.bzl".to_string()), "it says where other code comes from");
    assert_ne!(b.fingerprint("BUILD", "a(\"x\")"), b.fingerprint("BUILD", "a(\"y\")"));
    assert_eq!(b.fingerprint("BUILD", "a(\"x\")"), b.fingerprint("BUILD", "# why\na( \"x\" )\n"));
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
    let b = load(&files, &|f| f == "tests/it.rs").unwrap();
    assert_eq!(b.tests.keys().collect::<Vec<_>>(), ["a_test.py"], "what is left of its files are helpers");
    assert!(load(&files, &|_| true).is_none());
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
