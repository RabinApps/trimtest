//! Regression tests for runner correctness: command lines, runner prefixes, exit codes.
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn tm(d: &Path, args: &[&str]) -> Output {
    bin().arg("--root").arg(d).args(args).output().unwrap()
}

fn record(d: &Path) {
    let out = tm(d, &["record"]);
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    record(d.path());
    d
}

/// The `$ (cd ..) cmd` lines `run --dry-run` prints.
fn commands(d: &Path, args: &[&str]) -> Vec<String> {
    let mut a = vec!["run", "--dry-run"];
    a.extend(args);
    let out = tm(d, &a);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.starts_with("$ ")).map(String::from).collect()
}

fn git(d: &Path, args: &[&str]) {
    let o = Command::new("git").args(["-c", "user.email=a@b.c", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).current_dir(d).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn selected(d: &Path) -> BTreeSet<String> {
    let out = tm(d, &["select", "--paths"]);
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

const PY: &[(&str, &str)] = &[
    ("pyproject.toml", "[project]\nname='x'\n"),
    ("pkg/__init__.py", ""),
    ("pkg/util.py", "def f():\n    return 1\n"),
    ("tests/test_a.py", "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n"),
];

#[test]
fn maven_modules_build_their_dependencies_and_use_declared_class_names() {
    let d = repo(&[
        ("pom.xml", "<project><modules><module>core</module><module>app</module></modules></project>"),
        ("core/pom.xml", "<project/>"),
        ("core/src/main/java/core/A.java", "package core;\npublic class A { public static int v() { return 1; } }\n"),
        ("app/pom.xml", "<project/>"),
        // File name differs from the class it declares; a nested JUnit 5 class follows.
        ("app/src/test/java/app/Tests.java", "package app;\nimport core.A;\nclass RealName { @Test void t() { A.v(); } }\n"),
    ]);
    write(d.path(), "core/src/main/java/core/A.java", "package core;\npublic class A { public static int v() { return 2; } }\n");
    let cmds = commands(d.path(), &[]);
    let line = cmds.iter().find(|c| c.contains("mvn")).expect("maven command");
    assert!(line.contains("-pl app -am"), "{line}");
    assert!(line.contains("-Dtest=app.RealName,app.RealName$*"), "{line}");
}

#[test]
fn gradle_uses_source_set_tasks_and_project_dir_overrides() {
    let d = repo(&[
        ("settings.gradle", "include ':x'\nproject(':x').projectDir = file('modules/x')\n"),
        ("build.gradle", "plugins { id 'java' }\n"),
        ("modules/x/src/main/java/x/A.java", "package x;\npublic class A { }\n"),
        ("modules/x/src/test/java/x/ATest.java", "package x;\nclass ATest { @Test void t() { new A(); } }\n"),
        ("modules/x/src/integrationTest/java/x/AIT.java", "package x;\nclass AIT { @Test void t() { new A(); } }\n"),
    ]);
    write(d.path(), "modules/x/src/main/java/x/A.java", "package x;\npublic class A { int v; }\n");
    let cmds = commands(d.path(), &[]);
    assert!(cmds.iter().any(|c| c.contains(":x:test --tests x.ATest*")), "{cmds:?}");
    assert!(cmds.iter().any(|c| c.contains(":x:integrationTest --tests x.AIT*")), "{cmds:?}");
    // Gradle's file watcher can miss an edit made right after a build and run stale classes, so every
    // Gradle command turns it off.
    assert!(cmds.iter().all(|c| c.contains("-Dorg.gradle.vfs.watch=false")), "{cmds:?}");
}

#[test]
fn playwright_paths_are_regex_escaped() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"@playwright/test":"1"}}"#),
        ("playwright.config.ts", "import path from 'path';\nexport default { testDir: path.join(__dirname, 'e2e') };\n"),
        ("e2e/[id].spec.ts", "import { test } from '@playwright/test';\ntest('a', async () => {});\n"),
    ]);
    write(d.path(), "e2e/[id].spec.ts", "import { test } from '@playwright/test';\ntest('a', async () => { /* x */ let y = 1; });\n");
    let cmds = commands(d.path(), &[]);
    assert!(cmds.iter().any(|c| c.contains(r"e2e/\[id\]\.spec\.ts")), "{cmds:?}");
}

