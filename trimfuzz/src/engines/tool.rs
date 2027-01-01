//! Runs a developer tool, such as adb or xcodebuild, and keeps what it writes.
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use trimtest_core::proc::{self, Group};

/// More than any report or part of a log that we ask for.
const MAX_OUTPUT: u64 = 32 * 1024 * 1024;

/// What a command wrote, whether it worked or not.
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The end of what it wrote, for an error message.
    pub fn end(&self) -> String {
        let all = format!("{}\n{}", self.stdout.trim(), self.stderr.trim());
        let lines: Vec<&str> = all.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(8)..].join("\n")
    }
}

/// A command that runs, writing to files: reading pipes needs threads, and there may be none when the network is cut off.
pub struct Running {
    group: Group,
    stdout: tempfile::NamedTempFile,
    stderr: tempfile::NamedTempFile,
}

impl Running {
    /// Starts it, without input.
    pub fn start(command: &mut Command) -> Result<Running> {
        let (stdout, stderr) = (tempfile::NamedTempFile::new()?, tempfile::NamedTempFile::new()?);
        command.stdin(Stdio::null()).stdout(stdout.reopen()?).stderr(stderr.reopen()?);
        let group = Group::spawn(command).with_context(|| format!("cannot start `{}`", command.get_program().to_string_lossy()))?;
        Ok(Running { group, stdout, stderr })
    }

    pub fn id(&self) -> u32 {
        self.group.id()
    }

    pub fn status(&mut self) -> Result<Option<ExitStatus>> {
        Ok(self.group.try_wait()?)
    }

    /// Whether it has ended, and well.
    pub fn ended(&mut self) -> Result<Option<bool>> {
        Ok(self.status()?.map(|s| s.success()))
    }

    pub fn kill_if_running(&mut self) -> Result<()> {
        if self.ended()?.is_none() {
            self.group.kill_tree();
        }
        Ok(())
    }

    /// Ends it and all it started, also when it has ended itself and left something running.
    pub fn kill_all(&mut self) -> Result<()> {
        self.kill_if_running()?;
        if cfg!(windows) {
            self.group.kill_tree();
        }
        crate::runner::kill_rest(self.id());
        Ok(())
    }

    pub fn output(&self, ok: bool) -> Result<Output> {
        Ok(Output { ok, stdout: read(&self.stdout, 0)?, stderr: read(&self.stderr, 0)? })
    }

    /// How much it has written to stderr so far.
    pub fn errors(&self) -> Result<u64> {
        Ok(self.stderr.path().metadata()?.len())
    }

    /// What it wrote to stderr after that much.
    pub fn errors_after(&self, start: u64) -> Result<String> {
        read(&self.stderr, start)
    }
}

fn read(file: &tempfile::NamedTempFile, start: u64) -> Result<String> {
    let (mut file, mut bytes) = (File::open(file.path())?, Vec::new());
    file.seek(SeekFrom::Start(start))?;
    file.take(MAX_OUTPUT).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Starts it, with these variables on top of the environment.
pub fn spawn(program: &str, args: &[String], variables: &[(&str, String)]) -> Result<Running> {
    let argv: Vec<String> = std::iter::once(program.to_string()).chain(args.iter().cloned()).collect();
    let mut command = proc::command(&argv, Path::new("."));
    command.envs(variables.iter().map(|(name, value)| (name, value)));
    Running::start(&mut command)
}

pub fn wait(mut running: Running, timeout: Duration) -> Result<Output> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(ok) = running.ended()? {
            return running.output(ok);
        }
        if Instant::now() >= deadline {
            running.kill_if_running()?;
            bail!("no answer within {} s:\n{}", timeout.as_secs(), running.output(false)?.end());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
