//! A Postgres server of our own, in a temporary folder, that nothing but trimfuzz can reach.
use super::catalog;
use super::db::{name, while_stoppable, Answer, Database, Dialect, Ended, Problem, Session};
use super::schema::Schema;
use super::split::split;
use super::wire::Client;
use super::{Project, Sql};
use crate::config::Limits;
use anyhow::{bail, Context, Result};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use trimtest_core::proc::{self, Group};

/// The owner of everything. Projects expect this name.
pub const OWNER: &str = "postgres";
/// The database that the project's files are run in. All others are copies of it.
const APP: &str = "app";
/// A migration may take longer than a statement that we make up.
const FILE_TIMEOUT: Duration = Duration::from_secs(300);
/// How much later than the server's own time limit we give up on an answer.
const GRACE: Duration = Duration::from_secs(5);
const START: Duration = Duration::from_secs(60);
const INSTALL: &str = "Install the PostgreSQL server (Debian and Ubuntu: `apt install postgresql`, macOS: `brew install postgresql@16`), or set `binaries` to the folder that holds `initdb` and `postgres`. trimfuzz was tested with PostgreSQL 16";

pub struct Server {
    /// First, so that the server has ended before its folder goes.
    group: Group,
    folder: TempDir,
    version: String,
    timeout: Duration,
    copies: AtomicU32,
    /// What the config allows to go wrong, and went wrong.
    allowed: Vec<String>,
    /// Ids of tables and functions that came from `setup`.
    theirs: Vec<String>,
}

/// The folder of the server's programs.
pub fn binaries(sql: &Sql, root: &Path) -> Result<PathBuf> {
    let complete = |f: &PathBuf| f.join("initdb").is_file() && f.join("postgres").is_file();
    if let Some(folder) = &sql.binaries {
        let folder = root.join(folder);
        return if complete(&folder) { Ok(folder) } else { bail!("{} does not hold `initdb` and `postgres`", folder.display()) };
    }
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Ok(out) = proc::output_with_timeout(&mut proc::command(&["pg_config".into(), "--bindir".into()], root), Duration::from_secs(10)) {
        folders.push(String::from_utf8_lossy(&out.stdout).trim().into());
    }
    for (parent, prefix, below) in [
        ("/usr/lib/postgresql", "", "bin"),
        ("/usr", "pgsql-", "bin"),
        ("/opt/homebrew/opt", "postgresql", "bin"),
        ("/usr/local/opt", "postgresql", "bin"),
        ("/Applications/Postgres.app/Contents/Versions", "", "bin"),
    ] {
        let entries = std::fs::read_dir(parent).into_iter().flatten().flatten().map(|e| e.path());
        let mut found: Vec<PathBuf> = entries.filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(prefix))).collect();
        found.sort();
        // The newest first.
        folders.extend(found.into_iter().rev().map(|p| p.join(below)));
    }
    folders.into_iter().find(complete).with_context(|| format!("found no PostgreSQL server. {INSTALL}"))
}

impl Server {
    pub fn start(sql: &Sql, project: &Project, root: &Path, limits: &Limits, stop: &AtomicBool) -> Result<Server> {
        let binaries = binaries(sql, root)?;
        let folder = tempfile::Builder::new().prefix("trimfuzz-").tempdir().context("cannot make a temporary folder")?;
        let user = ordinary_user()?;
        if let Some((uid, gid)) = user {
            std::os::unix::fs::chown(folder.path(), Some(uid), Some(gid)).context("cannot hand the temporary folder to the user `nobody`")?;
        }
        let command = |program: &str| command(&binaries.join(program), folder.path(), user);
        init(command, folder.path())?;
        let version = proc::output_with_timeout(command("postgres").arg("--version"), START)?;
        let version = String::from_utf8_lossy(&version.stdout).trim().replace("postgres (PostgreSQL)", "PostgreSQL");
        let mut server = command("postgres");
        server.arg("-D").arg(folder.path().join("data")).arg("-k").arg(folder.path()).args(settings());
        limit_memory(&mut server, limits.memory_mb);
        let log = std::fs::File::create(folder.path().join("log"))?;
        server.stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
        let group = Group::spawn(&mut server).context("cannot start `postgres`")?;
        let mut server = Server { group, folder, version, timeout: Duration::from_secs_f64(limits.timeout), copies: AtomicU32::new(0), allowed: Vec::new(), theirs: Vec::new() };
        server.wait_until_ready(stop)?;
        server.admin(&format!("CREATE DATABASE {APP}"))?;
        let (allowed, theirs) = while_stoppable(&server, stop, || server.fill(project, stop))?;
        (server.allowed, server.theirs) = (allowed, theirs);
        Ok(server)
    }

