//! Builds a fuzz target with cargo-fuzz. This is the only part that uses the network, and the only one that needs cargo.
use super::{Sanitizer, Table};
use crate::config::Config;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

/// The version of cargo-fuzz that this was tested with.
const TESTED: &str = "0.13.2";

/// Builds one fuzz target and gives the path of its program.
pub fn build(config: &Config, table: &Table, bin: &str) -> Result<PathBuf> {
    // Inside the crate, so that cargo finds the project's own `.cargo/config.toml`.
    let folder = config.root.join(&table.folder);
    let toolchain = &table.toolchain;
    let version = ask("rustc", toolchain, &["-vV"], &folder)
        .with_context(|| format!("the Rust toolchain `{toolchain}` is needed. Install it with rustup (https://rustup.rs): rustup toolchain install {toolchain}"))?;
    let host = version.lines().find_map(|l| l.strip_prefix("host: ")).context("`rustc -vV` does not name its host")?;
    ask("cargo", toolchain, &["fuzz", "--version"], &folder).with_context(|| format!("cargo-fuzz is needed. Install it: cargo install cargo-fuzz --version {TESTED} --locked"))?;
    // Not the crate's own `target`: another sanitizer or toolchain there would build everything again each time. A dot
    // cannot start the name of a target, so this is no target's folder.
    let out = config.root.join(".trimfuzz").join(".build").join(&table.name);
    let mut command = command("cargo", toolchain, &folder);
    command.args(["fuzz", "build", "--fuzz-dir"]).arg(&folder);
    // Named, because a ready-made cargo-fuzz for musl would otherwise build for musl, which has no sanitizers.
    command.args(["--target", host, "--target-dir"]).arg(&out);
    command.arg(if table.sanitizer == Sanitizer::None { "--sanitizer=none" } else { "--sanitizer=address" });
    if !table.features.is_empty() {
        command.arg("--features").arg(table.features.join(","));
    }
    // What it says goes straight to the person, because a build can take minutes.
    let status = command.arg(bin).stdout(Stdio::null()).status()?;
    if !status.success() {
        bail!("cargo-fuzz could not build `{bin}` ({status})");
    }
    let program = out.join(host).join("release").join(format!("{bin}{}", std::env::consts::EXE_SUFFIX));
    if !program.is_file() {
        bail!("cargo-fuzz built `{bin}`, but there is no {}", program.display());
    }
    Ok(program)
}

fn command(program: &str, toolchain: &str, folder: &Path) -> Command {
    let mut c = Command::new(program);
    c.arg(format!("+{toolchain}")).current_dir(folder).stdin(Stdio::null());
    c
}

fn ask(program: &str, toolchain: &str, args: &[&str], folder: &Path) -> Result<String> {
    let out = command(program, toolchain, folder).args(args).output().with_context(|| format!("cannot run `{program}`"))?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What a program that was ended without a report probably did.
pub fn hint(status: &ExitStatus, sanitizer: Sanitizer) -> &'static str {
    if status.code().is_none() && sanitizer == Sanitizer::None {
        "\nWithout a sanitizer, libFuzzer cannot save the input of a stack overflow. Try `sanitizer = \"address\"`"
    } else {
        ""
    }
}
