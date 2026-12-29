//! `exclude_projects` in trimtest.toml leaves whole projects out (issue 150). `ignore` stops tracking files, but the
//! marker files still made `detect` and `check` list every platform folder of a Flutter app as an empty project.
use std::path::Path;
use std::process::{Command, Output};

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d).args(args).output().unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

/// The project names a listing shows, one per line of `detect` or `check`.
fn listed(o: &Output) -> Vec<String> {
    assert!(o.status.success(), "{}", err(o));
    out(o).lines().filter(|l| !l.contains("trimtest.toml")).filter_map(|l| l.split_whitespace().next()).map(String::from).collect()
}

const IGNORE: &str = "ignore = [\"android/**\", \"ios/**\", \"macos/**\"]\n";

/// The layout of the issue: a Flutter app whose platform folders hold Gradle, Ruby and Xcode markers.
fn flutter_app() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    write(p, "pubspec.yaml", "name: app\ndependencies:\n  flutter:\n    sdk: flutter\n");
    write(p, "lib/a.dart", "int a() => 1;\n");
    write(p, "test/a_test.dart", "import 'package:app/a.dart';\nvoid main() { a(); }\n");
    write(p, "android/build.gradle", "\n");
    write(p, "android/settings.gradle", "include ':app'\n");
    for os in ["android", "ios"] {
        write(p, &format!("{os}/Gemfile"), "gem 'fastlane'\ngem 'rspec'\n");
        write(p, &format!("{os}/spec/a_spec.rb"), "describe('a') { }\n");
    }
    for os in ["ios", "macos"] {
        write(p, &format!("{os}/Runner.xcodeproj/project.pbxproj"), "// !$*UTF8*$!\n{ objects = { }; rootObject = 0; }\n");
    }
    d
}

#[test]
fn excluded_projects_are_not_listed_by_detect_or_check() {
    let d = flutter_app();
    write(d.path(), "trimtest.toml", IGNORE);
    let before = listed(&tm(d.path(), &["detect"]));
    for name in ["gradle@android", "ruby@android", "ruby@ios", "xcode@ios/Runner.xcodeproj", "xcode@macos/Runner.xcodeproj"] {
        assert!(before.iter().any(|n| n == name), "{name} is listed without the setting: {before:?}");
    }
    // The list the issue asks for: exact names, and a `*` for the bundle below a folder.
    write(d.path(), "trimtest.toml", &format!("{IGNORE}exclude_projects = [\"gradle@android\", \"ruby@android\", \"ruby@ios\", \"xcode@ios/*\", \"xcode@macos/*\"]\n"));
    for cmd in ["detect", "check"] {
        let o = tm(d.path(), &[cmd]);
        assert_eq!(listed(&o), ["flutter"], "{cmd}");
        assert!(!err(&o).contains("exclude_projects"), "every entry matched a project: {}", err(&o));
    }
}

#[test]
fn a_pattern_is_matched_against_the_whole_name() {
    let d = flutter_app();
    // `*` crosses `/`; a folder name alone is not a project name.
    write(d.path(), "trimtest.toml", &format!("{IGNORE}exclude_projects = [\"*@android\", \"xcode@*\", \"ios\"]\n"));
    let o = tm(d.path(), &["check"]);
    assert_eq!(listed(&o), ["flutter", "ruby@ios"]);
    assert!(err(&o).contains("exclude_projects") && err(&o).contains("`ios`"), "an entry that matches nothing is reported: {}", err(&o));
    assert!(!err(&o).contains("`xcode@*`"), "{}", err(&o));
}

#[test]
fn excluding_every_project_says_so() {
    let d = flutter_app();
    write(d.path(), "trimtest.toml", "exclude_projects = [\"*\"]\n");
    for cmd in ["check", "record", "select"] {
        let o = tm(d.path(), &[cmd]);
        assert!(!o.status.success(), "{cmd}");
        assert!(err(&o).contains("exclude_projects") && err(&o).contains("gradle@android"), "{cmd}: {}", err(&o));
    }
    assert!(out(&tm(d.path(), &["detect"])).contains("exclude_projects"));
}

#[test]
fn a_bad_pattern_is_an_error() {
    let d = flutter_app();
    write(d.path(), "trimtest.toml", "exclude_projects = [\"xcode@[ios\"]\n");
    let o = tm(d.path(), &["check"]);
    assert!(!o.status.success() && err(&o).contains("trimtest.toml") && err(&o).contains("xcode@[ios"), "{}", err(&o));
}

fn two_services(config: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for s in ["api", "legacy"] {
        write(d.path(), &format!("{s}/pyproject.toml"), "[project]\nname='x'\n");
        write(d.path(), &format!("{s}/{s}_util.py"), "def f():\n    return 1\n");
        write(d.path(), &format!("{s}/tests/test_{s}.py"), &format!("from {s}_util import f\n\n\ndef test_f():\n    assert f() == 1\n"));
    }
    write(d.path(), "trimtest.toml", config);
    d
}

fn selection(d: &Path) -> serde_json::Value {
    let o = tm(d, &["select", "--json"]);
    assert!(o.status.success(), "{}", err(&o));
    serde_json::from_slice(&o.stdout).unwrap()
}

/// Leaving a project out must stay visible: a change to one of its files is reported, never silently passed.
#[test]
fn a_change_in_an_excluded_project_is_unobserved_and_the_others_still_select() {
    let d = two_services("exclude_projects = [\"pytest@legacy\"]\n");
    assert!(tm(d.path(), &["record"]).status.success());
    write(d.path(), "legacy/legacy_util.py", "def f():\n    return 2\n");
    write(d.path(), "api/api_util.py", "def f():\n    return 2\n");
    let s = selection(d.path());
    let adapters = s["adapters"].as_array().unwrap();
    assert_eq!(adapters.len(), 1, "{s}");
    assert_eq!(adapters[0]["adapter"], "pytest@api");
    assert_eq!(adapters[0]["selected"][0]["test"], "api/tests/test_api.py");
    assert_eq!(s["unobserved"], serde_json::json!(["legacy/legacy_util.py"]), "{s}");
}

/// Its files may have changed while it was left out, so a project that comes back runs in full.
#[test]
fn a_project_that_is_no_longer_excluded_runs_in_full() {
    let d = two_services("exclude_projects = [\"pytest@legacy\"]\n");
    assert!(tm(d.path(), &["record"]).status.success());
    write(d.path(), "trimtest.toml", "");
    let s = selection(d.path());
    let legacy = s["adapters"].as_array().unwrap().iter().find(|a| a["adapter"] == "pytest@legacy").unwrap();
    assert!(legacy["full"].is_string(), "{s}");
}
