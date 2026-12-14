//! Device-bound test frameworks (Flutter Patrol, Maestro, Detox, Android instrumented tests): static graph only,
//! native code and configuration are full-run triggers. None of these run here (no device); only selection is checked.
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

/// Record a baseline, apply `edits`, return `(adapter, full?, selected tests)` per adapter.
fn run(files: &[(&str, &str)], edits: &[(&str, &str)]) -> Vec<(String, bool, BTreeSet<String>)> {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let o = tm(d.path(), &["record"]);
    assert!(o.status.success(), "record: {}", String::from_utf8_lossy(&o.stderr));
    for (p, c) in edits {
        write(d.path(), p, c);
    }
    let o = tm(d.path(), &["select", "--json"]);
    assert!(o.status.success(), "select: {}", String::from_utf8_lossy(&o.stderr));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    v["adapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            let tests = a["selected"].as_array().unwrap().iter().map(|t| t["test"].as_str().unwrap().to_string()).collect();
            (a["adapter"].as_str().unwrap().to_string(), !a["full"].is_null(), tests)
        })
        .collect()
}

fn of(r: &[(String, bool, BTreeSet<String>)], adapter: &str) -> (bool, BTreeSet<String>) {
    let a = r.iter().find(|a| a.0 == adapter).unwrap_or_else(|| panic!("no adapter {adapter} in {:?}", r.iter().map(|a| &a.0).collect::<Vec<_>>()));
    (a.1, a.2.clone())
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const PATROL_PUBSPEC: &str = "name: demo\ndependencies:\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  patrol: ^4.0.0\n";

fn patrol_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("pubspec.yaml", PATROL_PUBSPEC),
        ("lib/a.dart", "int a() => 1;\n"),
        ("lib/b.dart", "int b() => 1;\n"),
        ("test/a_test.dart", "import 'package:demo/a.dart';\nvoid main() {}\n"),
        ("patrol_test/login_test.dart", "import 'package:demo/b.dart';\nvoid main() { patrolTest('login', (tester) async {}); }\n"),
        ("android/app/build.gradle", "android { }\n"),
    ]
}

#[test]
fn patrol_tests_are_a_separate_kind_and_flutter_test_never_gets_them() {
    let files = patrol_files();
    let r = run(&files, &[("lib/b.dart", "int b() => 2;\n")]);
    assert_eq!(of(&r, "patrol"), (false, set(&["patrol_test/login_test.dart"])));
    assert_eq!(of(&r, "flutter").1, set(&[]), "the flutter adapter must not claim a patrol test");
    let r = run(&files, &[("lib/a.dart", "int a() => 2;\n")]);
    assert_eq!(of(&r, "flutter").1, set(&["test/a_test.dart"]));
    assert_eq!(of(&r, "patrol").1, set(&[]));
}

#[test]
fn patrol_native_dir_edit_triggers_full_run() {
    let r = run(&patrol_files(), &[("android/app/build.gradle", "android { compileSdk 34 }\n")]);
    let (full, tests) = of(&r, "patrol");
    assert!(full, "native project change must run every patrol test");
    assert_eq!(tests, set(&["patrol_test/login_test.dart"]));
}

#[test]
fn maestro_runflow_edge_selects_parent_flow() {
    let files = [
        ("package.json", "{}\n"),
        (".maestro/login.yaml", "appId: com.x\n---\n- launchApp\n- tapOn: Sign in\n"),
        (".maestro/main.yaml", "appId: com.x\n---\n- runFlow: login.yaml\n- assertVisible: Home\n"),
        (".maestro/other.yaml", "appId: com.x\n---\n- launchApp\n"),
    ];
    let r = run(&files, &[(".maestro/login.yaml", "appId: com.x\n---\n- launchApp\n- tapOn: Log in\n")]);
    let (full, tests) = of(&r, "maestro");
    assert!(!full);
    assert_eq!(tests, set(&[".maestro/login.yaml", ".maestro/main.yaml"]));
}

