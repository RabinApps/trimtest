//! `install.sh` and the cargo-binstall metadata. A fake `uname` stands in for the machine, so the Linux choices are
//! tested on any Unix.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn script(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Adds an archive and its checksum, laid out as a release has them, holding a `trimtest` that runs `body`.
fn archive(release: &Path, target: &str, body: &str) {
    let name = format!("trimtest-{target}");
    script(&release.join(&name).join("trimtest"), body);
    let sh = format!("tar czf {name}.tar.gz {name} && (sha256sum {name}.tar.gz || shasum -a 256 {name}.tar.gz) > {name}.tar.gz.sha256");
    assert!(Command::new("sh").current_dir(release).args(["-c", &sh]).status().unwrap().success());
}

/// Runs `install.sh` as on Linux `arch`, from the archives in `dir`, into `dir/bin`.
fn install(dir: &Path, arch: &str) -> Output {
    script(&dir.join("fake/uname"), &format!(r#"if [ "$1" = -s ]; then echo Linux; else echo {arch}; fi"#));
    Command::new("sh")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh"))
        .env("PATH", format!("{}:{}", dir.join("fake").display(), std::env::var("PATH").unwrap()))
        .env("TRIMTEST_BASE_URL", format!("file://{}", dir.display()))
        .env("TRIMTEST_INSTALL_DIR", dir.join("bin"))
        .env_remove("GITHUB_PATH")
        .output()
        .unwrap()
}

fn installed(dir: &Path) -> String {
    let o = Command::new(dir.join("bin/trimtest")).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[test]
fn linux_gets_the_static_build() {
    for arch in ["x86_64", "aarch64"] {
        let d = tempfile::tempdir().unwrap();
        for libc in ["gnu", "musl"] {
            archive(d.path(), &format!("{arch}-unknown-linux-{libc}"), &format!("echo {libc}"));
        }
        let o = install(d.path(), arch);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(installed(d.path()), "musl", "{arch}");
    }
}

// Releases before 0.1.7 have no musl archive, and `TRIMTEST_VERSION` may name one.
#[test]
fn a_release_without_a_static_build_still_installs() {
    let d = tempfile::tempdir().unwrap();
    archive(d.path(), "x86_64-unknown-linux-gnu", "echo gnu");
    let o = install(d.path(), "x86_64");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(installed(d.path()), "gnu");
}

#[test]
fn a_binary_that_cannot_start_fails_the_install_and_keeps_the_old_one() {
    let d = tempfile::tempdir().unwrap();
    archive(d.path(), "x86_64-unknown-linux-gnu", "echo \"GLIBC_2.39' not found\" >&2; exit 1");
    script(&d.path().join("bin/trimtest"), "echo previous");
    let o = install(d.path(), "x86_64");
    assert!(!o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    assert_eq!(installed(d.path()), "previous");
    assert!(!d.path().join("bin/trimtest.new").exists());
}

// cargo-binstall takes the archive for the host target, which on most Linux machines is a glibc one.
#[test]
fn binstall_takes_the_static_build_on_glibc_linux() {
    let manifest = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    for arch in ["x86_64", "aarch64"] {
        let header = format!("[package.metadata.binstall.overrides.{arch}-unknown-linux-gnu]");
        let section = manifest.split_once(&header).unwrap_or_else(|| panic!("no {header}")).1;
        let section = section.split("\n[").next().unwrap();
        assert!(section.contains(&format!("trimtest-{arch}-unknown-linux-musl.{{ archive-format }}")), "{section}");
        assert!(section.contains(&format!("bin-dir = \"trimtest-{arch}-unknown-linux-musl/")), "{section}");
    }
}
