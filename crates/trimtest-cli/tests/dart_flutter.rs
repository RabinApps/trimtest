//! Dart and Flutter through their real runners. Each test skips when its tool is missing: `dart` on PATH (or
//! `TRIMTEST_DART_BIN=/path/to/dart-sdk/bin`), `flutter` on PATH (or `TRIMTEST_FLUTTER_BIN=/path/to/flutter/bin`).
//! Both download packages from pub.dev on first use.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn path_env() -> std::ffi::OsString {
    let mut dirs: Vec<std::path::PathBuf> = ["TRIMTEST_DART_BIN", "TRIMTEST_FLUTTER_BIN"].iter().filter_map(|k| std::env::var_os(k)).map(std::path::PathBuf::from).collect();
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
        eprintln!("skipping: dart not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pubspec.yaml", "name: dpk\nenvironment:\n  sdk: ^3.0.0\ndev_dependencies:\n  test: ^1.25.0\n");
    let o = Command::new("dart").arg("pub").arg("get").current_dir(d.path()).env("PATH", path_env()).output().unwrap();
    if !o.status.success() {
        eprintln!("skipping: dart pub get failed (no network?): {}", String::from_utf8_lossy(&o.stderr));
        return;
    }
    check(d.path(), "package:test/test.dart");
}

#[test]
fn flutter_recording_with_real_flutter_test() {
    if !have("flutter") {
        eprintln!("skipping: flutter not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pubspec.yaml", "name: fpk\nenvironment:\n  sdk: ^3.0.0\ndependencies:\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  flutter_test:\n    sdk: flutter\n");
    let o = Command::new("flutter").arg("pub").arg("get").current_dir(d.path()).env("PATH", path_env()).env("CI", "true").output().unwrap();
    if !o.status.success() {
        eprintln!("skipping: flutter pub get failed (no network?): {}", String::from_utf8_lossy(&o.stderr));
        return;
    }
    check(d.path(), "package:flutter_test/flutter_test.dart");
}
