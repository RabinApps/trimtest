//! Kotlin with Kotest specs. Kotest declares its tests in the class header (`class UserSpec : FunSpec({ ... })`),
//! not with a JUnit annotation, so trimtest must read the spec's base class to know it is a test.
//!
//! The first test needs no tools. The second runs real Gradle with JaCoCo and Kotest; it skips when `gradle` is not
//! on PATH (set `TRIMTEST_GRADLE_BIN=/path/to/gradle/bin`) and fails only under `TRIMTEST_REQUIRE_TOOLS=gradle`.
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    d
}

fn selected(d: &Path) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d).args(["select", "--paths"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const USER_KT: &str = "package com.acme\n\nclass User(val name: String) {\n    fun greet() = \"hi $name\"\n}\n";

const SPEC_KT: &str = "package com.acme\n\nimport io.kotest.core.spec.style.FunSpec\nimport io.kotest.matchers.shouldBe\n\nclass UserSpec : FunSpec({\n    test(\"greets\") {\n        User(\"a\").greet() shouldBe \"hi a\"\n    }\n})\n";

/// A changed class selects the Kotest spec that uses it; a plain test-folder class that uses it is not a test.
#[test]
fn kotest_spec_is_selected_when_the_class_it_tests_changes() {
    let d = repo(&[
        ("build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"),
        ("src/main/kotlin/com/acme/User.kt", USER_KT),
        ("src/test/kotlin/com/acme/UserSpec.kt", SPEC_KT),
        ("src/test/kotlin/com/acme/Fixtures.kt", "package com.acme\n\nclass Fixtures {\n    fun user() = User(\"a\")\n}\n"),
    ]);
    assert_eq!(selected(d.path()), set(&[]), "unchanged tree selects nothing");
    write(d.path(), "src/main/kotlin/com/acme/User.kt", &USER_KT.replace("\"hi $name\"", "\"hello $name\""));
    assert_eq!(selected(d.path()), set(&["src/test/kotlin/com/acme/UserSpec.kt"]), "the spec uses User; Fixtures is not a test");
}

/// Java and Kotlin share one JVM target: a newer JDK on the PATH otherwise makes `compileJava` and `compileKotlin` disagree.
const GRADLE_BUILD: &str = "plugins { kotlin(\"jvm\") version \"2.2.21\" }\nrepositories { mavenCentral() }\njava { sourceCompatibility = JavaVersion.VERSION_17; targetCompatibility = JavaVersion.VERSION_17 }\nkotlin { compilerOptions { jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17) } }\ndependencies {\n    testImplementation(\"io.kotest:kotest-runner-junit5:5.9.1\")\n    testImplementation(\"io.kotest:kotest-assertions-core:5.9.1\")\n}\ntasks.test { useJUnitPlatform() }\n";

/// Path with the optional Gradle bin directory first.
fn path_env() -> std::ffi::OsString {
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("TRIMTEST_GRADLE_BIN").map(std::path::PathBuf::from).into_iter().collect();
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(dirs).unwrap()
}

/// Kotlin 2.0.x needs Java 17 on macOS; the same lookup as the Gradle/Maven tests.
fn java_home() -> Option<std::path::PathBuf> {
    if cfg!(target_os = "macos") {
        let out = Command::new("/usr/libexec/java_home").arg("-v").arg("17").output().ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !s.is_empty() {
            return Some(std::path::PathBuf::from(s));
        }
    }
    std::env::var_os("JAVA_HOME").map(std::path::PathBuf::from)
}

/// Real Gradle: record with JaCoCo, break `User.greet`, expect the Kotest spec to be selected and its run to fail.
#[test]
fn kotest_recording_with_real_gradle_selects_the_spec_and_the_run_fails() {
    let ok = Command::new("gradle").arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok {
        common::skip_or_fail("gradle", "gradle not on PATH (set TRIMTEST_GRADLE_BIN)");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (p, c) in
        [("settings.gradle.kts", "rootProject.name = \"demo\"\n"), ("build.gradle.kts", GRADLE_BUILD), ("src/main/kotlin/com/acme/User.kt", USER_KT), ("src/test/kotlin/com/acme/UserSpec.kt", SPEC_KT)]
    {
        write(d.path(), p, c);
    }
    let run = |args: &[&str]| {
        let mut cmd = bin();
        // No Gradle daemon. On the Windows runner this test hung until CI's timeout, and the suspected cause is a daemon
        // that keeps the captured output pipe open. Not confirmed: CI's diagnostic step checks it. The test needs only the
        // build's result, not a warm daemon.
        cmd.env("PATH", path_env()).env("GRADLE_OPTS", "-Dorg.gradle.daemon=false").arg("--root").arg(d.path()).args(args);
        if let Some(jh) = java_home() {
            cmd.env("JAVA_HOME", jh);
        }
        cmd.output().unwrap()
    };
    let o = run(&["record", "--coverage"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // Static selection alone links the spec to User.kt, so check that JaCoCo's result was kept.
    let map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join(".trimtest/map.json")).unwrap()).unwrap();
    let files = &map["rec"]["gradle"]["src/test/kotlin/com/acme/UserSpec.kt"]["files"];
    assert!(files.as_array().is_some_and(|f| f.iter().any(|p| p == "src/main/kotlin/com/acme/User.kt")), "the recording covers User.kt: {}", map["rec"]);
    // Gradle keys its file cache on size and mtime, so give the edit a distinct mtime.
    std::thread::sleep(Duration::from_secs(2));
    write(d.path(), "src/main/kotlin/com/acme/User.kt", &USER_KT.replace("\"hi $name\"", "\"bye $name\""));
    assert_eq!(selected(d.path()), set(&["src/test/kotlin/com/acme/UserSpec.kt"]), "the spec executed greet");
    // The recording's report must not stand in for the run's.
    let report = d.path().join("build/test-results/test/TEST-com.acme.UserSpec.xml");
    std::fs::remove_file(&report).expect("the recording wrote a report");
    assert_eq!(run(&["run"]).status.code(), Some(1), "the selected Kotest spec fails the run");
    let xml = std::fs::read_to_string(&report).expect("the run wrote a report for UserSpec");
    let case = xml.split("<testcase ").find(|c| c.starts_with("name=\"greets\"")).unwrap_or_else(|| panic!("greets did not run: {xml}"));
    assert!(case.split("</testcase>").next().unwrap().contains("<failure"), "greets did not fail: {xml}");
}

/// The spec file itself is edited: it is a test only if trimtest reads the Kotest base class, so it must be selected.
#[test]
fn kotest_spec_is_selected_when_the_spec_file_itself_changes() {
    let d = repo(&[("build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"), ("src/main/kotlin/com/acme/User.kt", USER_KT), ("src/test/kotlin/com/acme/UserSpec.kt", SPEC_KT)]);
    assert_eq!(selected(d.path()), set(&[]), "unchanged tree selects nothing");
    write(d.path(), "src/test/kotlin/com/acme/UserSpec.kt", &SPEC_KT.replace("\"greets\"", "\"greets the user\""));
    assert_eq!(selected(d.path()), set(&["src/test/kotlin/com/acme/UserSpec.kt"]), "an edited Kotest spec is itself a selected test");
}

/// A map written by a build whose classifier did not know the spec must not keep that verdict (CodeRabbit 4876019265).
#[test]
fn extractions_from_before_the_classifier_change_are_recomputed() {
    let d = repo(&[("build.gradle.kts", "plugins { kotlin(\"jvm\") }\n"), ("src/main/kotlin/com/acme/User.kt", USER_KT), ("src/test/kotlin/com/acme/UserSpec.kt", SPEC_KT)]);
    let path = d.path().join(".trimtest/map.json");
    let mut map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    map["cache"]["gradle"]["src/test/kotlin/com/acme/UserSpec.kt"]["ex"]["is_test"] = false.into();
    map["discovery"] = serde_json::json!({});
    std::fs::write(&path, map.to_string()).unwrap();
    write(d.path(), "src/main/kotlin/com/acme/User.kt", &USER_KT.replace("\"hi $name\"", "\"hello $name\""));
    assert_eq!(selected(d.path()), set(&["src/test/kotlin/com/acme/UserSpec.kt"]));
}
