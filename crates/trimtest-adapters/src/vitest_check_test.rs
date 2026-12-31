//! Runs the Vitest type-check hook against a fake `tsc` that writes a line for each time it really runs.
use std::path::Path;
use std::process::Command;

/// Starts `args` as Vitest does, `times` times in one process, and prints what each said.
const DRIVER: &str = r#"
import { spawn } from "node:child_process";
const [command, times, ...args] = process.argv.slice(2);
for (let i = 0; i < Number(times); i++) {
  await new Promise((done) => {
    const c = spawn(command, args, { cwd: process.cwd(), stdio: "pipe" });
    let out = "";
    c.stdout.on("data", (d) => (out += d));
    c.on("close", (code) => { console.log(`${code}:${out.trim()}`); done(); });
  });
}
"#;
const CHECK: [&str; 6] = ["tsc", "3", "--noEmit", "--pretty", "false", "--incremental"];

fn run(d: &Path, tsc: &str, args: &[&str], env: &[(&str, &str)]) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(d.join("hook.cjs"), include_str!("vitest_check.cjs")).unwrap();
    std::fs::write(d.join("driver.mjs"), DRIVER).unwrap();
    std::fs::write(d.join("tsc"), format!("#!/bin/sh\n{tsc}\n")).unwrap();
    std::fs::set_permissions(d.join("tsc"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", d.display(), std::env::var("PATH").unwrap());
    let out = Command::new("node")
        .args(["--require", "./hook.cjs", "driver.mjs"])
        .args(args)
        .current_dir(d)
        .env("PATH", path)
        .env("TRIMTEST_TYPE_CHECK_DIR", d.join("checked"))
        .envs(env.iter().copied())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

#[test]
fn a_project_is_type_checked_once_per_recording() {
    if !Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    assert_eq!(run(d.path(), "echo checked", &CHECK, &[]), ["0:checked", "0:", "0:"]);
    // Another test of the same recording, then one project more.
    assert_eq!(run(d.path(), "echo checked", &CHECK, &[]), ["0:", "0:", "0:"]);
    assert_eq!(run(d.path(), "echo checked", &[&CHECK[..], &["-p", "other.json"]].concat(), &[]), ["0:checked", "0:", "0:"]);
    // Type errors are found by every test, so none of them is recorded as passing because of an earlier one.
    let d = tempfile::tempdir().unwrap();
    assert_eq!(run(d.path(), "echo error; exit 2", &CHECK, &[]), ["2:error", "2:error", "2:error"]);
    // What a test starts itself is not Vitest's check.
    let d = tempfile::tempdir().unwrap();
    assert_eq!(run(d.path(), "echo mine", &["tsc", "2", "--noEmit"], &[]), ["0:mine", "0:mine"]);
    assert_eq!(run(d.path(), "echo mine", &CHECK, &[("VITEST_POOL_ID", "1")]), ["0:mine"; 3]);
}
