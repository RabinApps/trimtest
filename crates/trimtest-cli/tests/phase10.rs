//! Maven and Gradle through their real runners with JaCoCo. Each test skips when its tool is missing:
//! `mvn` on PATH for Maven; for Gradle, `gradle` on PATH or `TRIMTEST_GRADLE_BIN=/path/to/gradle/bin`.
//! Both download JUnit and JaCoCo from Maven Central on first use.
mod common;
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

/// Java home trimtest/the build should use on macOS: Kotlin 2.0.x needs Java 17 (newer JDKs are rejected by its
/// compiler). Mirrors the bench's `JAVA_HOME` handling. Returns `None` when it cannot be found.
fn java_home() -> Option<std::path::PathBuf> {
    if cfg!(target_os = "macos") {
        let out = std::process::Command::new("/usr/libexec/java_home").arg("-v").arg("17").output().ok()?;
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(std::path::PathBuf::from(s));
            }
        }
    }
    std::env::var_os("JAVA_HOME").map(std::path::PathBuf::from)
}

/// Is `tool` runnable? Goes through trimtest's own program resolution, so `mvn.cmd` and `gradle.bat` count on Windows.
fn have(tool: &str) -> bool {
    let mut cmd = trimtest_core::proc::command(&[tool.to_string(), "--version".to_string()], Path::new("."));
    cmd.env("PATH", path_env());
    if let Some(jh) = java_home() {
        cmd.env("JAVA_HOME", jh);
    }
    cmd.output().map(|o| o.status.success()).unwrap_or(false)
}

/// Run trimtest with a time limit, keeping whatever it printed. A real build tool can hang or leave a
/// daemon holding the output pipe open (Gradle's does on some platforms); `Command::output` would then wait
/// for ever and say nothing, so this reports what happened instead.
fn tm(d: &Path, args: &[&str]) -> std::process::Output {
    use std::io::Read;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trimtest"));
    cmd.env("PATH", path_env()).arg("--root").arg(d).args(args).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    if let Some(jh) = java_home() {
        cmd.env("JAVA_HOME", jh);
    }
    let mut g = trimtest_core::proc::Group::spawn(&mut cmd).unwrap();
    let (tx, rx) = mpsc::channel::<(&'static str, Vec<u8>)>();
    let mut readers = 0;
    if let Some(mut s) = g.take_stdout() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = s.read_to_end(&mut b);
            let _ = tx.send(("stdout", b));
        });
        readers += 1;
    }
    if let Some(mut s) = g.take_stderr() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = s.read_to_end(&mut b);
            let _ = tx.send(("stderr", b));
        });
        readers += 1;
    }
    drop(tx);
    let limit = Duration::from_secs(240);
    let started = Instant::now();
    let status = loop {
        if let Some(st) = g.try_wait().unwrap() {
            break Some(st);
        }
        if started.elapsed() > limit {
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let timed_out = status.is_none();
    if timed_out {
        g.kill_tree();
    }
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut missing = 0;
    for _ in 0..readers {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(("stdout", b)) => out = b,
            Ok((_, b)) => err = b,
            Err(_) => missing += 1,
        }
    }
    let text = |b: &[u8]| String::from_utf8_lossy(b).to_string();
    if timed_out {
        panic!("trimtest {args:?} did not finish in {limit:?} and was killed.\n--- stdout ---\n{}\n--- stderr ---\n{}", text(&out), text(&err));
    }
    if missing > 0 {
        eprintln!("note: trimtest {args:?} exited but a background process still holds its output pipe open (a build daemon?)");
    }
    std::process::Output { status: status.unwrap(), stdout: out, stderr: err }
}

fn selected(d: &Path) -> BTreeSet<String> {
    String::from_utf8_lossy(&tm(d, &["select", "--paths"]).stdout).lines().map(String::from).collect()
}

const CALC: &str = "package demo;\npublic class Calc { public int add(int a, int b) { return a + b; } }\n";
const TEXT: &str = "package demo;\npublic class Text { public String up(String s) { return s.toUpperCase(); } }\n";
const CALC_TEST: &str =
    "package demo;\nimport org.junit.jupiter.api.Test;\nimport static org.junit.jupiter.api.Assertions.*;\nclass CalcTest { @Test void adds() { assertEquals(5, new Calc().add(2, 3)); } }\n";