    fn wait_until_ready(&mut self, stop: &AtomicBool) -> Result<()> {
        let deadline = Instant::now() + START;
        while let Err(e) = self.connect(OWNER, START) {
            if self.group.try_wait()?.is_some() || Instant::now() >= deadline {
                bail!("the Postgres server did not start: {e:#}\n{}", self.log());
            }
            if stop.load(Ordering::SeqCst) {
                bail!("stopped");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    /// Runs the project's files. Gives the errors that the config allows, and the ids of what came from `setup`.
    fn fill(&self, project: &Project, stop: &AtomicBool) -> Result<(Vec<String>, Vec<String>)> {
        let (mut failed, mut allowed) = (Vec::new(), Vec::new());
        for file in &project.setup {
            failed.extend(self.apply(&file.name, &file.text, stop)?);
        }
        if !failed.is_empty() {
            bail!("the setup SQL failed:\n{}", failed.join("\n"));
        }
        let theirs = catalog::ids(&mut self.connect(APP, FILE_TIMEOUT)?)?;
        for file in &project.files {
            if let Some(problem) = self.apply(&file.name, &file.text, stop)? {
                if file.may_fail { &mut allowed } else { &mut failed }.push(problem);
            }
        }
        if !failed.is_empty() {
            bail!(
                "{} of {} SQL files failed on {}:\n{}\nIf a file needs something that this server does not have, such as a newer version or an extension, install it or name the file in `may_fail`",
                failed.len(),
                project.files.len(),
                self.version,
                failed.join("\n")
            );
        }
        Ok((allowed, theirs))
    }

    /// Runs one file, and goes on after an error. Gives the first error, and how many came after it.
    fn apply(&self, file: &str, text: &str, stop: &AtomicBool) -> Result<Option<String>> {
        let statements = split(text).with_context(|| format!("in {file}"))?;
        // Each file on a connection of its own, because a dump changes the settings of the one it runs on.
        let mut client = self.connect(APP, FILE_TIMEOUT)?;
        let mut errors = Vec::new();
        for s in statements {
            if let Err(p) = client.run(&s.text, s.data.as_deref()) {
                if stop.load(Ordering::SeqCst) {
                    bail!("stopped");
                }
                if p.ended != Ended::Refused {
                    bail!("{file}:{}: {}", s.line, p.describe());
                }
                errors.push(format!("{file}:{}: {}", s.line, p.describe()));
            }
        }
        Ok(super::first_of(errors))
    }

    fn connect(&self, database: &str, timeout: Duration) -> Result<Client> {
        let limit = timeout.as_millis().to_string();
        Client::connect(&self.folder.path().join(".s.PGSQL.5432"), database, &[("statement_timeout", &limit), ("application_name", "trimfuzz")], timeout + GRACE)
    }

    /// Connects, also when the server is still coming back after a crash.
    fn connect_again(&self, database: &str, timeout: Duration) -> Result<Client> {
        let deadline = Instant::now() + START;
        loop {
            match self.connect(database, timeout) {
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                other => return other.with_context(|| self.log()),
            }
        }
    }

    fn admin(&self, sql: &str) -> Result<()> {
        self.connect_again(OWNER, FILE_TIMEOUT)?.run(sql, None).map(|_| ()).map_err(|p| anyhow::anyhow!("{sql}: {}", p.describe()))
    }

    fn log(&self) -> String {
        let log = std::fs::read_to_string(self.folder.path().join("log")).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        lines[lines.len().saturating_sub(8)..].join("\n")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // The server ends its own processes. Killing only the server would leave one that is busy.
        self.halt();
        let deadline = Instant::now() + Duration::from_secs(8);
        while matches!(self.group.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Database for Server {
    fn schema(&self) -> Result<Schema> {
        catalog::read(&mut self.connect(APP, FILE_TIMEOUT)?, &self.theirs)
    }

    fn copy(&self) -> Result<Box<dyn Session + '_>> {
        let database = format!("copy_{}", self.copies.fetch_add(1, Ordering::SeqCst));
        self.admin(&format!("CREATE DATABASE {} TEMPLATE {APP}", name(&database)))?;
        let client = Some(self.connect_again(&database, self.timeout)?);
        Ok(Box::new(Copy { server: self, database, client }))
    }

    fn halt(&self) {
        // SAFETY: only sends a signal. The process is ours, and is not reaped before `self` is dropped.
        unsafe {
            libc::kill(self.group.id() as i32, libc::SIGQUIT);
        }
    }

    fn dialect(&self) -> Dialect {
        Dialect::Postgres
    }

    fn notes(&self) -> Vec<String> {
        std::iter::once(self.version.clone()).chain(self.allowed.iter().map(|p| format!("allowed to fail: {}", p.replace('\n', "; ")))).collect()
    }
}

struct Copy<'a> {
    server: &'a Server,
    database: String,
    client: Option<Client>,
}

impl Session for Copy<'_> {
    fn run(&mut self, sql: &str) -> Result<Answer, Box<Problem>> {
        match &mut self.client {
            Some(client) => client.run(sql, None),
            None => Err(Problem::ended(Ended::Disturbed, "not connected")),
        }
    }

    fn renew(&mut self) -> Result<()> {
        // It is busy with something that does not look at the time limit. The server restarts after this.
        if let Some(client) = self.client.take().filter(|c| c.stuck) {
            // SAFETY: only sends a signal. The process still holds our connection, so its id is not another's.
            unsafe { libc::kill(client.process, libc::SIGKILL) };
        }
        // After a crash the server ends every connection, also one that is made before it has noticed.
        std::thread::sleep(Duration::from_millis(200));
        self.client = Some(self.server.connect_again(&self.database, self.server.timeout)?);
        Ok(())
    }

    fn functions_that_ran(&mut self) -> Vec<String> {
        // The counts of the last second are not written yet. Before Postgres 15 this function did not exist.
        let _ = self.run("SELECT pg_stat_force_next_flush()");
        let rows = self.run("SELECT funcid FROM pg_stat_user_functions WHERE calls > 0").map(|a| a.rows).unwrap_or_default();
        rows.into_iter().filter_map(|mut r| r.pop().flatten()).collect()
    }
}

impl Drop for Copy<'_> {
    fn drop(&mut self) {
        self.client = None;
        // Fails when the server is already ending, and then its whole folder goes.
        if let Ok(mut admin) = self.server.connect(OWNER, FILE_TIMEOUT) {
            let _ = admin.run(&format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", name(&self.database)), None);
        }
    }
}

/// Postgres refuses to run as root, so then it runs as `nobody`. Not as `postgres`, which may own real databases here.
fn ordinary_user() -> Result<Option<(u32, u32)>> {
    // SAFETY: these take no pointers but a valid C string, and the result is read before any other call could change it.
    unsafe {
        if libc::geteuid() != 0 {
            return Ok(None);
        }
        let user = libc::getpwnam(c"nobody".as_ptr());
        if user.is_null() {
            bail!("Postgres does not run as root, and there is no user `nobody` to run it as. Run trimfuzz as an ordinary user");
        }
        Ok(Some(((*user).pw_uid, (*user).pw_gid)))
    }
}

fn command(program: &Path, folder: &Path, user: Option<(u32, u32)>) -> Command {
    let mut command = Command::new(program);
    command.current_dir(folder);
    // These name a database, a user or a password of someone's real server.
    for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("PG")) {
        command.env_remove(key);
    }
    if let Some((uid, gid)) = user {
        command.uid(uid).gid(gid);
    }
    command
}

fn init(command: impl Fn(&str) -> Command, folder: &Path) -> Result<()> {
    let mut why = String::new();
    // Not every system has the first one.
    for locale in ["C.UTF-8", "C"] {
        let mut init = command("initdb");
        init.arg("-D").arg(folder.join("data")).args(["-U", OWNER, "--auth=trust", "--no-sync", "-E", "UTF8", &format!("--locale={locale}")]);
        let out = proc::output_with_timeout(&mut init, START).context("cannot run `initdb`")?;
        if out.status.success() {
            return Ok(());
        }
        why = String::from_utf8_lossy(&out.stderr).trim().to_string();
    }
    bail!("`initdb` failed: {why}")
}

fn settings() -> Vec<String> {
    [
        // Only the socket in our folder.
        "listen_addresses=",
        // The data is thrown away at the end, so nothing has to survive a power cut.
        "fsync=off",
        "synchronous_commit=off",
        "full_page_writes=off",
        "max_wal_size=256MB",
        "shared_buffers=64MB",
        "temp_file_limit=1GB",
        "jit=off",
        "max_parallel_workers_per_gather=0",
        "track_functions=all",
        // Errors come back to us. The log is only for a server that breaks.
        "log_min_messages=log",
        "log_min_error_statement=panic",
        "log_checkpoints=off",
    ]
    .iter()
    .flat_map(|s| ["-c".to_string(), s.to_string()])
    .collect()
}

/// Every connection is a process of its own, and gets this much. It then reports that it is out of memory, and lives on.
fn limit_memory(command: &mut Command, megabytes: u64) {
    // macOS has no such limit.
    if cfg!(target_os = "macos") {
        return;
    }
    let bytes = megabytes.saturating_mul(1024 * 1024).max(256 * 1024 * 1024) as libc::rlim_t;
    let limit = libc::rlimit { rlim_cur: bytes, rlim_max: bytes };
    // SAFETY: `setrlimit` may be called between fork and exec, and `limit` is copied into the closure.
    unsafe {
        command.pre_exec(move || if libc::setrlimit(libc::RLIMIT_AS, &limit) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) });
    }
}