#[test]
fn detox_config_edit_runs_all() {
    let files = [
        ("package.json", "{\"devDependencies\":{\"detox\":\"^20.0.0\",\"jest\":\"^29\"}}\n"),
        (".detoxrc.json", "{\"configurations\":{\"ios.sim\":{}}}\n"),
        ("e2e/helpers.js", "exports.login = async () => {};\n"),
        ("e2e/login.test.js", "const { login } = require('./helpers');\ndescribe('x', () => { it('y', async () => { await login(); }); });\n"),
        ("e2e/other.test.js", "describe('x', () => { it('y', async () => {}); });\n"),
    ];
    let r = run(&files, &[("e2e/helpers.js", "exports.login = async () => { 1; };\n")]);
    assert_eq!(of(&r, "detox"), (false, set(&["e2e/login.test.js"])));
    assert_eq!(of(&r, "jest").1, set(&[]), "jest must not run detox e2e files");
    let r = run(&files, &[(".detoxrc.json", "{\"configurations\":{\"ios.sim\":{\"x\":1}}}\n")]);
    let (full, tests) = of(&r, "detox");
    assert!(full);
    assert_eq!(tests, set(&["e2e/login.test.js", "e2e/other.test.js"]));
}

#[test]
fn android_instrumented_manifest_edit_runs_all() {
    let files = [
        ("settings.gradle", "include ':app'\n"),
        ("app/build.gradle", "plugins { id 'com.android.application' }\n"),
        ("app/src/main/AndroidManifest.xml", "<manifest package=\"app\"/>\n"),
        ("app/src/main/java/app/Util.java", "package app;\npublic class Util { public static int v() { return 1; } }\n"),
        ("app/src/androidTest/java/app/UtilTest.java", "package app;\nimport org.junit.Test;\npublic class UtilTest { @Test public void t() { Util.v(); } }\n"),
        ("app/src/androidTest/java/app/OtherTest.java", "package app;\nimport org.junit.Test;\npublic class OtherTest { @Test public void t() { } }\n"),
        ("app/src/test/java/app/UnitTest.java", "package app;\nimport org.junit.Test;\npublic class UnitTest { @Test public void t() { Util.v(); } }\n"),
    ];
    let r = run(&files, &[("app/src/main/java/app/Util.java", "package app;\npublic class Util { public static int v() { return 2; } }\n")]);
    let instr = r.iter().find(|a| a.0.starts_with("android")).unwrap_or_else(|| panic!("no android adapter in {:?}", r.iter().map(|a| &a.0).collect::<Vec<_>>()));
    assert_eq!(instr.2, set(&["app/src/androidTest/java/app/UtilTest.java"]));
    let gradle = r.iter().find(|a| a.0.starts_with("gradle")).unwrap();
    assert_eq!(gradle.2, set(&["app/src/test/java/app/UnitTest.java"]), "gradle `test` must not be handed androidTest classes");
    let r = run(&files, &[("app/src/main/AndroidManifest.xml", "<manifest package=\"app\"><uses-permission/></manifest>\n")]);
    let instr = r.iter().find(|a| a.0.starts_with("android")).unwrap();
    assert!(instr.1, "a manifest edit changes the installed app");
    assert_eq!(instr.2.len(), 2);
}

#[test]
fn patrol_is_detected_from_a_patrol_test_call_without_the_dependency() {
    let files = [
        ("pubspec.yaml", "name: demo\ndependencies:\n  flutter:\n    sdk: flutter\n"),
        ("lib/a.dart", "int a() => 1;\n"),
        ("integration_test/app_test.dart", "import 'package:demo/a.dart';\nvoid main() {\n  patrolTest('x', (tester) async {});\n}\n"),
        ("integration_test/plain_test.dart", "import 'package:demo/a.dart';\nvoid main() {}\n"),
    ];
    let r = run(&files, &[("lib/a.dart", "int a() => 2;\n")]);
    assert_eq!(of(&r, "patrol").1, set(&["integration_test/app_test.dart"]));
    assert_eq!(of(&r, "flutter").1, set(&[]), "plain integration_test files still never reach `flutter test`");
}

