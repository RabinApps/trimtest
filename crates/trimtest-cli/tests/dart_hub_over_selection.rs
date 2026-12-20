//! Issue 109: on a large Flutter app a one-line change selected ~94% of the tests, `explain` showed chains that are not
//! imports, and `.trimtest/last-selection.json` grew to gigabytes. The cause was a hub file (`lib/utils.dart`) that
//! builds URL and format strings with an interpolation: those were read as file paths and widened to `**`, so the hub
//! "read" every changed file and dragged in every test that imports it. Static selection: no Dart or Flutter SDK needed.
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

const PAGES: usize = 60;
const GENERIC: usize = 180;
const HUBS: usize = 40;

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

fn git(root: &Path, args: &[&str]) {
    let o = Command::new("git").arg("-C").arg(root).args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

const UTILS: &str = r#"import 'package:admin/DomainSettings.dart';

String userUrl(String baseUrl, int id) => '$baseUrl/api/users/$id';
String day(int d, int m, int y) => '$d/$m/$y';
String export(String dir) => '$dir/export.csv';
String settingsPath() => '${DomainSettings.host}/settings/${DomainSettings.tenant}';
"#;

const RECORDER_IMPORT: &str = "import 'package:admin/common/sip/sip_call_recorder.dart';\n\n";

const DOMAIN: &str = "class DomainSettings {\n  static const host = 'h';\n  static const tenant = 't';\n  static String url(String p) => '$host/$p/${tenant}';\n}\n";

/// A Flutter app shaped like the report: two hubs full of interpolated strings, many pages and generated tests that
/// reach the hubs through `test/helpers/test_app.dart`, helpers under both `test/helpers` and `lib/test/helpers`.
fn project() -> tempfile::TempDir {
    project_with(true)
}

/// `recorder` adds `lib/common/sip/sip_call_recorder.dart` (it builds a file path at run time, so it may read any data
/// file) and the `DomainSettings` import of it; without it no Dart file reads anything but `fixtures/` and `assets/data/`.
fn project_with(recorder: bool) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(r, "pubspec.yaml", "name: admin\nenvironment:\n  sdk: ^3.0.0\ndependencies:\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  flutter_test:\n    sdk: flutter\n");
    write(r, "lib/utils.dart", UTILS);
    if recorder {
        write(r, "lib/DomainSettings.dart", &format!("{RECORDER_IMPORT}{DOMAIN}"));
        // A recorder that builds its file path at run time (`File('$dir/$name')`), reached from the hub (the #109 follow-up).
        write(r, "lib/common/sip/sip_call_recorder.dart", "import 'dart:io';\n\nString record(String dir, String name) => File('$dir/$name').readAsStringSync();\n");
    } else {
        write(r, "lib/DomainSettings.dart", DOMAIN);
    }
    write(r, "lib/test/helpers/js_stub.dart", "int stub() => 1;\n");
    write(r, "lib/common/tile_container.dart", "import 'package:flutter/widgets.dart';\n\nclass TileContainer extends StatelessWidget {\n  const TileContainer({super.key});\n  @override\n  Widget build(BuildContext c) => const SizedBox();\n}\n");
    write(
        r,
        "lib/loader.dart",
        "import 'dart:io';\n\nString load(String name) => File('fixtures/$name.json').readAsStringSync();\nString other(String dir) => File('$dir/other.json').readAsStringSync();\n",
    );
    write(r, "fixtures/user.json", "{}\n");
    write(r, "assets/data/other.json", "{}\n");
    // Many shared modules that build URLs, all reached through the test helper: every test passes through each one.
    let mut app = String::from("import 'package:admin/utils.dart';\nimport 'package:admin/DomainSettings.dart';\nimport 'package:admin/test/helpers/js_stub.dart';\n");
    for i in 0..HUBS {
        write(r, &format!("lib/hubs/hub_{i}.dart"), &format!("String hub{i}(String baseUrl, int id) => '$baseUrl/hub{i}/$id';\n"));
        app.push_str(&format!("import 'package:admin/hubs/hub_{i}.dart';\n"));
    }
    app.push_str("\nString app() => userUrl('x', stub()) + DomainSettings.host;\n");
    write(r, "test/helpers/test_app.dart", &app);
    for i in 0..PAGES {
        write(r, &format!("lib/pages/page_{i}.dart"), &format!("import 'package:admin/utils.dart';\nimport 'package:admin/DomainSettings.dart';\n\nString page{i}() => userUrl('p', {i}) + DomainSettings.host + '${{DomainSettings.host}}/pages/{i}/${{DomainSettings.tenant}}';\n"));
        write(r, &format!("test/pages/page_{i}_test.dart"), &format!("import 'package:flutter_test/flutter_test.dart';\nimport 'package:admin/pages/page_{i}.dart';\nimport '../helpers/test_app.dart';\n\nvoid main() => test('p', () => expect(page{i}(), isNotEmpty));\n"));
    }
    for i in 0..GENERIC {
        write(
            r,
            &format!("test/gen/g_{i}_test.dart"),
            "import 'package:flutter_test/flutter_test.dart';\nimport '../helpers/test_app.dart';\n\nvoid main() => test('g', () => expect(app(), isNotEmpty));\n",
        );
    }
    for t in ["tile_container_test", "tile_container_coverage_increase_test"] {
        write(r, &format!("test/common/{t}.dart"), "import 'package:flutter_test/flutter_test.dart';\nimport 'package:admin/common/tile_container.dart';\nimport '../helpers/test_app.dart';\n\nvoid main() => test('t', () => expect(const TileContainer(), isNotNull));\n");
    }
    write(r, "test/utils_test.dart", "import 'package:flutter_test/flutter_test.dart';\nimport 'package:admin/utils.dart';\n\nvoid main() => test('u', () => expect(day(1, 2, 3), isNotEmpty));\n");
    write(r, "test/loader_test.dart", "import 'package:flutter_test/flutter_test.dart';\nimport 'package:admin/loader.dart';\n\nvoid main() => test('l', () => expect(load('user'), isNotEmpty));\n");
    git(r, &["init", "-q"]);
    git(r, &["add", "-A"]);
    git(r, &["commit", "-q", "-m", "base"]);
    d
}

