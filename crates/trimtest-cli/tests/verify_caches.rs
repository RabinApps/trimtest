//! `trimtest verify` must not let a build cache left by one version of a source stand in for another. Ruby's
//! bootsnap compile cache is keyed by a file's whole-second mtime, which a mutant and the version before it can
//! share, so verify points the runners' `BOOTSNAP_CACHE_DIR` at a directory it empties before every command. The
//! runner is a stand-in `bundle` on PATH that records what cache it would load from (unix only).
mod common;
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::process::Command;

#[cfg(unix)]
fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

/// `bundle` that logs, for every run, the bootsnap cache directory it would use and whether that directory holds
/// any file. It passes, so every mutant survives and verify runs each command.
#[cfg(unix)]
fn fake_bundle(dir: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("shim-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = "#!/bin/sh\n\
dir=\"${BOOTSNAP_CACHE_DIR:-$PWD/tmp/cache/bootsnap}\"\n\
if [ -n \"$(find \"$dir\" -type f 2>/dev/null)\" ]; then echo \"STALE $dir\" >> \"$TM_LOG\"; else echo \"CLEAN ${BOOTSNAP_CACHE_DIR:-unset}\" >> \"$TM_LOG\"; fi\n\
mkdir -p \"$dir\" && echo marker > \"$dir/shim-marker\"\n\
exit 0\n";
    let path = bin.join("bundle");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[cfg(unix)]
#[test]
fn ruby_verify_runs_every_command_with_an_empty_bootsnap_cache() {
    let d = tempfile::tempdir().unwrap();
    let logs = tempfile::tempdir().unwrap();
    let log = logs.path().join("runs.log");
    write(d.path(), "Gemfile", "source 'https://rubygems.org'\ngem 'rspec'\n");
    // A lockfile makes the adapter run through `bundle exec`, the command the shim stands in for.
    write(d.path(), "Gemfile.lock", "GEM\n  specs:\n");
    write(d.path(), ".rspec", "--require spec_helper\n");
    write(d.path(), "lib/a.rb", "module A\n  def self.v\n    1\n  end\nend\n");
    write(d.path(), "spec/spec_helper.rb", "$LOAD_PATH.unshift File.expand_path('../lib', __dir__)\n");
    write(d.path(), "spec/a_spec.rb", "require 'a'\nRSpec.describe A do\n  it('v') { expect(A.v).to eq 1 }\nend\n");
    let rec = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(rec.status.success(), "{}", String::from_utf8_lossy(&rec.stderr));
    // A stale cache in the directory verify points BOOTSNAP_CACHE_DIR at, left by an earlier run. Verify must empty it
    // before the first command and between commands; the shim's marker file makes a missed cleanup visible as STALE.
    write(d.path(), ".trimtest/verify-bootsnap/compile-cache-iseq/stale.bin", "stale");
    // The edit that verify mutates (uncommitted, so it is part of the change).
    write(d.path(), "lib/a.rb", "module A\n  def self.v\n    1 == 1\n  end\nend\n");

    let bin = fake_bundle(logs.path());
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let o = Command::new(env!("CARGO_BIN_EXE_trimtest")).arg("--root").arg(d.path()).args(["verify", "--json", "--mutations", "2"]).env("PATH", path).env("TM_LOG", &log).output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(text.contains("\"mutations\""), "verify did not report: {}{}", text, String::from_utf8_lossy(&o.stderr));
    let runs = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!runs.is_empty(), "the runner was never invoked");
    assert!(!runs.contains("STALE"), "a runner saw a stale bootsnap cache:\n{runs}");
}