/// Real `patrol_cli` (skipped unless `TRIMTEST_PATROL_BIN` names the directory holding `patrol`; `TRIMTEST_DART_BIN` /
/// `TRIMTEST_FLUTTER_BIN` are added to PATH when set). No device is needed: patrol validates `--target` paths first,
/// so a missing second target proves it accepted the command line trimtest builds, repeated `--target` included.
#[test]
fn real_patrol_cli_accepts_the_command_trimtest_builds() {
    let Some(bin) = std::env::var_os("TRIMTEST_PATROL_BIN") else {
        common::skip_or_fail("patrol", "TRIMTEST_PATROL_BIN not set");
        return;
    };
    let mut dirs: Vec<std::path::PathBuf> = vec![bin.into()];
    dirs.extend(["TRIMTEST_DART_BIN", "TRIMTEST_FLUTTER_BIN"].iter().filter_map(std::env::var_os).map(std::path::PathBuf::from));
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    let path = std::env::join_paths(dirs).unwrap();
    // patrol shells out to `flutter` (or PATROL_FLUTTER_COMMAND) before it reads the command line.
    let have_flutter = Command::new("flutter").arg("--version").env("PATH", &path).env("CI", "true").output().map(|o| o.status.success()).unwrap_or(false);
    if !have_flutter {
        common::skip_or_fail("flutter", "no flutter on PATH or in TRIMTEST_FLUTTER_BIN");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in [
        ("pubspec.yaml", "name: demo\nenvironment:\n  sdk: ^3.0.0\ndependencies:\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  patrol: ^4.0.0\npatrol:\n  app_name: Demo\n  android:\n    package_name: a.b\n  ios:\n    bundle_id: a.B\n"),
        ("lib/a.dart", "int a() => 1;\n"),
        ("patrol_test/a_test.dart", "import 'package:demo/a.dart';\nvoid main() {}\n"),
        ("patrol_test/b_test.dart", "import 'package:demo/a.dart';\nvoid main() {}\n"),
    ] {
        write(d.path(), p, c);
    }
    assert!(tm(d.path(), &["record"]).status.success());
    write(d.path(), "lib/a.dart", "int a() => 2;\n");
    let o = tm(d.path(), &["run", "--dry-run"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    let line = text.lines().find(|l| l.contains(" patrol test ")).unwrap_or_else(|| panic!("no patrol command in:\n{text}\n{}", String::from_utf8_lossy(&o.stderr)));
    assert!(line.contains("--target patrol_test/a_test.dart --target patrol_test/b_test.dart"), "{line}");
    // Same argv, but one target no longer exists.
    std::fs::remove_file(d.path().join("patrol_test/b_test.dart")).unwrap();
    let argv: Vec<&str> = line.split(") ").nth(1).unwrap().split_whitespace().collect();
    let out = Command::new(argv[0]).args(&argv[1..]).current_dir(d.path()).env("PATH", &path).env("CI", "true").output().unwrap();
    let all = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(all.contains("patrol_test/b_test.dart does not exist"), "patrol did not validate the targets:\n{all}");
}

#[test]
fn init_suggests_a_map_when_e2e_suites_are_detected() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), ".maestro/a.yaml", "appId: com.x\n---\n- launchApp\n");
    let o = tm(d.path(), &["init"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("end-to-end suites detected: maestro") && out.contains("[map]"), "{out}");
    let plain = tempfile::tempdir().unwrap();
    write(plain.path(), "a.py", "x = 1\n");
    let o = tm(plain.path(), &["init"]);
    assert!(!String::from_utf8_lossy(&o.stdout).contains("[map]"));
}