fn total() -> usize {
    PAGES + GENERIC + 4
}

fn selected(r: &Path) -> BTreeSet<String> {
    trimtest(r, &["select", "--base", "HEAD", "--paths"]).lines().map(String::from).collect()
}

fn append(r: &Path, rel: &str, text: &str) {
    let p = r.join(rel);
    let old = std::fs::read_to_string(&p).unwrap();
    std::fs::write(p, format!("{old}{text}")).unwrap();
}

fn tests(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

#[test]
fn detects_every_test_of_the_fixture() {
    let d = project();
    let out = trimtest(d.path(), &["detect"]);
    assert!(out.contains(&format!("{} tests", total())) || out.contains(&total().to_string()), "{out}");
}

/// The report's exact case: a leaf widget gains `const int _probe = 1;`.
#[test]
fn a_leaf_edit_selects_only_the_tests_that_import_it() {
    let d = project();
    let r = d.path();
    append(r, "lib/common/tile_container.dart", "const int _probe = 1;\n");
    let got = selected(r);
    assert_eq!(got, tests(&["test/common/tile_container_test.dart", "test/common/tile_container_coverage_increase_test.dart"]), "{} of {} selected", got.len(), total());
}

#[test]
fn an_edited_test_selects_only_itself() {
    let d = project();
    let r = d.path();
    append(r, "test/common/tile_container_coverage_increase_test.dart", "// touched\nconst int _probe = 1;\n");
    assert_eq!(selected(r), tests(&["test/common/tile_container_coverage_increase_test.dart"]));
}

/// Soundness: a change to a hub still reaches every test that imports it, directly or through a helper.
#[test]
fn a_hub_edit_still_selects_every_importer() {
    let d = project();
    let r = d.path();
    append(r, "lib/utils.dart", "const int _probe = 1;\n");
    let got = selected(r);
    // Everything but the loader test (it imports neither hub nor helper).
    assert_eq!(got.len(), total() - 1, "{got:?}");
    assert!(got.contains("test/utils_test.dart") && got.contains("test/pages/page_0_test.dart") && got.contains("test/gen/g_0_test.dart"));
    assert!(!got.contains("test/loader_test.dart"));
}

#[test]
fn explain_does_not_select_an_unrelated_test_and_shows_only_real_import_chains() {
    let d = project();
    let r = d.path();
    append(r, "lib/common/tile_container.dart", "const int _probe = 1;\n");
    selected(r);
    let out: Value = serde_json::from_str(&trimtest(r, &["explain", "test/utils_test.dart", "--json"])).unwrap();
    assert_eq!(out["selected"], false, "{out}");

    git(r, &["checkout", "-q", "--", "."]);
    // After a hub edit every chain is a path of real imports, and never loops back to the changed file.
    append(r, "lib/utils.dart", "const int _probe = 1;\n");
    selected(r);
    let sel: Value = serde_json::from_str(&std::fs::read_to_string(r.join(".trimtest/last-selection.json")).unwrap()).unwrap();
    let mut checked = 0;
    for t in sel["adapters"][0]["selected"].as_array().unwrap() {
        for reason in t["reasons"].as_array().unwrap() {
            let hops: Vec<&str> = reason.as_str().unwrap().split(" -> ").collect();
            assert_eq!(hops[0], "lib/utils.dart", "{reason}");
            let uniq: BTreeSet<&&str> = hops.iter().collect();
            assert_eq!(uniq.len(), hops.len(), "a chain revisits a file: {reason}");
            for w in hops.windows(2) {
                let src = std::fs::read_to_string(r.join(w[1])).unwrap();
                let lib = w[0].strip_prefix("lib/").unwrap_or(w[0]);
                let base = w[0].rsplit('/').next().unwrap();
                assert!(src.contains(&format!("package:admin/{lib}")) || src.contains(base), "{} does not import {}: {reason}", w[1], w[0]);
            }
            checked += 1;
        }
    }
    assert!(checked >= total() - 1, "{checked}");
}

/// The report's 3.2 GB file: a hub edit reaches the most tests, and the stored selection must stay small.
#[test]
fn the_stored_selection_stays_small_and_bounded() {
    let d = project();
    let r = d.path();
    append(r, "lib/utils.dart", "const int _probe = 1;\n");
    selected(r);
    let p = r.join(".trimtest/last-selection.json");
    let len = std::fs::metadata(&p).unwrap().len();
    assert!(len < 2_000_000, "last-selection.json is {len} bytes");
    let sel: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    for t in sel["adapters"][0]["selected"].as_array().unwrap() {
        assert!(t["reasons"].as_array().unwrap().len() <= 20, "{t}");
    }
}

/// Soundness of the narrower read globs: a data file a Dart file names through an interpolation selects the tests that
/// import its reader, and no others (without a run-time-path reader elsewhere in the app).
#[test]
fn a_fixture_read_through_an_interpolation_still_selects_its_reader() {
    let d = project_with(false);
    let r = d.path();
    write(r, "fixtures/user.json", "{\"a\":1}\n");
    assert_eq!(selected(r), tests(&["test/loader_test.dart"]));
    git(r, &["checkout", "-q", "--", "."]);
    write(r, "assets/data/other.json", "{\"a\":1}\n");
    assert_eq!(selected(r), tests(&["test/loader_test.dart"]));
}

/// The recorder (legitimately) may read any data file, so a data change also selects every test that imports it,
/// directly or transitively: here `DomainSettings` is imported by the hub, the pages and the shared test helper.
#[test]
fn a_run_time_path_reader_widens_a_data_change_to_its_importers() {
    let d = project();
    let r = d.path();
    write(r, "fixtures/user.json", "{\"a\":1}\n");
    let got = selected(r);
    assert!(got.contains("test/loader_test.dart") && got.contains("test/utils_test.dart"), "{} selected", got.len());
    assert!(got.contains("test/pages/page_0_test.dart") && got.contains("test/gen/g_0_test.dart"));
    // Every test of this fixture reaches the recorder (the loader test through its own read).
    assert_eq!(got.len(), total(), "{} of {} selected", got.len(), total());
    assert!(got.len() > 1);
}
