//! Maven and Gradle through their real runners with JaCoCo. Each test skips when its tool is missing:
//! `mvn` on PATH for Maven; for Gradle, `gradle` on PATH or `TRIMTEST_GRADLE_BIN=/path/to/gradle/bin`.
//! Both download JUnit and JaCoCo from Maven Central on first use.
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// PATH with the optional Gradle bin directory first.
fn path_env() -> std::ffi::OsString {
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("TRIMTEST_GRADLE_BIN").map(std::path::PathBuf::from).into_iter().collect();
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(dirs).unwrap()
}

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").env("PATH", path_env()).output().map(|o| o.status.success()).unwrap_or(false)
}

fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).env("PATH", path_env()).arg("--root").arg(d).args(args).output().unwrap()
}

fn selected(d: &Path) -> BTreeSet<String> {
    String::from_utf8_lossy(&tm(d, &["select", "--paths"]).stdout).lines().map(String::from).collect()
}

const CALC: &str = "package demo;\npublic class Calc { public int add(int a, int b) { return a + b; } }\n";
const TEXT: &str = "package demo;\npublic class Text { public String up(String s) { return s.toUpperCase(); } }\n";
const CALC_TEST: &str = "package demo;\nimport org.junit.jupiter.api.Test;\nimport static org.junit.jupiter.api.Assertions.*;\nclass CalcTest { @Test void adds() { assertEquals(5, new Calc().add(2, 3)); } }\n";
const TEXT_TEST: &str = "package demo;\nimport org.junit.jupiter.api.Test;\nimport static org.junit.jupiter.api.Assertions.*;\nclass TextTest { @Test void ups() { assertEquals(\"A\", new Text().up(\"a\")); } }\n";

const POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion>
<groupId>demo</groupId><artifactId>demo</artifactId><version>1</version>
<properties><maven.compiler.source>17</maven.compiler.source><maven.compiler.target>17</maven.compiler.target><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
<dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.10.2</version><scope>test</scope></dependency></dependencies>
<build><plugins><plugin><artifactId>maven-surefire-plugin</artifactId><version>3.2.5</version></plugin></plugins></build></project>
"#;

const BUILD_GRADLE: &str = "plugins { id 'java' }\nrepositories { mavenCentral() }\ndependencies { testImplementation 'org.junit.jupiter:junit-jupiter:5.10.2'; testRuntimeOnly 'org.junit.platform:junit-platform-launcher' }\ntest { useJUnitPlatform() }\n";

fn repo(build: &[(&str, &str)]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in build {
        write(d.path(), p, c);
    }
    write(d.path(), "src/main/java/demo/Calc.java", CALC);
    write(d.path(), "src/main/java/demo/Text.java", TEXT);
    write(d.path(), "src/test/java/demo/CalcTest.java", CALC_TEST);
    write(d.path(), "src/test/java/demo/TextTest.java", TEXT_TEST);
    d
}

/// Record, break `Calc.add`, and expect only `CalcTest` to be selected and the run to fail.
fn record_select_and_run(d: &Path) {
    let o = tm(d, &["record", "--coverage"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // Gradle keys its file cache on size and mtime, so give the edit a distinct mtime.
    std::thread::sleep(Duration::from_secs(2));
    write(d, "src/main/java/demo/Calc.java", &CALC.replace("a + b", "a - b"));
    assert_eq!(selected(d), ["src/test/java/demo/CalcTest.java".to_string()].into_iter().collect::<BTreeSet<_>>());
    assert_eq!(tm(d, &["run"]).status.code(), Some(1), "the selected test fails the run");
}

#[test]
fn maven_recording_with_real_jacoco_selects_one_test_and_the_runner_reports_failure() {
    if !have("mvn") {
        eprintln!("skipping: mvn not installed");
        return;
    }
    record_select_and_run(repo(&[("pom.xml", POM)]).path());
}

#[test]
fn gradle_recording_with_real_jacoco_selects_one_test_and_the_runner_reports_failure() {
    if !have("gradle") {
        eprintln!("skipping: gradle not on PATH (set TRIMTEST_GRADLE_BIN)");
        return;
    }
    record_select_and_run(repo(&[("settings.gradle", "rootProject.name = 'demo'\n"), ("build.gradle", BUILD_GRADLE)]).path());
}
