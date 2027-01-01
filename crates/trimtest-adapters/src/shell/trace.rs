//! The recorded tier of shell tests: run a test under `strace` and keep what it asked the system for.
//!
//! Coverage tools see one language. A shell test starts programs in any language, and all of them open their files
//! through the kernel, so that is where this looks. It keeps every file of the repository that was opened, run or
//! checked, and what shows that a *new* file matters: the folders that were listed and the files that were not there.
//! A file that is only checked (`stat`) counts as used, because `make` and `[ a -nt b ]` decide by its time.
//!
//! Where the calls do not tell which files matter (the index of git, a server that ran before the test), the test
//! depends on every file. Where the trace itself is incomplete there is no recording.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use trimtest_core::adapter::{Accesses, EnvVars};
use trimtest_core::Command;

/// Calls that name a file, start a process, or make other calls invisible. `?`: not on every system.
const CALLS: &str = "?open,?openat,?openat2,?creat,?stat,?stat64,?lstat,?lstat64,?oldstat,?oldlstat,?newfstatat,?fstatat64,?statx,?access,?faccessat,?faccessat2,?readlink,?readlinkat,\
?execve,?execveat,?chdir,?fchdir,?getdents,?getdents64,?mkdir,?mkdirat,?mknod,?mknodat,?rename,?renameat,?renameat2,?link,?linkat,?symlink,?symlinkat,?truncate,?truncate64,\
?clone,?clone3,?fork,?vfork,?bind,?connect,?getsockname,?chroot,?pivot_root,?mount,?move_mount,?setns,?io_uring_setup,?open_by_handle_at";
/// How long to wait for what a test left running before the trace counts as incomplete.
const PATIENCE: Duration = Duration::from_secs(3);
/// Folders of programs that come with the system: what is there was not built from this repository.
const SYSTEM: &[&str] = &["/bin", "/sbin", "/usr/bin", "/usr/sbin", "/usr/lib", "/usr/lib64", "/usr/libexec", "/lib", "/lib64", "/nix/store"];
/// Sockets of the system. What answers there knows nothing of the repository.
const SYSTEM_SOCKETS: &[&str] = &["/run/systemd/", "/run/nscd/", "/run/dbus/", "/var/run/nscd/", "/var/run/dbus/", "/var/lib/sss/", "/run/avahi-daemon/", "/dev/log", "/tmp/.X11-unix/"];

/// The same in `/run/user/<uid>/`, where programs of the user listen as well (rootless Docker and Podman).
const USER_SOCKETS: &[&str] = &["bus", "systemd/", "gnupg/", "keyring/", "pulse/", "pipewire-", "wayland-", "dconf/", "at-spi/"];

