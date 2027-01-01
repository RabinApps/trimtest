//! Some coverage tools leave files out of their report whatever runs in them: `cargo llvm-cov` everything under `tests/` unless told otherwise,
//! JaCoCo the test classes, `flutter test --coverage` everything outside the package's own `lib/`. A recording must not
//! read that as "no function of this file ran": a change in such a file selects every test that uses it.
mod common;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn tm(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).env("PATH", path_env()).arg("--root").arg(d).args(args).output().unwrap()
}

/// PATH with `TRIMTEST_FLUTTER_BIN` (a directory, as in the other tests) in front when it is set.
fn path_env() -> std::ffi::OsString {
    let first = std::env::var_os("TRIMTEST_FLUTTER_BIN").map(PathBuf::from);
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(first.into_iter().chain(std::env::split_paths(&path))).unwrap()
}

fn works(argv: &[&str], dir: &Path) -> bool {
    let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    trimtest_core::proc::command(&argv, dir).env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false)
}

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (rel, text) in files {
        write(d.path(), rel, text);
    }
    d
}

fn write(d: &Path, rel: &str, text: &str) {
    let p = d.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn record(d: &Path) {
    let o = tm(d, &["record", "--coverage"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

/// What is selected once `from` became `to` in `rel`. The file is put back afterwards.
fn selected_after(d: &Path, rel: &str, from: &str, to: &str) -> BTreeSet<String> {
    let before = std::fs::read_to_string(d.join(rel)).unwrap();
    assert!(before.contains(from), "{rel} has no {from}");
    write(d, rel, &before.replace(from, to));
    let o = tm(d, &["select", "--paths"]);
    write(d, rel, &before);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Make every recording look like one from before this was fixed: `tool` is rewritten and nothing is marked as unknown.
fn age_recordings(d: &Path, tool: &dyn Fn(&str) -> String) {
    let p = d.join(".trimtest/map.json");
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    for tests in m["rec"].as_object_mut().unwrap().values_mut() {
        for e in tests.as_object_mut().unwrap().values_mut() {
            e["tool"] = tool(e["tool"].as_str().unwrap()).into();
            e.as_object_mut().unwrap().remove("whole");
        }
    }
    std::fs::write(p, m.to_string()).unwrap();
}

const RUST: &[(&str, &str)] = &[
    ("Cargo.toml", "[workspace]\nmembers = [\"mac\"]\n[package]\nname = \"c\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nmac = { path = \"mac\" }\n"),
    ("mac/Cargo.toml", "[package]\nname = \"mac\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\nproc-macro = true\n"),
    ("mac/src/lib.rs", "use proc_macro::TokenStream;\n#[proc_macro]\npub fn one(_i: TokenStream) -> TokenStream {\n    \"1\".parse().unwrap()\n}\n"),
    ("src/lib.rs", "pub mod a;\npub mod b;\npub mod shared_tests;\npub mod t;\npub mod u;\n"),
    ("src/a.rs", "pub fn one() -> i32 {\n    1\n}\n"),
    (
        "src/b.rs",
        "/// ```\n/// assert_eq!(c::b::via(), 1);\n/// ```\npub fn via() -> i32 {\n    crate::a::one()\n}\npub fn two() -> i32 {\n    2\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        assert_eq!(super::two(), 2);\n    }\n}\n",
    ),
    ("src/u.rs", "pub fn u() -> i32 {\n    crate::t::t()\n}\n#[cfg(test)]\nmod tests;\n"),
    ("src/u/tests.rs", "fn want() -> i32 {\n    3\n}\n#[test]\nfn t() {\n    assert_eq!(super::u(), want());\n}\n"),
    ("src/shared_tests.rs", "pub fn three() -> i32 {\n    3\n}\n"),
    (
        "src/t.rs",
        "pub fn t() -> i32 {\n    3\n}\npub fn idle() -> i32 {\n    4\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        assert_eq!(super::t(), crate::shared_tests::three());\n    }\n}\n",
    ),
    ("tests/common/mod.rs", "pub fn name() -> &'static str {\n    \"one\"\n}\npub fn unused() -> i32 {\n    7\n}\n"),
    ("tests/it.rs", "mod common;\n#[test]\nfn t() {\n    assert_eq!(common::name(), \"one\");\n    assert_eq!(c::t::t(), 3);\n    assert_eq!(mac::one!(), 1);\n}\n"),
    ("tests/other.rs", "#[test]\nfn t() {\n    assert_eq!(c::t::t(), 3);\n}\n"),
];

#[test]
fn rust_code_that_llvm_cov_leaves_out_selects_the_tests_that_use_it() {
    if !works(&["cargo", "llvm-cov", "--version"], Path::new(".")) {
        common::skip_or_fail("cargo-llvm-cov", "cargo-llvm-cov not available");
        return;
    }
    let d = project(RUST);
    let d = d.path();
    record(d);
    assert_eq!(selected_after(d, "tests/common/mod.rs", "\"one\"", "\"two\""), set(&["tests/it.rs"]), "a helper under tests/");
    assert_eq!(selected_after(d, "mac/src/lib.rs", "\"1\"", "\"2\""), set(&["tests/it.rs"]), "a macro runs in the compiler");
    assert!(selected_after(d, "src/shared_tests.rs", "    3", "    9").contains("src/t.rs"), "llvm-cov skips files named *_tests.rs by default");
    assert_eq!(selected_after(d, "src/a.rs", "    1", "    9"), set(&["src/b.rs"]), "only the doctest of b.rs runs this, and it is not measured");
    // What is measured is still told apart function by function, in those files too.
    assert_eq!(selected_after(d, "tests/common/mod.rs", "    7", "    8"), set(&[]), "no test runs `unused`");
    assert_eq!(selected_after(d, "src/u/tests.rs", "    3", "    4"), set(&["src/u.rs", "src/u/tests.rs"]), "the unit tests of a module run with it and with nothing else");
    assert_eq!(selected_after(d, "src/t.rs", "    4", "    9"), set(&["src/t.rs"]), "no integration test runs `idle`");

    // A recording made before this was fixed is not trusted.
    age_recordings(d, &|tool| tool.split(" (").next().unwrap().to_string());
    assert_eq!(selected_after(d, "tests/common/mod.rs", "\"one\"", "\"two\""), set(&["tests/it.rs"]), "an older recording");
}

const POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion>
<groupId>demo</groupId><artifactId>demo</artifactId><version>1</version>
<properties><maven.compiler.source>17</maven.compiler.source><maven.compiler.target>17</maven.compiler.target><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
<dependencies>KOTLIN_LIB<dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.10.2</version><scope>test</scope></dependency></dependencies>
<build>KOTLIN_DIRS<plugins>KOTLIN_PLUGIN<plugin><artifactId>maven-surefire-plugin</artifactId><version>3.2.5</version></plugin></plugins></build></project>
"#;

fn pom(kotlin: bool) -> String {
    let parts = if kotlin {
        [
            "<dependency><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-stdlib</artifactId><version>2.0.21</version></dependency>",
            "<sourceDirectory>src/main/kotlin</sourceDirectory><testSourceDirectory>src/test/kotlin</testSourceDirectory>",
            "<plugin><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-maven-plugin</artifactId><version>2.0.21</version><executions><execution><id>compile</id><phase>compile</phase><goals><goal>compile</goal></goals></execution><execution><id>test-compile</id><phase>test-compile</phase><goals><goal>test-compile</goal></goals></execution></executions></plugin>",
        ]
    } else {
        ["", "", ""]
    };
    POM.replace("KOTLIN_LIB", parts[0]).replace("KOTLIN_DIRS", parts[1]).replace("KOTLIN_PLUGIN", parts[2])
}

/// Helpers in the test sources, used by one of two tests.
fn jvm_helpers_select_their_users(d: &Path, lang: &str, ext: &str) {
    let of = |name: &str| format!("src/test/{lang}/demo/{name}.{ext}");
    record(d);
    assert_eq!(selected_after(d, &of("Help"), "\"one\"", "\"two\""), set(&[&of("UsesTest")]));
    let calc = format!("src/main/{lang}/demo/Calc.{ext}");
    assert_eq!(selected_after(d, &calc, "a - b", "a - b - 1"), set(&[]), "measured code is still told apart function by function");

    // Recordings from before this was fixed carry no tool at all.
    age_recordings(d, &|_| String::new());
    assert_eq!(selected_after(d, &of("Help"), "\"one\"", "\"two\""), set(&[&of("UsesTest")]), "an older recording");
}

#[test]
fn a_java_test_helper_selects_the_tests_that_use_it() {
    if !works(&["mvn", "--version"], Path::new(".")) {
        common::skip_or_fail("maven", "mvn not installed");
        return;
    }
    let java_pom = pom(false);
    let d = project(&[
        ("pom.xml", java_pom.as_str()),
        ("src/main/java/demo/Calc.java", "package demo;\npublic class Calc {\n    public static int add(int a, int b) {\n        return a + b;\n    }\n\n    public static int sub(int a, int b) {\n        return a - b;\n    }\n}\n"),
        ("src/test/java/demo/Help.java", "package demo;\nclass Help {\n    static String name() {\n        return \"one\";\n    }\n}\n"),
        ("src/test/java/demo/UsesTest.java", "package demo;\nimport org.junit.jupiter.api.*;\nclass UsesTest {\n    @Test void t() {\n        Assertions.assertEquals(2, Calc.add(1, 1));\n        Assertions.assertEquals(\"one\", Help.name());\n    }\n}\n"),
        ("src/test/java/demo/OtherTest.java", "package demo;\nimport org.junit.jupiter.api.*;\nclass OtherTest {\n    @Test void t() {\n        Assertions.assertEquals(2, Calc.add(1, 1));\n    }\n}\n"),
    ]);
    jvm_helpers_select_their_users(d.path(), "java", "java");
}

#[test]
fn a_kotlin_test_helper_selects_the_tests_that_use_it() {
    if !works(&["mvn", "--version"], Path::new(".")) {
        common::skip_or_fail("maven", "mvn not installed");
        return;
    }
    let kotlin_pom = pom(true);
    let d = project(&[
        ("pom.xml", kotlin_pom.as_str()),
        ("src/main/kotlin/demo/Calc.kt", "package demo\n\nobject Calc {\n    fun add(a: Int, b: Int): Int {\n        return a + b\n    }\n\n    fun sub(a: Int, b: Int): Int {\n        return a - b\n    }\n}\n"),
        ("src/test/kotlin/demo/Help.kt", "package demo\n\nobject Help {\n    fun name(): String {\n        return \"one\"\n    }\n}\n"),
        ("src/test/kotlin/demo/UsesTest.kt", "package demo\n\nimport org.junit.jupiter.api.*\n\nclass UsesTest {\n    @Test\n    fun t() {\n        Assertions.assertEquals(2, Calc.add(1, 1))\n        Assertions.assertEquals(\"one\", Help.name())\n    }\n}\n"),
        ("src/test/kotlin/demo/OtherTest.kt", "package demo\n\nimport org.junit.jupiter.api.*\n\nclass OtherTest {\n    @Test\n    fun t() {\n        Assertions.assertEquals(2, Calc.add(1, 1))\n    }\n}\n"),
    ]);
    if !works(&["mvn", "-B", "-q", "dependency:resolve-plugins"], d.path()) {
        common::skip_or_fail("maven", "the Kotlin Maven plugin could not be resolved (no network?)");
        return;
    }
    jvm_helpers_select_their_users(d.path(), "kotlin", "kt");
}

#[test]
fn a_flutter_test_helper_and_a_local_package_select_the_tests_that_use_them() {
    if !works(&["flutter", "--version"], Path::new(".")) {
        common::skip_or_fail("flutter", "flutter not on PATH (set TRIMTEST_FLUTTER_BIN)");
        return;
    }
    let d = project(&[
        ("pubspec.yaml", "name: fa\nenvironment:\n  sdk: ^3.0.0\ndependencies:\n  pk:\n    path: pk\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  flutter_test:\n    sdk: flutter\n"),
        ("pk/pubspec.yaml", "name: pk\nenvironment:\n  sdk: ^3.0.0\n"),
        ("pk/lib/pk.dart", "int three() {\n  return 3;\n}\n"),
        ("lib/a.dart", "int add(int a, int b) {\n  return a + b;\n}\nint idle() {\n  return 4;\n}\n"),
        ("test/help.dart", "String name() {\n  return \"one\";\n}\n"),
        ("test/uses_test.dart", "import 'package:flutter_test/flutter_test.dart';\nimport 'package:fa/a.dart';\nimport 'package:pk/pk.dart';\nimport 'help.dart';\nvoid main() {\n  test('t', () {\n    expect(add(1, 2), three());\n    expect(name(), 'one');\n  });\n}\n"),
        ("test/other_test.dart", "import 'package:flutter_test/flutter_test.dart';\nimport 'package:fa/a.dart';\nvoid main() {\n  test('t', () => expect(add(1, 1), 2));\n}\n"),
    ]);
    let d = d.path();
    if !works(&["flutter", "pub", "get"], d) {
        common::skip_or_fail("flutter", "`flutter pub get` failed (no network?)");
        return;
    }
    record(d);
    let uses = set(&["test/uses_test.dart"]);
    assert_eq!(selected_after(d, "test/help.dart", "\"one\"", "\"two\""), uses, "a helper under test/");
    assert_eq!(selected_after(d, "pk/lib/pk.dart", "return 3", "return 4"), uses, "a package beside this one");
    assert_eq!(selected_after(d, "lib/a.dart", "return 4", "return 5"), set(&[]), "measured code is still told apart function by function");

    age_recordings(d, &|tool| tool.split(" (").next().unwrap().to_string());
    assert_eq!(selected_after(d, "test/help.dart", "\"one\"", "\"two\""), uses, "an older recording");
}