const TEXT_TEST: &str =
    "package demo;\nimport org.junit.jupiter.api.Test;\nimport static org.junit.jupiter.api.Assertions.*;\nclass TextTest { @Test void ups() { assertEquals(\"A\", new Text().up(\"a\")); } }\n";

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
        common::skip_or_fail("maven", "mvn not installed");
        return;
    }
    record_select_and_run(repo(&[("pom.xml", POM)]).path());
}

#[test]
fn gradle_recording_with_real_jacoco_selects_one_test_and_the_runner_reports_failure() {
    if !have("gradle") {
        common::skip_or_fail("gradle", "gradle not on PATH (set TRIMTEST_GRADLE_BIN)");
        return;
    }
    record_select_and_run(repo(&[("settings.gradle", "rootProject.name = 'demo'\n"), ("build.gradle", BUILD_GRADLE)]).path());
}

/// With real JaCoCo lines, a method the test never ran can change without selecting it.
#[test]
fn maven_recording_is_function_level_for_java() {
    if !have("mvn") {
        common::skip_or_fail("maven", "mvn not installed");
        return;
    }
    let calc = "package demo;\npublic class Calc {\n    public int add(int a, int b) {\n        return a + b;\n    }\n\n    public int sub(int a, int b) {\n        return a - b;\n    }\n}\n";
    let d = repo(&[("pom.xml", POM)]);
    write(d.path(), "src/main/java/demo/Calc.java", calc);
    let o = tm(d.path(), &["record", "--coverage"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let calc_test = "src/test/java/demo/CalcTest.java";
    std::thread::sleep(Duration::from_secs(1));
    write(d.path(), "src/main/java/demo/Calc.java", &calc.replace("a - b", "a - b - 1"));
    assert_eq!(selected(d.path()), BTreeSet::new(), "CalcTest never ran `sub`");
    write(d.path(), "src/main/java/demo/Calc.java", &calc.replace("a + b", "a + b + 0"));
    assert_eq!(selected(d.path()), [calc_test.to_string()].into_iter().collect::<BTreeSet<_>>(), "CalcTest ran `add`");
}

const KOTLIN_POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion>
<groupId>demo</groupId><artifactId>demo</artifactId><version>1</version>
<properties><kotlin.version>2.0.21</kotlin.version><maven.compiler.source>17</maven.compiler.source><maven.compiler.target>17</maven.compiler.target><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
<dependencies>
<dependency><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-stdlib</artifactId><version>${kotlin.version}</version></dependency>
<dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.10.2</version><scope>test</scope></dependency>
</dependencies>
<build><sourceDirectory>src/main/kotlin</sourceDirectory><testSourceDirectory>src/test/kotlin</testSourceDirectory>
<plugins>
<plugin><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-maven-plugin</artifactId><version>${kotlin.version}</version>
<executions><execution><id>compile</id><phase>compile</phase><goals><goal>compile</goal></goals></execution><execution><id>test-compile</id><phase>test-compile</phase><goals><goal>test-compile</goal></goals></execution></executions></plugin>
<plugin><artifactId>maven-surefire-plugin</artifactId><version>3.2.5</version></plugin>
</plugins></build></project>
"#;

/// Real JaCoCo lines on Kotlin: a function the test never ran can change without selecting it, an executed one,
/// a property initializer and an inline function select it. Needs `mvn` and Maven Central (the Kotlin compiler
/// plugin is downloaded on first use); skips when either is missing.
#[test]
fn maven_recording_is_function_level_for_kotlin() {
    if !have("mvn") {
        common::skip_or_fail("maven", "mvn not installed");
        return;
    }
    let calc = "package demo\n\nclass Calc {\n    val base = 0\n\n    fun add(a: Int, b: Int): Int {\n        return a + b + base\n    }\n\n    fun sub(a: Int, b: Int): Int {\n        return a - b\n    }\n\n    inline fun twice(f: () -> Int): Int = f() + f()\n}\n";
    let test = "package demo\n\nimport org.junit.jupiter.api.Assertions.assertEquals\nimport org.junit.jupiter.api.Test\n\nclass CalcTest {\n    @Test\n    fun adds() {\n        assertEquals(5, Calc().add(2, 3))\n    }\n}\n";
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pom.xml", KOTLIN_POM);
    write(d.path(), "src/main/kotlin/demo/Calc.kt", calc);
    write(d.path(), "src/test/kotlin/demo/CalcTest.kt", test);
    let mut probe = trimtest_core::proc::command(
        &["mvn".to_string(), "-B".to_string(), "-q".to_string(), "-f".to_string(), d.path().join("pom.xml").to_string_lossy().into_owned(), "dependency:resolve-plugins".to_string()],
        Path::new("."),
    );
    probe.env("PATH", path_env());
    if let Some(jh) = java_home() {
        probe.env("JAVA_HOME", jh);
    }
    let probe = probe.output();
    if !probe.map(|o| o.status.success()).unwrap_or(false) {
        common::skip_or_fail("maven", "the Kotlin Maven plugin could not be resolved (no network?)");
        return;
    }
    let o = tm(d.path(), &["record", "--coverage"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let calc_test = "src/test/kotlin/demo/CalcTest.kt";
    let one = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<BTreeSet<_>>();
    std::thread::sleep(Duration::from_secs(1));
    write(d.path(), "src/main/kotlin/demo/Calc.kt", &calc.replace("a - b", "a - b - 1"));
    assert_eq!(selected(d.path()), BTreeSet::new(), "CalcTest never ran `sub`");
    write(d.path(), "src/main/kotlin/demo/Calc.kt", &calc.replace("a + b + base", "a + b + base + 0"));
    assert_eq!(selected(d.path()), one(&[calc_test]), "CalcTest ran `add`");
    write(d.path(), "src/main/kotlin/demo/Calc.kt", &calc.replace("val base = 0", "val base = 1"));
    assert_eq!(selected(d.path()), one(&[calc_test]), "CalcTest built a Calc, running its property initializer");
    write(d.path(), "src/main/kotlin/demo/Calc.kt", &calc.replace("f() + f()", "f() + f() + 1"));
    assert_eq!(selected(d.path()), one(&[calc_test]), "inline functions always count");
}

/// A project that already runs the JaCoCo agent in its own build (commons-codec does): adding a second agent
/// makes the JVM refuse to start, so trimtest must reuse the project's own instead of injecting one.
#[test]
fn maven_project_with_its_own_jacoco_agent_still_records() {
    if !have("mvn") {
        common::skip_or_fail("maven", "mvn not installed");
        return;
    }
    let pom = POM.replace(
        "<build><plugins>",
        "<build><plugins><plugin><groupId>org.jacoco</groupId><artifactId>jacoco-maven-plugin</artifactId><version>0.8.16</version><executions><execution><id>prepare-agent</id><goals><goal>prepare-agent</goal></goals></execution></executions></plugin>",
    );
    let d = repo(&[("pom.xml", &pom)]);
    let o = tm(d.path(), &["record", "--coverage"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(text.contains("2 measured"), "both test units must be measured, not fall back to the static graph:\n{text}");
    // Text never ran by CalcTest: only the recording can know that.
    write(d.path(), "src/main/java/demo/Text.java", &TEXT.replace("toUpperCase()", "toLowerCase()"));
    assert_eq!(selected(d.path()), ["src/test/java/demo/TextTest.java".to_string()].into_iter().collect::<BTreeSet<_>>());
}

/// Same, but the agent comes from a parent pom (commons-codec inherits it from commons-parent), so the
/// project's own `pom.xml` never mentions JaCoCo.
#[test]
fn maven_project_with_a_jacoco_agent_from_its_parent_pom_still_records() {
    if !have("mvn") {
        common::skip_or_fail("maven", "mvn not installed");
        return;
    }
    let parent = POM
        .replace("<artifactId>demo</artifactId>", "<artifactId>demo-parent</artifactId>")
        .replace("<version>1</version>", "<version>1</version><packaging>pom</packaging>")
        .replace(
            "<build><plugins>",
            "<build><plugins><plugin><groupId>org.jacoco</groupId><artifactId>jacoco-maven-plugin</artifactId><version>0.8.16</version><executions><execution><id>prepare-agent</id><goals><goal>prepare-agent</goal></goals></execution></executions></plugin>",
        );
    let child = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion>
<parent><groupId>demo</groupId><artifactId>demo-parent</artifactId><version>1</version><relativePath>parent.xml</relativePath></parent>
<artifactId>demo</artifactId></project>
"#;
    let d = repo(&[("pom.xml", child), ("parent.xml", &parent)]);
    let o = tm(d.path(), &["record", "--coverage"]);
    let text = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success() && text.contains("2 measured"), "both test units must be measured:\n{text}");
}