/// What recordings are made with. They hold for one system: the same script takes other ways on another.
pub fn version() -> String {
    format!("open files 1, {} {}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Is there a tracer that works here?
pub fn available() -> bool {
    static WORKS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WORKS.get_or_init(|| {
        let traced = || {
            std::process::Command::new("strace")
                .args(["-D", "-f", "-y", "-o", "/dev/null", "--seccomp-bpf", "-e", "trace=execve,io_uring_setup", "-e", "inject=io_uring_setup:error=ENOSYS", "true"])
                .output()
        };
        let works = cfg!(target_os = "linux") && traced().is_ok_and(|o| o.status.success());
        if !works {
            eprintln!("trimtest: shell tests are measured with strace 5.3 or later, on Linux only. It did not work here, so they keep using the static graph.");
        }
        works
    })
}

/// `cmd`, traced into the file `out`.
pub fn traced(cmd: Command, out: &Path) -> (Command, EnvVars) {
    // `-D`: the test stays our child, so a server it leaves running does not hold us up. Through `io_uring` a program
    // opens files without a call for each, so it is told that there is none, as in many containers. Node does without.
    let strace = ["strace", "-D", "-f", "-y", "-q", "-s", "4096", "--seccomp-bpf", "-e", "inject=io_uring_setup:error=ENOSYS", "-e"].map(String::from);
    let argv = strace.into_iter().chain([format!("trace={CALLS}"), "-o".into(), out.to_string_lossy().into_owned(), "--".into()]).chain(cmd.argv).collect();
    (Command { cwd: cmd.cwd, argv }, Vec::new())
}

/// Read the trace in `file` once every process has ended. `Err`: why it is incomplete.
pub fn read(file: &Path, place: &Repo) -> Result<Accesses, String> {
    let until = std::time::Instant::now() + PATIENCE;
    loop {
        let bytes = std::fs::read(file).map_err(|e| format!("its trace could not be read: {e}"))?;
        let trace = String::from_utf8_lossy(&bytes);
        if ended(&trace) {
            return Reader::new(place).read(&trace);
        }
        if std::time::Instant::now() > until {
            return Err("it left a process running".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `1234 open(..) = 3`: the process, and what it did.
fn by(line: &str) -> Option<(i64, &str)> {
    let (pid, rest) = line.split_once(' ')?;
    Some((pid.parse().ok()?, rest.trim_start()))
}

/// Did every process in the trace end?
fn ended(trace: &str) -> bool {
    let mut alive = BTreeSet::new();
    for (pid, what) in trace.lines().filter_map(by) {
        if what.starts_with("+++ ") && !what.contains("superseded") {
            alive.remove(&pid);
        } else {
            alive.insert(pid);
        }
    }
    trace.ends_with('\n') && alive.is_empty()
}

/// The repository that is measured.
pub struct Repo {
    /// Its folder, without links.
    pub root: PathBuf,
    /// Where git keeps its data. A work tree has two.
    pub git: Vec<PathBuf>,
    /// The whole repository, where `root` is a folder in it.
    pub top: Option<PathBuf>,
    /// A copy of the test framework that is no part of the repository.
    pub framework: Option<PathBuf>,
    /// The folder of trimtest's own files.
    pub own: PathBuf,
    /// Names of the programs that the repository builds.
    pub builds: BTreeSet<String>,
    /// When the first test started.
    pub began: SystemTime,
    /// When the test started.
    pub started: SystemTime,
}

/// One call: its name, arguments and result, as `strace` writes them.
#[derive(Debug, PartialEq)]
struct Call<'a> {
    name: &'a str,
    args: Vec<&'a str>,
    result: &'a str,
}

impl<'a> Call<'a> {
    /// `name(args) = result`
    fn parse(line: &'a str) -> Option<Call<'a>> {
        let open = line.find('(')?;
        let name = &line[..open];
        let (mut args, mut depth, mut from) = (Vec::new(), 0usize, open + 1);
        let b = line.as_bytes();
        let mut i = open + 1;
        while i < b.len() {
            match b[i] {
                b'"' => {
                    i += 1;
                    while i < b.len() && b[i] != b'"' {
                        i += if b[i] == b'\\' { 2 } else { 1 };
                    }
                }
                // The path of a descriptor: `3</a/b>`. A `<` in it is escaped.
                b'<' if b[i - 1].is_ascii_digit() && b.get(i + 1) != Some(&b'<') && b[i - 1] != b'<' || b[i] == b'<' && line[..i].ends_with("AT_FDCWD") => {
                    while i < b.len() && b[i] != b'>' {
                        i += 1;
                    }
                }
                b'(' | b'[' | b'{' => depth += 1,
                b')' if depth == 0 => {
                    args.push(line[from..i].trim());
                    let result = line[i + 1..].trim_start().strip_prefix('=')?.trim();
                    return Some(Call { name, args, result });
                }
                b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    args.push(line[from..i].trim());
                    from = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        None
    }

    fn ok(&self) -> bool {
        self.result.starts_with(|c: char| c.is_ascii_digit())
    }
    fn failed(&self, error: &str) -> bool {
        self.result.strip_prefix("-1 ").is_some_and(|e| e.split(' ').next() == Some(error))
    }
    /// The file is not there.
    fn absent(&self) -> bool {
        self.failed("ENOENT") || self.failed("ENOTDIR")
    }
    fn arg(&self, i: usize) -> &'a str {
        self.args.get(i).copied().unwrap_or("")
    }
}

/// The text of `"a\tb"`.
fn text(arg: &str) -> Option<String> {
    let inner = arg.strip_prefix('@').unwrap_or(arg).strip_prefix('"')?;
    unescape(&inner[..inner.rfind('"')?])
}

fn unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        if b[i] != b'\\' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let c = *b.get(i + 1)?;
        i += 2;
        let octal = |c: &&u8| (b'0'..=b'7').contains(*c);
        match c {
            b'0'..=b'7' => {
                let n = b[i - 1..].iter().take(3).take_while(octal).count();
                out.push(b[i - 1..i - 1 + n].iter().fold(0u32, |v, d| v * 8 + u32::from(d - b'0')) as u8);
                i += n - 1;
            }
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'v' => out.push(0x0b),
            b'f' => out.push(0x0c),
            c => out.push(c),
        }
    }
    String::from_utf8(out).ok()
}

/// The path of a descriptor: `3</a/b>`.
fn descriptor(arg: &str) -> Option<PathBuf> {
    let inner = arg.split_once('<')?.1;
    let p = unescape(&inner[..inner.rfind('>')?])?;
    p.starts_with('/').then(|| PathBuf::from(p))
}

/// The folder a process starts in, as the first of its calls in `trace` say.
fn own_folder(trace: &[(i64, &str)], pid: i64) -> Option<PathBuf> {
    let calls = trace.iter().filter(|(p, _)| *p == pid).map(|(_, l)| *l).take_while(|l| !l.starts_with("chdir(") && !l.starts_with("fchdir(") && !l.starts_with("+++"));
    calls.filter_map(|l| l.split_once("AT_FDCWD<")).find_map(|(_, l)| descriptor(&format!("0<{}>", l.split('>').next()?)))
}

const UNFINISHED: &str = "<unfinished ...>";

fn starts_process(call: &str) -> bool {
    matches!(call, "fork" | "vfork" | "clone" | "clone3")
}

struct Reader<'a> {
    repo: &'a Repo,
    out: Accesses,
    /// The folder each process is in. Threads share theirs.
    folder: HashMap<i64, usize>,
    folders: Vec<Option<PathBuf>>,
    /// Processes that were seen before the call that started them had returned.
    early: BTreeSet<i64>,
    /// What the test made, and where its links lead.
    made: BTreeSet<PathBuf>,
    links: BTreeMap<PathBuf, PathBuf>,
    /// Links that were there before.
    known: HashMap<PathBuf, Option<PathBuf>>,
    /// The sockets its own servers listen on.
    served: BTreeSet<String>,
    /// Paths that were not there until the test made them.
    fresh: BTreeSet<PathBuf>,
    /// Sockets it connected to. They are judged when it is known which ones its own servers had.
    called: BTreeSet<String>,
    /// A path could not be completed.
    lost: bool,
}

impl<'a> Reader<'a> {
    fn new(repo: &'a Repo) -> Reader<'a> {
        Reader {
            repo,
            out: Accesses::default(),
            folder: HashMap::new(),
            folders: Vec::new(),
            early: BTreeSet::new(),
            made: BTreeSet::new(),
            links: BTreeMap::new(),
            known: HashMap::new(),
            served: BTreeSet::new(),
            fresh: BTreeSet::new(),
            called: BTreeSet::new(),
            lost: false,
        }
    }

    /// Every line in its order: a file counts as the test's own from when it made it.
    fn read(mut self, trace: &str) -> Result<Accesses, String> {
        let lines: Vec<(i64, &str)> = trace.lines().filter_map(by).collect();
        // Calls that others interrupted, by process.
        let mut begun: HashMap<i64, &str> = HashMap::new();
        for (at, &(pid, line)) in lines.iter().enumerate() {
            if line.starts_with("+++ ") {
                if !line.contains("superseded") {
                    // The system may use the number again.
                    self.folder.remove(&pid);
                    begun.remove(&pid);
                }
                continue;
            }
            if line.starts_with("--- ") {
                continue;
            }
            if !self.folder.contains_key(&pid) {
                let folder = self.first_folder(&begun, &lines[at..], pid);
                self.folder.insert(pid, folder);
                self.early.insert(pid);
            }
            if let Some(start) = line.trim_end().strip_suffix(UNFINISHED) {
                begun.insert(pid, start);
                continue;
            }
            let joined = match line.strip_prefix("<... ").and_then(|l| l.split_once(" resumed>")) {
                // Without its start it was read by an earlier process of that number.
                Some((_, end)) => format!("{}{end}", begun.remove(&pid).unwrap_or_default()),
                None => line.to_string(),
            };
            let Some(call) = Call::parse(&joined) else {
                // The last call of a process that was killed in it has no end.
                if joined.contains(UNFINISHED) || joined.trim_end().ends_with('?') {
                    continue;
                }
                return Err(format!("its trace has a line that could not be read: {}", joined.chars().take(120).collect::<String>()));
            };
            self.call(pid, &call)?;
            if self.lost {
                return Err("it is not known in which folder a process ran".into());
            }
        }
        // A path that the test makes and takes away again has to be free. What it leaves behind is there the next time,
        // so that does not count.
        for p in std::mem::take(&mut self.fresh) {
            if std::fs::symlink_metadata(&p).is_err() {
                self.out.absent.extend(self.rel(&p));
            }
        }
        // At the end, because a test often calls its server before that has started.
        if let Some(to) = self.called.iter().find(|to| !self.served.contains(*to)) {
            self.out.every.get_or_insert_with(|| format!("talks to a server that was running before ({to})"));
        }
        Ok(self.out)
    }

    /// The folder of a process that is seen for the first time, in the list `folders`.
    fn first_folder(&mut self, begun: &HashMap<i64, &str>, rest: &[(i64, &str)], pid: i64) -> usize {
        if self.folders.is_empty() {
            self.folders.push(Some(self.repo.root.clone()));
            return 0;
        }
        // It may run before the call that started it has returned. When several are on the way, it is not known which.
        let parents: Vec<(i64, bool)> = begun.iter().filter(|(_, c)| starts_process(c.split('(').next().unwrap_or(""))).map(|(p, c)| (*p, c.contains("CLONE_FS"))).collect();
        if let [(parent, shares)] = parents[..] {
            return self.child_folder(parent, shares);
        }
        let own = own_folder(rest, pid);
        self.folders.push(own);
        self.folders.len() - 1
    }

    fn child_folder(&mut self, parent: i64, shares: bool) -> usize {
        let of = self.folder[&parent];
        if shares {
            return of;
        }
        self.folders.push(self.folders[of].clone());
        self.folders.len() - 1
    }

    fn cwd(&self, pid: i64) -> Option<&Path> {
        self.folders[self.folder[&pid]].as_deref()
    }

    /// The path in argument `i`, which starts at the folder in argument `i - 1` if `at`.
    fn path(&mut self, pid: i64, c: &Call, i: usize, at: bool) -> Option<PathBuf> {
        let p = PathBuf::from(text(c.arg(i))?);
        if p.as_os_str().is_empty() {
            return None;
        }
        let base = if at { descriptor(c.arg(i - 1)) } else { None };
        if p.is_absolute() {
            return Some(p);
        }
        let base = base.or_else(|| self.cwd(pid).map(Path::to_path_buf));
        self.lost |= base.is_none();
        Some(base?.join(p))
    }

    fn call(&mut self, pid: i64, c: &Call) -> Result<(), String> {
        let at = c.name.contains("at") && !matches!(c.name, "stat" | "stat64" | "lstat" | "lstat64" | "oldstat" | "oldlstat" | "creat" | "truncate" | "truncate64") || c.name == "statx";
        let i = usize::from(at);
        match c.name {
            name if starts_process(name) => {
                let Ok(child) = c.result.split([' ', '<']).next().unwrap_or("").parse::<i64>() else { return Ok(()) };
                // One that ran before its start was reported is known, and may even have ended.
                if child > 0 && !self.early.remove(&child) {
                    let folder = self.child_folder(pid, c.args.iter().any(|a| a.contains("CLONE_FS")));
                    self.folder.insert(child, folder);
                }
            }
            "chdir" if c.ok() => {
                let Some(p) = self.path(pid, c, 0, false) else { return Err("it went to a folder with an unreadable name".into()) };
                let p = self.used(&p, true);
                let folder = self.folder[&pid];
                self.folders[folder] = Some(p);
            }
            "fchdir" if c.ok() => {
                let Some(p) = descriptor(c.arg(0)) else { return Err("it went to an unknown folder".into()) };
                let folder = self.folder[&pid];
                self.folders[folder] = Some(p);
            }
            "chroot" | "pivot_root" | "mount" | "move_mount" | "setns" if c.ok() => return Err(format!("it changed what paths mean ({})", c.name)),
            "io_uring_setup" | "open_by_handle_at" if c.ok() => return Err(format!("it can open files without naming them ({})", c.name)),
            "getdents" | "getdents64" => {
                if let Some(p) = descriptor(c.arg(0)).filter(|p| !self.is_made(p)) {
                    self.out.listed.extend(self.rel(&p));
                }
            }
            "bind" if c.ok() => self.served.extend(socket(c)),
            // The port the system chose for a server that asked for any.
            "getsockname" if c.ok() => self.served.extend(socket(c)),
            "connect" => self.connect(c),
            "symlink" | "symlinkat" if c.ok() => {
                if let (Some(to), Some(link)) = (text(c.arg(0)), self.path(pid, c, 1 + i, at)) {
                    let link = self.resolve(&link, false);
                    self.make(link.clone());
                    self.links.insert(link, PathBuf::from(to));
                }
            }
            "link" | "linkat" if c.ok() => {
                let (from, to) = (self.path(pid, c, i, at), self.path(pid, c, if at { 3 } else { 1 }, at));
                from.iter().for_each(|p| self.opened(p, true));
                if let Some(to) = to {
                    let to = self.resolve(&to, false);
                    self.make(to);
                }
            }
            "rename" | "renameat" | "renameat2" if c.ok() => {
                if let (Some(from), Some(to)) = (self.path(pid, c, i, at), self.path(pid, c, if at { 3 } else { 1 }, at)) {
                    self.moved(&from, &to);
                }
            }
            "mkdir" | "mkdirat" | "mknod" | "mknodat" => {
                if let Some(p) = self.path(pid, c, i, at) {
                    if c.ok() {
                        let p = self.resolve(&p, false);
                        self.make(p);
                    } else {
                        self.looked(&p, c, false);
                    }
                }
            }
            "execve" | "execveat" => {
                if let Some(p) = self.path(pid, c, i, at) {
                    if c.ok() {
                        if self.gains_rights(&p) {
                            return Err(format!("it runs {}, which has no extra rights while it is traced", p.display()));
                        }
                        let cwd = self.cwd(pid).map(Path::to_path_buf);
                        self.ran(&p, cwd.as_deref());
                    } else {
                        self.looked(&p, c, true);
                    }
                }
            }
            "open" | "openat" | "openat2" | "creat" => self.open(pid, c, i, at),
            "stat" | "stat64" | "lstat" | "lstat64" | "oldstat" | "oldlstat" | "newfstatat" | "fstatat64" | "statx" | "access" | "faccessat" | "faccessat2" | "readlink" | "readlinkat"
            | "truncate" | "truncate64" => {
                let itself = matches!(c.name, "lstat" | "lstat64" | "oldlstat" | "readlink" | "readlinkat") || c.args.iter().any(|a| a.contains("AT_SYMLINK_NOFOLLOW"));
                if let Some(p) = self.path(pid, c, i, at) {
                    self.looked(&p, c, !itself);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn open(&mut self, pid: i64, c: &Call, i: usize, at: bool) {
        let Some(p) = self.path(pid, c, i, at) else { return };
        let flags = if c.name == "creat" { "O_CREAT|O_TRUNC" } else { c.args[i + 1..].iter().find(|a| a.contains("O_")).copied().unwrap_or("") };
        let has = |f: &str| flags.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_').any(|x| x == f);
        if !c.ok() {
            return self.looked(&p, c, !has("O_NOFOLLOW"));
        }
        // An unnamed file in this folder.
        if has("O_TMPFILE") {
            return;
        }
        let real = self.resolve(&p, true);
        if has("O_CREAT") && !self.is_made(&real) {
            let born = std::fs::symlink_metadata(&real).and_then(|m| m.created());
            // With O_TRUNC nothing of an older file is left, though one of the repository may show that it was changed.
            // A file that is gone again was the test's own.
            if has("O_EXCL") || born.map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |t| t >= self.repo.started) || has("O_TRUNC") && self.rel(&real).is_none() {
                return self.make(real);
            }
        }
        // What is only written elsewhere does not change what the test does.
        if has("O_WRONLY") && self.rel(&real).is_none() {
            return;
        }
        self.opened(&p, true);
        // What the system itself says it opened.
        if let Some(said) = descriptor(c.result).filter(|d| *d != real && !self.is_made(d)) {
            self.note(&said);
        }
    }

    /// A call that asks about a file without opening it, or that failed.
    fn looked(&mut self, p: &Path, c: &Call, follow: bool) {
        if c.absent() {
            let p = self.resolve(p, follow);
            if !self.is_made(&p) {
                self.out.absent.extend(self.rel(&p));
            }
        } else if c.ok() && c.args.iter().any(|a| a.contains("S_IFDIR")) {
            self.used(p, follow);
        } else {
            let real = self.resolve(p, follow);
            if !self.is_made(&real) {
                if let (Some(to), Some(rel)) = (self.link(&real), self.rel(&real)) {
                    self.out.targets.insert(rel, to.to_string_lossy().into_owned());
                }
                self.note(&real);
            }
        }
    }

    /// A folder was used, though not listed.
    fn used(&mut self, p: &Path, follow: bool) -> PathBuf {
        let p = self.resolve(p, follow);
        if !self.is_made(&p) {
            self.out.folders.extend(self.rel(&p));
        }
        p
    }

    /// A file was opened or run.
    fn opened(&mut self, p: &Path, follow: bool) {
        let real = self.resolve(p, follow);
        if self.is_made(&real) || real.starts_with("/proc") || real.starts_with("/dev") || real.starts_with("/sys") {
            return;
        }
        self.note(&real);
        if self.in_git(&real) {
            return;
        }
        if self.rel(&real).is_none() && !real.starts_with(&self.repo.own) && real.is_file() {
            self.out.outside.entry(real.clone()).or_default();
            // Python only checks the time of the file that it has compiled.
            if let Some(source) = compiled_from(&real).filter(|p| p.is_file()) {
                self.out.outside.entry(source).or_default();
            }
            self.left_behind(&real);
        }
    }

    /// A file outside the repository may hold what an earlier test made of files in it.
    fn left_behind(&mut self, real: &Path) {
        if self.out.every.is_none() {
            let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")));
            let temporary = [std::env::temp_dir(), "/tmp".into(), "/var/tmp".into()].into_iter().chain(cache).any(|t| real.starts_with(t));
            let recent = std::fs::metadata(real).is_ok_and(|m| [m.modified(), m.created()].into_iter().flatten().any(|t| t >= self.repo.began));
            let outside = self.repo.top.as_ref().and_then(|t| real.strip_prefix(t).ok()).filter(|_| !real.starts_with(&self.repo.root));
            // Node names what is in its cache after the content it was made from. Python, Go and ccache check what they find
            // in theirs.
            let safe = real.components().any(|c| ["node-compile-cache", "__pycache__", "go-build", "ccache", "fontconfig"].iter().any(|n| c.as_os_str() == *n));
            if let Some(p) = outside {
                self.out.every = Some(format!("uses {}, which is outside the folder that trimtest looks at", p.display()));
            } else if (temporary || recent) && !safe {
                self.out.every = Some(format!("reads {}, which an earlier run left", real.display()));
            }
        }
    }

    /// Is this git's own data? Git names the files it tracks in its index and holds their content: what it does with
    /// them is not seen. A submodule has its own (`modules/x/index`).
    fn in_git(&mut self, real: &Path) -> bool {
        let Some(p) = self.repo.git.iter().find_map(|g| real.strip_prefix(g).ok()) else { return false };
        let has = |name: &str| p.components().any(|c| c.as_os_str() == name);
        if p.file_name().is_some_and(|n| n == "index") || has("objects") && !has("info") {
            self.out.every.get_or_insert_with(|| "asks git about the files of the repository".to_string());
        }
        true
    }

    /// The system ignores the setuid bit of a traced program (`sudo`), so the test may have taken another way.
    #[cfg(unix)]
    fn gains_rights(&mut self, p: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let real = self.resolve(p, true);
        let me = std::fs::metadata("/proc/self").map_or(0, |m| m.uid());
        me != 0 && std::fs::metadata(real).is_ok_and(|m| m.mode() & 0o4000 != 0 && m.uid() != me)
    }
    #[cfg(not(unix))]
    fn gains_rights(&mut self, _: &Path) -> bool {
        false
    }

    fn ran(&mut self, p: &Path, cwd: Option<&Path>) {
        let real = self.resolve(p, true);
        self.opened(p, true);
        // The system opens the program that a script names in its first line without a call.
        if let Some(program) = interpreter(&real).and_then(|i| if i.is_absolute() { Some(i) } else { Some(cwd?.join(i)) }).filter(|i| *i != real) {
            self.ran(&program, None);
        }
        if !SYSTEM.iter().any(|s| real.starts_with(s)) {
            if let Some(run) = self.out.outside.get_mut(&real) {
                *run = true;
            }
        }
        let Some(name) = real.file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
        let called = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let installed = self.rel(&real).is_none() && !self.is_made(&real) && !SYSTEM.iter().any(|s| real.starts_with(s));
        if installed && (self.repo.builds.contains(&name) || self.repo.builds.contains(&called)) {
            self.out.every.get_or_insert_with(|| format!("runs {}, which may be built from the repository", real.display()));
        }
    }

    fn moved(&mut self, from: &Path, to: &Path) {
        let (from, to) = (self.resolve(from, false), self.resolve(to, false));
        if !self.is_made(&from) {
            self.note(&from);
            // What was in the folder has another name from now on.
            // By now it may be back, or gone.
            if self.rel(&from).is_some() && !from.is_file() && !to.is_file() {
                self.out.every.get_or_insert_with(|| "moves a folder of the repository".to_string());
            }
        }
        let inside: Vec<(PathBuf, PathBuf)> = self.links.iter().filter_map(|(l, t)| Some((to.join(l.strip_prefix(&from).ok()?), t.clone()))).collect();
        self.make(to.clone());
        // `join("")` ends in a slash.
        self.links.extend(inside.into_iter().map(|(l, t)| (l.components().collect(), t)));
    }

    fn connect(&mut self, c: &Call) {
        if !c.ok() && !c.failed("EINPROGRESS") {
            return;
        }
        let Some(to) = socket(c) else { return };
        let of_user = to.strip_prefix("/run/user/").and_then(|p| Some(p.split_once('/')?.1));
        let of_system = to.starts_with('/') && (SYSTEM_SOCKETS.iter().any(|s| to.starts_with(s)) || of_user.is_some_and(|n| USER_SOCKETS.iter().any(|s| n.starts_with(s)))) || to.ends_with(":53");
        if of_system || self.served.contains(&to) {
            return;
        }
        // Also when it succeeded: a UDP socket connects to nothing, and Python's own server starts with one.
        self.called.insert(to);
    }

    fn make(&mut self, p: PathBuf) {
        if self.rel(&p).is_some() && !self.is_made(&p) {
            self.fresh.insert(p.clone());
        }
        self.links.remove(&p);
        self.made.insert(p);
    }

    fn is_made(&self, p: &Path) -> bool {
        p.ancestors().any(|a| self.made.contains(a))
    }

    /// The path below the repository, without its git data and trimtest's own files.
    fn rel(&self, p: &Path) -> Option<String> {
        if p.starts_with(&self.repo.own) || self.repo.framework.as_deref() == Some(p) || self.repo.git.iter().any(|g| p.starts_with(g)) {
            return None;
        }
        p.strip_prefix(&self.repo.root).ok()?.to_str().map(String::from)
    }

    /// Something that exists, a file unless the disk says otherwise.
    fn note(&mut self, real: &Path) {
        let Some(rel) = self.rel(real) else { return };
        if real.is_dir() {
            self.out.folders.insert(rel);
        } else {
            self.out.files.insert(rel);
        }
    }

    /// Where the link `p` leads, if it is one.
    fn link(&mut self, p: &Path) -> Option<PathBuf> {
        if let Some(to) = self.links.get(p) {
            return Some(to.clone());
        }
        if self.is_made(p) {
            return None;
        }
        self.known.entry(p.to_path_buf()).or_insert_with(|| std::fs::read_link(p).ok()).clone()
    }

    /// The path without links and `..`. Links of the repository on the way are used, too.
    fn resolve(&mut self, p: &Path, follow: bool) -> PathBuf {
        use std::path::Component;
        // `/proc/self` is this process here.
        if p.starts_with("/proc") || p.starts_with("/dev") {
            return p.to_path_buf();
        }
        let mut rest: Vec<std::ffi::OsString> = Vec::new();
        let push =
            |rest: &mut Vec<std::ffi::OsString>, p: &Path| rest.extend(p.components().rev().filter(|c| !matches!(c, Component::RootDir | Component::CurDir)).map(|c| c.as_os_str().to_os_string()));
        push(&mut rest, p);
        let (mut at, mut hops) = (PathBuf::from("/"), 0);
        while let Some(name) = rest.pop() {
            if name == ".." {
                at.pop();
                continue;
            }
            at.push(&name);
            if rest.is_empty() && !follow || hops > 40 {
                continue;
            }
            if let Some(to) = self.link(&at) {
                hops += 1;
                if !self.is_made(&at) {
                    if let Some(rel) = self.rel(&at) {
                        self.out.targets.insert(rel, to.to_string_lossy().into_owned());
                    }
                    self.out.links.extend(self.rel(&at));
                    // A link to a folder: the files below it are known by this name as well.
                    let whole = rest.iter().rev().fold(at.clone(), |p, n| p.join(n));
                    self.out.links.extend(self.rel(&whole));
                }
                at.pop();
                if to.is_absolute() {
                    at = PathBuf::from("/");
                }
                push(&mut rest, &to);
            }
        }
        at
    }
}

/// `a/x.py` for `a/__pycache__/x.cpython-313.pyc`.
fn compiled_from(file: &Path) -> Option<PathBuf> {
    let (name, folder) = (file.file_name()?.to_str()?, file.parent()?);
    let module = name.strip_suffix(".pyc")?.split('.').next()?;
    (folder.file_name()? == "__pycache__").then(|| folder.with_file_name(format!("{module}.py")))
}

/// The program in the first line of a script.
fn interpreter(script: &Path) -> Option<PathBuf> {
    use std::io::Read;
    let mut start = [0u8; 256];
    let n = std::fs::File::open(script).and_then(|mut f| f.read(&mut start)).ok()?;
    let line = start[..n].strip_prefix(b"#!")?.split(|b| *b == b'\n').next()?;
    Some(PathBuf::from(String::from_utf8_lossy(line).split_whitespace().next()?))
}

/// The address in a `bind` or `connect`, if it is one of this computer.
fn socket(c: &Call) -> Option<String> {
    let a = c.arg(1);
    let after = |key: &str| a.split_once(key).map(|(_, v)| v);
    if a.contains("AF_UNIX") {
        let path = after("sun_path=")?;
        let abstract_name = path.starts_with('@');
        let end = path.trim_end_matches(['}', ' ']);
        return text(end).map(|p| if abstract_name { format!("@{p}") } else { p });
    }
    let port = after("port=htons(")?.split(')').next()?;
    let local = a.contains("\"127.") || a.contains("\"::1\"") || a.contains("\"::ffff:127.") || a.contains("\"0.0.0.0\"") || a.contains("\"::\"");
    local.then(|| format!("port:{port}"))
}

// Traces come from Linux, and their paths are no paths on Windows.
#[cfg(all(test, unix))]
#[path = "trace_tests.rs"]
mod tests;
