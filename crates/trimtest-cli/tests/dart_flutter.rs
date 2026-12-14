//! Dart and Flutter through their real runners. Each test skips when its tool is missing: `dart` on PATH (or
//! `TRIMTEST_DART_BIN=/path/to/dart-sdk/bin`), `flutter` on PATH (or `TRIMTEST_FLUTTER_BIN=/path/to/flutter/bin`).
//! Both download packages from pub.dev on first use.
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
    let mut dirs: Vec<std::path::PathBuf> = ["TRIMTEST_DART_BIN", "TRIMTEST_FLUTTER_BIN"].iter().filter_map(std::env::var_os).map(std::path::PathBuf::from).collect();
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(dirs).unwrap()
}

fn have(tool: &str) -> bool {
    trimtest_core::proc::command(&[tool.to_string(), "--version".to_string()], Path::new(".")).env("PATH", path_env()).env("CI", "true").output().map(|o| o.status.success()).unwrap_or(false)
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).env("PATH", path_env()).env("CI", "true").env("FLUTTER_SUPPRESS_ANALYTICS", "true").arg("--root").arg(d).args(args).output().unwrap()
}

fn selected(d: &Path) -> BTreeSet<String> {
    let o = tm(d, &["select", "--paths"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const A: &str = "import 'b.dart';\n\nconst limit = 5;\n\nint used(int x) {\n  return x + limit;\n}\n\nint viaB() {\n  return other();\n}\n";
const B: &str = "int other() => 7;\n";

/// Record both tests, then check what an edit to code one test never ran selects.
fn check(d: &Path, test_import: &str) {
    write(d, "lib/a.dart", A);
    write(d, "lib/b.dart", B);
    write(d, "test/a_test.dart", &format!("import '{test_import}';\nimport 'package:PKG/a.dart';\nvoid main() {{ test('a', () {{ expect(used(1), 6); }}); }}\n").replace("PKG", &pkg_of(d)));
    write(d, "test/b_test.dart", &format!("import '{test_import}';\nimport 'package:PKG/b.dart';\nvoid main() {{ test('b', () {{ expect(other(), 7); }}); }}\n").replace("PKG", &pkg_of(d)));
    let o = tm(d, &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("2 measured"), "both test units must be measured:\n{text}");
    // `a_test` imports `a.dart`, which imports `b.dart`, but never runs anything in it.
    write(d, "lib/b.dart", "int other() => 8;\n");
    assert_eq!(selected(d), set(&["test/b_test.dart"]));
    write(d, "lib/b.dart", B);
    // `viaB` is in the same file as `used` but no test calls it: function-level, not just file-level.
    write(d, "lib/a.dart", &A.replace("return other();", "return other() + 1;"));
    assert_eq!(selected(d), set(&[]), "a function no test ran");
    // Code a test does run is still selected.
    write(d, "lib/a.dart", &A.replace("x + limit", "x + limit + 0"));
    assert_eq!(selected(d), set(&["test/a_test.dart"]));
}

fn pkg_of(d: &Path) -> String {
    let spec = std::fs::read_to_string(d.join("pubspec.yaml")).unwrap();
    spec.lines().next().unwrap().trim_start_matches("name:").trim().to_string()
}

#[test]
fn dart_recording_with_real_dart_test() {
    if !have("dart") {
        common::skip_or_fail("dart", "dart not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pubspec.yaml", "name: dpk\nenvironment:\n  sdk: ^3.0.0\ndev_dependencies:\n  test: ^1.25.0\n");
    let o = Command::new("dart").arg("pub").arg("get").current_dir(d.path()).env("PATH", path_env()).output().unwrap();
    if !o.status.success() {
        common::skip_or_fail("dart", &format!("dart pub get failed (no network?): {}", String::from_utf8_lossy(&o.stderr)));
        return;
    }
    check(d.path(), "package:test/test.dart");
}

#[test]
fn flutter_recording_with_real_flutter_test() {
    if !have("flutter") {
        common::skip_or_fail("flutter", "flutter not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pubspec.yaml", "name: fpk\nenvironment:\n  sdk: ^3.0.0\ndependencies:\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  flutter_test:\n    sdk: flutter\n");
    let o = Command::new("flutter").arg("pub").arg("get").current_dir(d.path()).env("PATH", path_env()).env("CI", "true").output().unwrap();
    if !o.status.success() {
        common::skip_or_fail("flutter", &format!("flutter pub get failed (no network?): {}", String::from_utf8_lossy(&o.stderr)));
        return;
    }
    check(d.path(), "package:flutter_test/flutter_test.dart");
}

const WIDGETS: &str = "import 'package:flutter/material.dart';\n\nclass Counter extends StatelessWidget {\n  const Counter({super.key, required this.n});\n  final int n;\n\n  @override\n  Widget build(BuildContext context) {\n    return Text('count $n', textDirection: TextDirection.ltr);\n  }\n}\n\nclass Unused extends StatelessWidget {\n  const Unused({super.key});\n\n  @override\n  Widget build(BuildContext context) {\n    return const Text('never pumped', textDirection: TextDirection.ltr);\n  }\n\n  String label() => 'unused';\n}\n";

#[test]
fn flutter_recording_with_testwidgets() {
    if !have("flutter") {
        common::skip_or_fail("flutter", "flutter not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    write(d, "pubspec.yaml", "name: wpk\nenvironment:\n  sdk: ^3.0.0\ndependencies:\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  flutter_test:\n    sdk: flutter\n");
    let o = Command::new("flutter").arg("pub").arg("get").current_dir(d).env("PATH", path_env()).env("CI", "true").output().unwrap();
    if !o.status.success() {
        common::skip_or_fail("flutter", &format!("flutter pub get failed (no network?): {}", String::from_utf8_lossy(&o.stderr)));
        return;
    }
    write(d, "lib/widgets.dart", WIDGETS);
    write(d, "lib/other.dart", "int other() => 7;\n");
    write(d, "test/counter_test.dart", "import 'package:flutter_test/flutter_test.dart';\nimport 'package:wpk/widgets.dart';\n\nvoid main() {\n  testWidgets('counter', (tester) async {\n    await tester.pumpWidget(const Counter(n: 3));\n    expect(find.text('count 3'), findsOneWidget);\n  });\n}\n");
    write(d, "test/other_test.dart", "import 'package:flutter_test/flutter_test.dart';\nimport 'package:wpk/other.dart';\n\nvoid main() { test('o', () { expect(other(), 7); }); }\n");
    let o = tm(d, &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("2 measured"), "both test units must be measured:\n{text}");
    // A widget and a method the pumped tree never builds or calls.
    write(d, "lib/widgets.dart", &WIDGETS.replace("'never pumped'", "'still never pumped'"));
    assert_eq!(selected(d), set(&[]), "unexecuted widget build");
    write(d, "lib/widgets.dart", &WIDGETS.replace("=> 'unused'", "=> 'unused2'"));
    assert_eq!(selected(d), set(&[]), "unexecuted method");
    // The widget the test pumps.
    write(d, "lib/widgets.dart", &WIDGETS.replace("'count $n'", "'count: $n'"));
    assert_eq!(selected(d), set(&["test/counter_test.dart"]), "pumped widget");
}

/// #85: a test whose code starts an isolate is recorded with what it ran, not with every project file, and the
/// isolate's own code is still measured.
fn isolate_records_only_what_ran(d: &Path, pkg: &str, test_import: &str) {
    write(d, "lib/spawner.dart", "import 'dart:isolate';\n\nint twice(int x) => x * 2;\n\nFuture<int> twiceInIsolate(int x) async {\n  final port = ReceivePort();\n  await Isolate.spawn(_run, [port.sendPort, x]);\n  final r = await port.first as int;\n  port.close();\n  return r;\n}\n\nvoid _run(List<Object> args) {\n  (args[0] as SendPort).send(twice(args[1] as int));\n}\n");
    write(d, "lib/math.dart", "int add(int a, int b) => a + b;\n");
    write(d, "test/spawner_test.dart", &format!("import 'package:{pkg}/spawner.dart';\nimport '{test_import}';\n\nvoid main() => test('twice', () async => expect(await twiceInIsolate(2), 4));\n"));
    write(d, "test/math_test.dart", &format!("import 'package:{pkg}/math.dart';\nimport '{test_import}';\n\nvoid main() => test('add', () => expect(add(1, 2), 3));\n"));
    let o = tm(d, &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("2 measured"), "{text}");
    let map = std::fs::read_to_string(d.join(".trimtest/map.json")).unwrap();
    assert!(!text.contains("starts other processes"), "{text}");
    assert!(!map.contains("trimtest:any"), "no broad marker: {map}");
    write(d, "lib/math.dart", "int add(int a, int b) => b + a;\n");
    assert_eq!(selected(d), set(&["test/math_test.dart"]));
    // The code that ran inside the isolate is still measured.
    write(d, "lib/spawner.dart", &std::fs::read_to_string(d.join("lib/spawner.dart")).unwrap().replace("x * 2", "x + x"));
    assert!(selected(d).contains("test/spawner_test.dart"));
}

#[test]
fn dart_isolate_spawn_records_only_what_ran() {
    if !have("dart") {
        common::skip_or_fail("dart", "dart not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pubspec.yaml", "name: dpk\nenvironment:\n  sdk: ^3.0.0\ndev_dependencies:\n  test: ^1.25.0\n");
    let o = Command::new("dart").arg("pub").arg("get").current_dir(d.path()).env("PATH", path_env()).output().unwrap();
    if !o.status.success() {
        common::skip_or_fail("dart", &format!("dart pub get failed (no network?): {}", String::from_utf8_lossy(&o.stderr)));
        return;
    }
    isolate_records_only_what_ran(d.path(), "dpk", "package:test/test.dart");
}

/// The same check under `flutter test --coverage`, which runs tests in `flutter_tester` and collects lcov itself.
#[test]
fn flutter_isolate_spawn_records_only_what_ran() {
    if !have("flutter") {
        common::skip_or_fail("flutter", "flutter not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pubspec.yaml", "name: fpk\nenvironment:\n  sdk: ^3.0.0\ndependencies:\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  flutter_test:\n    sdk: flutter\n");
    let o = Command::new("flutter").arg("pub").arg("get").current_dir(d.path()).env("PATH", path_env()).env("CI", "true").output().unwrap();
    if !o.status.success() {
        common::skip_or_fail("flutter", &format!("flutter pub get failed (no network?): {}", String::from_utf8_lossy(&o.stderr)));
        return;
    }
    isolate_records_only_what_ran(d.path(), "fpk", "package:flutter_test/flutter_test.dart");
}
