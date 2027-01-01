//! The folder a program runs in: a temporary copy, so that nothing it does reaches the real one.
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;
use trimtest_core::proc;

const SETUP_TIMEOUT: Duration = Duration::from_secs(300);

/// The prepared folder that copies are made of.
pub struct Base {
    folder: TempDir,
}

/// One copy. It is deleted when dropped.
pub struct Copy {
    folder: TempDir,
}

impl Base {
    /// A copy of `from`, if there is one, in which the commands of `setup` have run. Paths are relative to `root`.
    pub fn prepare(root: &Path, from: Option<&Path>, setup: &[Vec<String>], env: &BTreeMap<String, String>) -> Result<Base> {
        let folder = temp()?;
        if let Some(from) = from {
            let from = root.join(from);
            copy_tree(&from, folder.path()).with_context(|| format!("cannot copy {}", from.display()))?;
        }
        for argv in setup {
            let mut command = proc::command(&argv_from(root, argv), folder.path());
            let out = proc::output_with_timeout(command.envs(env), SETUP_TIMEOUT).with_context(|| format!("setup command {argv:?}"))?;
            if !out.status.success() {
                bail!("setup command {argv:?} failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
            }
        }
        Ok(Base { folder })
    }

    pub fn copy(&self) -> Result<Copy> {
        let folder = temp()?;
        copy_tree(self.folder.path(), folder.path())?;
        Ok(Copy { folder })
    }
}

impl Copy {
    pub fn path(&self) -> &Path {
        self.folder.path()
    }
}

fn temp() -> Result<TempDir> {
    tempfile::Builder::new().prefix("trimfuzz-").tempdir().context("cannot make a temporary folder")
}

/// A program written as a path is relative to the config file, not to the temporary folder it runs in.
pub fn argv_from(root: &Path, argv: &[String]) -> Vec<String> {
    let mut argv = argv.to_vec();
    if let Some(program) = argv.first_mut() {
        if program.contains(['/', '\\']) && !Path::new(program.as_str()).is_absolute() {
            *program = root.join(program.as_str()).to_string_lossy().into_owned();
        }
    }
    argv
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut folders: Vec<(PathBuf, PathBuf)> = vec![(from.to_path_buf(), to.to_path_buf())];
    while let Some((from, to)) = folders.pop() {
        for entry in std::fs::read_dir(&from)? {
            let entry = entry?;
            let (source, dest, kind) = (entry.path(), to.join(entry.file_name()), entry.file_type()?);
            if kind.is_dir() {
                std::fs::create_dir_all(&dest)?;
                folders.push((source, dest));
            } else if kind.is_symlink() {
                link(&source, &dest)?;
            } else if kind.is_file() {
                std::fs::copy(&source, &dest)?;
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn link(source: &Path, dest: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(source)?, dest)
}

/// Windows needs a special right to make a link, so the copy holds what it points to.
#[cfg(not(unix))]
fn link(source: &Path, dest: &Path) -> std::io::Result<()> {
    if source.is_dir() {
        std::fs::create_dir_all(dest)?;
        copy_tree(source, dest)
    } else {
        std::fs::copy(source, dest).map(|_| ())
    }
}
