//! A wide change to a SwiftPM package is selected in seconds (issue 132). Static: no Swift toolchain needed.
//!
//! Selection follows a change declaration by declaration, one walk per changed declaration. Every walk used to ask, for
//! each declaration it reached, who mentions each name it declares, whatever the answer was before: a name shared by
//! a hundred declarations was scanned a hundred times per walk, so a 60-file change to a package of 640 test files ran
//! for more than ten minutes where 0.1.8 took seconds. The bound here is far above the fixed time and far below the
//! old one, and a run that exceeds it is killed so a regression fails instead of hanging the suite.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TESTS: usize = 640;
const SOURCES: usize = 100;
const CHANGED: usize = 60;

fn source(i: usize, version: usize) -> String {
    let (next, other) = ((i + 1) % SOURCES, (i + 7) % SOURCES);
    let mut s = format!("public struct Svc{i} {{\n  public init() {{}}\n");
    for m in 0..8 {
        s += &format!("  public func op{m}(_ x: Int) -> Int {{ let a = Svc{next}().op{}(x); return a + Svc{other}().op{m}(x) + {version} }}\n", (m + 1) % 8);
    }
    s + "}\n"
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let s = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).current_dir(root).stdout(Stdio::null()).status().unwrap();
    assert!(s.success(), "git {args:?}");
}

#[test]
fn a_wide_change_to_a_large_package_is_selected_quickly() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    write(
        root,
        "Package.swift",
        "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(name: \"App\", targets: [.target(name: \"App\"), .testTarget(name: \"AppTests\", dependencies: [\"App\"])])\n",
    );
    for i in 0..SOURCES {
        write(root, &format!("Sources/App/Svc{i}.swift"), &source(i, 0));
    }
    for t in 0..TESTS {
        let mut b = format!("import XCTest\n@testable import App\nfinal class T{t}Tests: XCTestCase {{\n");
        for k in 0..3 {
            b += &format!("  func test{k}() {{ XCTAssertEqual(Svc{}().op{k}({t}), Svc{}().op1(1)) }}\n", (t + k) % SOURCES, (t * 3 + k) % SOURCES);
        }
        write(root, &format!("Tests/AppTests/T{t}Tests.swift"), &(b + "}\n"));
    }
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "base"]);
    for i in 0..CHANGED {
        write(root, &format!("Sources/App/Svc{i}.swift"), &source(i, 1));
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "change"]);

    let started = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_trimtest"))
        .args(["select", "--base", "HEAD~1", "--tier", "static", "--paths"])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let out = std::thread::scope(|s| {
        let mut pipe = child.stdout.take().unwrap();
        let reader = s.spawn(move || {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut pipe, &mut text).unwrap();
            text
        });
        while child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(90) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("selecting a {CHANGED}-file change of {TESTS} tests took more than 90 s");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        reader.join().unwrap()
    });
    // Soundness: every test reaches a changed source through the chain of calls, so all of them are selected.
    assert_eq!(out.lines().count(), TESTS, "{out}");
}
