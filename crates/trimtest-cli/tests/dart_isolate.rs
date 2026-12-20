//! An isolate runs inside the same VM, on a function passed by reference: `Isolate.spawn` does not start a process,
//! so a test that reaches it keeps its precise dependencies (#85). `Isolate.spawnUri` loads a script the import graph
//! cannot see, and `Process.run` starts a program, so those still depend on every file. Static: no dart needed.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn trimtest(root: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(root).args(args).output().unwrap();
    assert!(o.status.code() != Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// `lib/spawner.dart` holds `body`; `spawner_test` imports it, `math_test` imports only `lib/math.dart`.
fn selected_after_math_edit(body: &str) -> BTreeSet<String> {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "pubspec.yaml", "name: repro\nenvironment:\n  sdk: ^3.0.0\ndev_dependencies:\n  test: ^1.25.0\n");
    write(r, "lib/spawner.dart", body);
    write(r, "lib/math.dart", "int add(int a, int b) => a + b;\n");
    write(r, "test/spawner_test.dart", "import 'package:repro/spawner.dart';\nimport 'package:test/test.dart';\n\nvoid main() => test('twice', () => expect(twice(2), 4));\n");
    write(r, "test/math_test.dart", "import 'package:repro/math.dart';\nimport 'package:test/test.dart';\n\nvoid main() => test('add', () => expect(add(1, 2), 3));\n");
    trimtest(r, &["record"]);
    write(r, "lib/math.dart", "int add(int a, int b) => b + a;\n");
    trimtest(r, &["select", "--paths"]).lines().map(String::from).collect()
}

fn spawner(call: &str) -> String {
    format!("import 'dart:io';\nimport 'dart:isolate';\n\nint twice(int x) => x * 2;\n\nFuture<void> go() async {{\n  {call}\n}}\n\nvoid _run(Object? m) {{}}\n")
}

fn only_math() -> BTreeSet<String> {
    ["test/math_test.dart".to_string()].into()
}

fn both() -> BTreeSet<String> {
    ["test/math_test.dart".to_string(), "test/spawner_test.dart".to_string()].into()
}

/// A comment that mentions a process call does not start one.
#[test]
fn a_comment_naming_a_process_call_is_not_one() {
    let body = format!("// never call Process.run or Isolate.spawnUri here\n/* Process.start('x', []) */\n{}", spawner("await Isolate.spawn(_run, 1);"));
    assert_eq!(selected_after_math_edit(&body), only_math());
}

#[test]
fn isolate_spawn_is_not_a_process() {
    assert_eq!(selected_after_math_edit(&spawner("await Isolate.spawn(_run, 1);")), only_math());
}

#[test]
fn isolate_spawn_uri_still_runs_a_script_the_graph_cannot_see() {
    assert_eq!(selected_after_math_edit(&spawner("await Isolate.spawnUri(Uri.parse('w.dart'), [], null);")), both());
}

#[test]
fn process_run_still_depends_on_every_file() {
    assert_eq!(selected_after_math_edit(&spawner("await Process.run('true', []);")), both());
}