#[test]
fn vitest_ignores_helpers_under_tests_dirs() {
    let d = repo(&[
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("src/__tests__/helpers.ts", "export const h = 1;\n"),
        ("src/a.test.ts", "import { h } from './__tests__/helpers';\nimport { test } from 'vitest';\ntest('a', () => h);\n"),
    ]);
    std::fs::write(d.path().join("src/__tests__/helpers.ts"), "export const h = 2;\n").unwrap();
    assert_eq!(selected(d.path()), ["src/a.test.ts".to_string()].into_iter().collect());
}

/// zod keeps a `pnpm-lock.yaml` and declares another package manager; `pnpm exec` exits at once there, so every
/// test failed to start and nothing could be recorded.
#[test]
fn declared_package_manager_wins_over_the_lockfile() {
    let launcher = |pkg: &str, lock: &str, toml: Option<&str>| {
        let d = repo(&[
            (lock, "lockfileVersion: 9\n"),
            ("package.json", pkg),
            ("src/a.ts", "export const a = 1;\n"),
            ("src/a.test.ts", "import { a } from './a';\nimport { test } from 'vitest';\ntest('a', () => a);\n"),
        ]);
        if let Some(toml) = toml {
            write(d.path(), "trimtest.toml", toml);
        }
        std::fs::write(d.path().join("src/a.ts"), "export const a = 2;\n").unwrap();
        let cmds = commands(d.path(), &[]);
        let cmd = cmds.iter().find(|c| c.contains("vitest run")).unwrap_or_else(|| panic!("{cmds:?}"));
        cmd.split(" vitest run").next().unwrap().rsplit(") ").next().unwrap().trim_start_matches("$ ").to_string()
    };
    let dev = r#"{"devDependencies":{"vitest":"1"}"#;
    // A manager trimtest has no launcher for: never the lockfile's, which refuses to run here.
    assert_eq!(launcher(&format!(r#"{dev},"packageManager":"nub@0.11.6"}}"#), "pnpm-lock.yaml", None), "npx");
    assert_eq!(launcher(&format!(r#"{dev},"packageManager":"npm@11.0.0"}}"#), "yarn.lock", None), "npx");
    // A known one, also against another manager's lockfile, with a hash, and in `devEngines`.
    assert_eq!(launcher(&format!(r#"{dev},"packageManager":"yarn@4.5.0+sha512.abc"}}"#), "pnpm-lock.yaml", None), "yarn");
    assert_eq!(launcher(&format!(r#"{dev},"packageManager":"pnpm@10.1.0"}}"#), "yarn.lock", None), "pnpm exec");
    assert_eq!(launcher(&format!(r#"{dev},"devEngines":{{"packageManager":{{"name":"bun"}}}}}}"#), "pnpm-lock.yaml", None), "bunx");
    // No declaration: the lockfile decides, as before. `[runner]` still wins over both.
    assert_eq!(launcher(&format!("{dev}}}"), "pnpm-lock.yaml", None), "pnpm exec");
    assert_eq!(launcher(&format!(r#"{dev},"packageManager":"nub@0.11.6"}}"#), "pnpm-lock.yaml", Some("[runner]\njs = \"nub exec --node\"\n")), "nub exec --node");
}

/// The declaration of the workspace root counts for a member that has none of its own.
#[test]
fn declared_package_manager_is_read_from_the_workspace_root() {
    let d = repo(&[
        ("pnpm-lock.yaml", "lockfileVersion: 9\n"),
        ("package.json", r#"{"packageManager":"nub@0.11.6","workspaces":["web"]}"#),
        ("web/package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("web/src/a.ts", "export const a = 1;\n"),
        ("web/src/a.test.ts", "import { a } from './a';\nimport { test } from 'vitest';\ntest('a', () => a);\n"),
    ]);
    std::fs::write(d.path().join("web/src/a.ts"), "export const a = 2;\n").unwrap();
    let cmds = commands(d.path(), &[]);
    assert!(cmds.iter().any(|c| c.contains("npx vitest run")) && !cmds.iter().any(|c| c.contains("pnpm")), "{cmds:?}");
}

#[test]
fn runner_prefix_comes_from_lockfiles_or_config() {
    let mut files = PY.to_vec();
    files.push(("uv.lock", "version = 1\n"));
    let d = repo(&files);
    std::fs::write(d.path().join("pkg/util.py"), "def f():\n    return 2\n").unwrap();
    // uv.lock is a full-run trigger too; the point here is the launcher.
    let cmds = commands(d.path(), &[]);
    assert!(cmds.iter().any(|c| c.contains("uv run pytest")), "{cmds:?}");

    let d = repo(&[
        ("pnpm-lock.yaml", "lockfileVersion: 9\n"),
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("src/a.ts", "export const a = 1;\n"),
        ("src/a.test.ts", "import { a } from './a';\nimport { test } from 'vitest';\ntest('a', () => a);\n"),
    ]);
    std::fs::write(d.path().join("src/a.ts"), "export const a = 2;\n").unwrap();
    assert!(commands(d.path(), &[]).iter().any(|c| c.contains("pnpm exec vitest run")));

    write(d.path(), "trimtest.toml", "[runner]\nvitest = \"bunx\"\n");
    assert!(commands(d.path(), &[]).iter().any(|c| c.contains("bunx vitest run")));
}

#[test]
fn extra_test_globs_and_import_roots_come_from_config() {
    let d = repo(&[
        ("pyproject.toml", "[project]\nname='x'\n"),
        ("trimtest.toml", "tests = [\"checks/check_*.py\"]\nimport_roots = [\"vendor_src\"]\n"),
        ("vendor_src/shared/helper.py", "def h():\n    return 1\n"),
        ("checks/check_a.py", "from shared.helper import h\n\ndef check_a():\n    assert h() == 1\n"),
    ]);
    std::fs::write(d.path().join("vendor_src/shared/helper.py"), "def h():\n    return 2\n").unwrap();
    assert_eq!(selected(d.path()), ["checks/check_a.py".to_string()].into_iter().collect());
}

#[test]
fn rust_test_targets_features_and_vendored_crates() {
    let d = repo(&[
        ("Cargo.toml", "[package]\nname = \"mycrate\" # comment\nversion = \"0.1.0\"\nautotests = false\n\n[[test]]\nname = \"slow\"\npath = \"it/slow.rs\"\nrequired-features = [\"big\"]\n\n[features]\nbig = []\n"),
        ("src/lib.rs", "pub fn f() -> i32 { 1 }\n"),
        ("it/slow.rs", "use mycrate::f;\n#[test]\nfn t() { assert_eq!(f(), 1); }\n"),
        ("tests/ignored.rs", "#[test]\nfn nope() {}\n"),
        ("vendor/dep/Cargo.toml", "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n"),
        ("vendor/dep/src/lib.rs", "pub fn d() {}\n"),
    ]);
    std::fs::write(d.path().join("src/lib.rs"), "pub fn f() -> i32 { 2 }\n").unwrap();
    let cmds = commands(d.path(), &[]);
    assert!(cmds.iter().any(|c| c.contains("cargo test -p mycrate --test slow --features big")), "{cmds:?}");
    assert!(!cmds.iter().any(|c| c.contains("-p dep")), "vendored crates are not part of the project");
}

#[test]
fn selected_tests_that_cannot_be_run_are_reported_with_exit_code_3() {
    let d = repo(&[
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/a\"]\n"),
        ("crates/a/Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("crates/a/src/lib.rs", "pub fn f() {}\n"),
        // Inline tests in a file that no Cargo package owns.
        ("scripts/tool.rs", "#[test]\nfn t() {}\n"),
    ]);
    std::fs::write(d.path().join("scripts/tool.rs"), "#[test]\nfn t() { let _ = 1; }\n").unwrap();
    let out = tm(d.path(), &["run"]);
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be run"));
}

#[test]
fn exit_codes_and_failed_tests_are_remembered_per_baseline() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for (f, c) in PY {
        write(p, f, c);
    }
    write(p, "tests/test_b.py", "def test_b():\n    pass\n");
    write(p, "trimtest.toml", "[runner]\npython = \"false\"\n"); // `false pytest ...` exits 1
    git(p, &["init", "-q"]);
    git(p, &["add", "-A"]);
    git(p, &["commit", "-qm", "c1"]);
    record(p);
    write(p, "pkg/util.py", "def f():\n    return 2\n");
    let out = tm(p, &["run"]);
    assert_eq!(out.status.code(), Some(1));
    // The failure is remembered: test_b did not change but ... only test_a was run and failed.
    write(p, "pkg/util.py", "def f():\n    return 1\n");
    let sel = tm(p, &["select"]);
    assert!(String::from_utf8_lossy(&sel.stdout).contains("failed last run"), "{}", String::from_utf8_lossy(&sel.stdout));
    // A new baseline (different commit) keeps the failure: it is cleared only when the test passes.
    git(p, &["commit", "-qam", "c2", "--allow-empty"]);
    git(p, &["commit", "-q", "--allow-empty", "-m", "c3"]);
    record(p);
    let sel = tm(p, &["select"]);
    assert!(String::from_utf8_lossy(&sel.stdout).contains("failed last run"), "{}", String::from_utf8_lossy(&sel.stdout));
}

#[test]
fn runner_that_cannot_start_counts_as_failure_and_is_remembered() {
    let d = tempfile::tempdir().unwrap();
    for (f, c) in PY {
        write(d.path(), f, c);
    }
    write(d.path(), "trimtest.toml", "[runner]\npython = \"definitely-not-installed-xyz\"\n");
    record(d.path());
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    let out = tm(d.path(), &["run"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("failed to start"));
    let failed = std::fs::read_to_string(d.path().join(".trimtest/lastfailed.json")).unwrap();
    assert!(failed.contains("tests/test_a.py"), "{failed}");
}

#[test]
fn corrupt_maps_are_treated_as_missing() {
    let d = repo(PY);
    std::fs::write(d.path().join(".trimtest/map.json"), "{ not json").unwrap();
    let out = tm(d.path(), &["select"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("corrupt"));
    assert!(String::from_utf8_lossy(&out.stdout).contains("FULL RUN"));
    record(d.path()); // rebuilds it
    assert!(selected(d.path()).is_empty());
}

#[test]
fn long_selections_are_split_into_batches() {
    let mut files: Vec<(String, String)> =
        vec![("pyproject.toml".into(), "[project]\nname='x'\n".into()), ("pkg/__init__.py".into(), "".into()), ("pkg/util.py".into(), "def f():\n    return 1\n".into())];
    for i in 0..250 {
        files.push((format!("tests/test_{i:03}.py"), "from pkg.util import f\n\ndef test_f():\n    assert f() == 1\n".into()));
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in &files {
        write(d.path(), p, c);
    }
    record(d.path());
    write(d.path(), "pkg/util.py", "def f():\n    return 2\n");
    let cmds = commands(d.path(), &[]);
    assert_eq!(cmds.len(), 3, "250 tests -> batches of 100: {}", cmds.len());
    assert!(cmds.iter().all(|c| c.matches("tests/test_").count() <= 100));
}

#[test]
fn interrupted_coverage_recording_resumes() {
    let ok = |m: &str| trimtest_core::proc::command(&["python3".to_string(), "-c".to_string(), format!("import {m}")], std::path::Path::new(".")).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok("pytest") || !ok("coverage") {
        common::skip_or_fail("python", "python3 with pytest and coverage not available");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (f, c) in PY {
        write(d.path(), f, c);
    }
    write(d.path(), "tests/test_z.py", "def test_z():\n    assert False\n");
    let out = tm(d.path(), &["record", "--coverage"]);
    assert!(!out.status.success(), "a failing unit aborts a strict recording");
    assert!(d.path().join(".trimtest/rec-progress.json").exists(), "finished measurements are saved");
    assert!(!d.path().join(".trimtest/map.json").exists(), "but the baseline is not replaced");
    write(d.path(), "tests/test_z.py", "def test_z():\n    assert True\n");
    let out = tm(d.path(), &["record", "--coverage"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("recording still valid"), "{}", String::from_utf8_lossy(&out.stdout));
}
