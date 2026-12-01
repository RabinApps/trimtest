//! A Maven reactor run must tolerate modules that match no `-Dtest` pattern, so surefire exits 0 even when the
//! selected test ran nowhere. `trimtest run` must not call that a pass: it checks the surefire reports.
// The fake `mvn` scripts are unix-only, so on Windows most helpers here are unused.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]
mod common;
use std::path::Path;
use std::process::Command;

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn bin(d: &Path, path: &std::ffi::OsStr, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trimtest")).env("PATH", path).arg("--root").arg(d).args(args).output().unwrap()
}

const ROOT_POM: &str =
    "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging><modules><module>m</module></modules></project>";
const MOD_POM: &str = "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>m</artifactId><version>1</version></project>";
const MAIN: &str = "package p;\npublic class A { public int f() { return 1; } }\n";
const TEST: &str = "package p;\nimport org.junit.Test;\npublic class ATest { @Test public void t() { new A().f(); } }\n";

fn reactor() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pom.xml", ROOT_POM);
    write(d.path(), "m/pom.xml", MOD_POM);
    write(d.path(), "m/src/main/java/p/A.java", MAIN);
    write(d.path(), "m/src/test/java/p/ATest.java", TEST);
    let o = bin(d.path(), &std::env::var_os("PATH").unwrap_or_default(), &["record"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    write(d.path(), "m/src/main/java/p/A.java", &MAIN.replace("return 1", "return 2"));
    d
}

#[cfg(unix)]
fn fake_mvn(script: &str) -> (tempfile::TempDir, std::ffi::OsString) {
    use std::os::unix::fs::PermissionsExt;
    let bindir = tempfile::tempdir().unwrap();
    let f = bindir.path().join("mvn");
    std::fs::write(&f, script).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut dirs = vec![bindir.path().to_path_buf()];
    dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    let path = std::env::join_paths(dirs).unwrap();
    (bindir, path)
}

#[cfg(unix)]
#[test]
fn a_reactor_run_that_exits_zero_without_running_the_test_is_uncertain_not_a_pass() {
    let d = reactor();
    let (_b, path) = fake_mvn("#!/bin/sh\nexit 0\n");
    let o = bin(d.path(), &path, &["run"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(3), "{}{err}", String::from_utf8_lossy(&o.stdout));
    assert!(err.contains("trimtest: uncertain: 1 selected test(s) ran no tests: m/src/test/java/p/ATest.java"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_reactor_run_that_writes_a_report_for_the_test_passes() {
    let d = reactor();
    let rep = d.path().join("m/target/surefire-reports");
    let script = format!(
        "#!/bin/sh\nmkdir -p '{r}'\ncat > '{r}/TEST-p.ATest.xml' <<'X'\n<testsuite name=\"p.ATest\" tests=\"1\"><testcase classname=\"p.ATest\" name=\"t\"/></testsuite>\nX\nexit 0\n",
        r = rep.display()
    );
    let (_b, path) = fake_mvn(&script);
    let o = bin(d.path(), &path, &["run"]);
    assert_eq!(o.status.code(), Some(0), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

const REAL_ROOT: &str = "<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>\n<modules><module>a</module><module>b</module></modules>\n<properties><maven.compiler.source>17</maven.compiler.source><maven.compiler.target>17</maven.compiler.target><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>\n<dependencies><dependency><groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version><scope>test</scope></dependency></dependencies>\n<build><plugins><plugin><artifactId>maven-surefire-plugin</artifactId><version>3.2.5</version></plugin></plugins></build></project>";

fn child_pom(m: &str) -> String {
    format!("<project><modelVersion>4.0.0</modelVersion><parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent><artifactId>{m}</artifactId></project>")
}

/// Real Maven, two modules. `a` holds a real test (must be verified as run); `b` holds an abstract class with a
/// `@Test` method, which surefire never runs, so its `-Dtest` pattern matches nothing and Maven exits 0.
#[test]
fn real_maven_reactor_verifies_a_real_test_and_flags_one_that_matched_nothing() {
    // `proc::command` resolves `mvn.cmd` on Windows, which `Command::new("mvn")` does not.
    let have = trimtest_core::proc::command(&["mvn".to_string(), "--version".to_string()], Path::new(".")).output().map(|o| o.status.success()).unwrap_or(false);
    if !have {
        common::skip_or_fail("maven", "mvn not installed");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "pom.xml", REAL_ROOT);
    write(d.path(), "a/pom.xml", &child_pom("a"));
    write(d.path(), "b/pom.xml", &child_pom("b"));
    write(d.path(), "a/src/main/java/p/A.java", "package p;\npublic class A { public int f() { return 1; } }\n");
    write(d.path(), "a/src/test/java/p/ATest.java", "package p;\nimport org.junit.Test;\npublic class ATest { @Test public void t() { new A().f(); } }\n");
    write(d.path(), "b/src/main/java/q/B.java", "package q;\npublic class B { public int f() { return 1; } }\n");
    write(d.path(), "b/src/test/java/q/BTest.java", "package q;\nimport org.junit.Test;\npublic abstract class BTest { @Test public void t() { new B().f(); } }\n");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let o = bin(d.path(), &path, &["record"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));

    write(d.path(), "a/src/main/java/p/A.java", "package p;\npublic class A { public int f() { return 2; } }\n");
    let o = bin(d.path(), &path, &["run"]);
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    if !out.contains("Tests run: 1") {
        common::skip_or_fail("maven", &format!("Maven could not run the build (offline?): {out}{err}"));
        return;
    }
    assert_eq!(o.status.code(), Some(0), "a real test that ran is verified as run: {out}{err}");

    write(d.path(), "b/src/main/java/q/B.java", "package q;\npublic class B { public int f() { return 2; } }\n");
    let o = bin(d.path(), &path, &["run"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(3), "{}{err}", String::from_utf8_lossy(&o.stdout));
    assert!(err.contains("ran no tests: b/src/test/java/q/BTest.java"), "{err}");
}
