//! `trimtest verify`: mutate the changed code and check that the selected tests catch it.
//!
//! One mutation at a time is written to a changed source file, the selection is recomputed on the mutated
//! tree and run, and when it passes the full suite is run as the oracle. The original bytes of every file we
//! touch are kept in memory and written back after each mutation, on error, on panic and on Ctrl-C, so
//! uncommitted edits are never lost and the tree is never left mutated.

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use trimtest_core::adapter::{join, Adapter};
use trimtest_core::config::Config;
use trimtest_core::map::Map;
use trimtest_core::select::AdapterSelection;
use trimtest_core::Selection;

use super::shared::{commands, compute, limit, nothing_to_run, run_process, run_shape, Computed, Outcome};
use crate::{Level, Scope, TierArg};

/// Exit code when a mutation escaped the selected tests (see the exit-codes page).
pub(crate) const EXIT_MISS: i32 = 4;
/// Exit code when some mutations could not be judged (unstable or timed out) but none was a miss.
pub(crate) const EXIT_INCONCLUSIVE: i32 = 3;
/// Default per-command limit: a mutant can loop forever.
const DEFAULT_TIMEOUT_SECS: u64 = 600;

/// The flags of `trimtest verify`.
pub(crate) struct VerifyOpts {
    pub(crate) base: Option<String>,
    pub(crate) mutations: usize,
    pub(crate) seed: u64,
    pub(crate) timeout: Option<u64>,
    pub(crate) json: bool,
    pub(crate) tier: TierArg,
    pub(crate) scope: Scope,
}

// ---------------------------------------------------------------------------------------------------------
// Restoring files

type Pending = Vec<(PathBuf, Option<Vec<u8>>)>;

/// Files to put back: path and original bytes (`None` = the file did not exist, so remove it).
static PENDING: Mutex<Pending> = Mutex::new(Vec::new());

fn pending() -> std::sync::MutexGuard<'static, Pending> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Write every pending file back and forget it. Best effort per file; returns the paths that failed.
fn restore_all() -> Vec<PathBuf> {
    let mut failed = Vec::new();
    for (p, bytes) in pending().drain(..) {
        let r = match bytes {
            Some(b) => write_source(&p, &b),
            None => match std::fs::remove_file(&p) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                r => r,
            },
        };
        if r.is_err() {
            failed.push(p);
        }
    }
    failed
}

/// Restores on drop, so an error or panic cannot leave a mutant behind.
struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        for p in restore_all() {
            eprintln!("trimtest: ERROR: could not restore {}; restore it from git or your editor history", p.display());
        }
    }
}

/// What a signal does once the runners are gone: put every file back. Ctrl-C and SIGTERM end up here even
/// when the main thread is blocked waiting for a runner.
fn restore_after_signal() -> i32 {
    for p in restore_all() {
        eprintln!("trimtest: ERROR: could not restore {}", p.display());
    }
    eprintln!("trimtest: interrupted; every file was restored");
    130
}

/// [`write_source`] for a change that a signal's cleanup has to be able to undo. Returns `false`, having
/// written nothing, once `interrupted`. It holds the pending list, as the restore does, so a write either ends
/// before the restore starts or sees the interruption.
fn write_unless_interrupted(path: &Path, bytes: &[u8], interrupted: impl Fn() -> bool) -> std::io::Result<bool> {
    let _restoring = pending();
    if interrupted() {
        return Ok(false);
    }
    write_source(path, bytes).map(|()| true)
}

/// Put a mutant, or the original it replaced, in place. After a signal nothing more is written: this thread
/// waits for the signal's cleanup to end the process.
fn write_mutation(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if !write_unless_interrupted(path, bytes, crate::signals::received)? {
        loop {
            std::thread::park();
        }
    }
    Ok(())
}

/// Python validates a cached `.pyc` by the source's mtime (whole seconds) and size, and a mutation such as
/// `+` -> `-` keeps the size. Writing the mutant and then the original back within one second would let the
/// mutant's bytecode be reused for the original, so each write to a `.py` file drops that module's caches.
fn drop_bytecode(path: &Path) {
    if path.extension().and_then(|e| e.to_str()) != Some("py") {
        return;
    }
    let (Some(dir), Some(stem)) = (path.parent(), path.file_stem().and_then(|s| s.to_str())) else { return };
    let Ok(entries) = std::fs::read_dir(dir.join("__pycache__")) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.strip_prefix(stem).is_some_and(|rest| rest.starts_with('.') && name.ends_with(".pyc")) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Write `bytes` to `path` and invalidate any bytecode compiled from the previous contents.
///
/// A `.pyc` (anywhere, `PYTHONPYCACHEPREFIX` included) is valid for a source with the same whole-second mtime and
/// size, and equal-size mutants are common. The new contents therefore always get a different second from the
/// old ones, so a cache made from one version is never taken for the other.
fn write_source(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let secs = |t: std::time::SystemTime| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let before = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let r = std::fs::write(path, bytes);
    drop_bytecode(path);
    if let (Some(before), true) = (before, r.is_ok()) {
        if let Ok(now) = std::fs::metadata(path).and_then(|m| m.modified()) {
            if secs(now) == secs(before) {
                let _ = std::fs::File::options().write(true).open(path).and_then(|f| f.set_modified(before + std::time::Duration::from_secs(2)));
            }
        }
    }
    r
}

/// The Python cache prefix verify gives its runners: a directory that does not exist, so nothing is read from it.
/// One left behind by an earlier run is removed; if that fails the command must not start, or it could read it.
fn empty_cache_prefix(dir: &Path) -> Result<PathBuf> {
    let prefix = dir.join("verify-pycache");
    match std::fs::remove_dir_all(&prefix) {
        Ok(()) => Ok(prefix),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(prefix),
        Err(e) => Err(e).with_context(|| format!("cannot empty {}, so Python could read a stale bytecode cache from it", prefix.display())),
    }
}

/// The Ruby bootsnap compile cache verify gives its runners: a directory verify owns, emptied before every command.
/// Bootsnap keys an entry on a file's whole-second mtime, which a mutant and the version written just before it can
/// share, so no command may load what an earlier version of a source left there. Rails reads `BOOTSNAP_CACHE_DIR`,
/// so the user's own `tmp/cache/bootsnap` is neither read nor changed.
fn empty_bootsnap_cache(dir: &Path) -> Result<PathBuf> {
    let cache = dir.join("verify-bootsnap");
    match std::fs::remove_dir_all(&cache) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("cannot empty {}, so Ruby could load a stale bootsnap cache from it", cache.display())),
    }
    std::fs::create_dir_all(&cache).with_context(|| format!("cannot create {}", cache.display()))?;
    Ok(cache)
}

fn arm(path: &Path, original: Option<Vec<u8>>) {
    pending().push((path.to_path_buf(), original));
}

// ---------------------------------------------------------------------------------------------------------
// Mutation operators (ported from bench/bench.py)

type Ops = &'static [(&'static str, &'static str)];

const EQ: Ops = &[(" == ", " != "), (" != ", " == "), (" < ", " >= "), (" > ", " <= "), (r" \+ ", " - ")];

/// Operators for a file extension, or `None` when the language is not supported.
fn operators(ext: &str) -> Option<Vec<(&'static str, &'static str)>> {
    let tail: Ops = match ext {
        "rb" | "go" | "swift" | "kt" => &[(r"\btrue\b", "false"), (" && ", " || "), (r"return 0\b", "return 1")],
        "php" => &[(r"\btrue\b", "false"), (" && ", " || "), ("return 0;", "return 1;")],
        "rs" => &[(r"\btrue\b", "false"), (" && ", " || ")],
        "py" => &[(r"\bTrue\b", "False"), (r"\band\b", "or"), (r"return 0\b", "return 1")],
        "java" | "dart" | "cs" => &[(r"\btrue\b", "false"), (" && ", " || "), ("return 0;", "return 1;")],
        "ex" => &[(r"\btrue\b", "false"), (" && ", " || "), (" and ", " or ")],
        "sql" => &[(r"\btrue\b", "false"), (r"(?i) and ", " or ")],
        "ts" | "tsx" | "js" | "mjs" => &[(r"\btrue\b", "false"), (" && ", " || "), (r"return 0\b", "return 1")],
        _ => return None,
    };
    let head: Ops = match ext {
        "php" => &[(" == ", " != "), (" === ", " !== "), (" != ", " == "), (" < ", " >= "), (" > ", " <= "), (r" \+ ", " - ")],
        "ts" | "tsx" | "js" | "mjs" => &[(" === ", " !== "), (" !== ", " === "), (" < ", " >= "), (" > ", " <= "), (r" \+ ", " - ")],
        "sql" => &[(" = ", " <> "), (" <> ", " = "), (" < ", " >= "), (" > ", " <= "), (r" \+ ", " - "), (r" \* ", " / ")],
        _ => EQ,
    };
    Some(head.iter().chain(tail.iter()).copied().collect())
}

/// Lines starting like this are comments, imports or assertions: never mutated.
const SKIP_PREFIXES: &[&str] = &["//", "--", "#", "*", "/*", "import ", "from ", "use ", "package ", "assert", "debug_assert"];

/// True for files that are tests or tooling rather than product code (mutating those proves nothing).
fn is_test_path(rel: &str) -> bool {
    let s = format!("/{}", rel.replace('\\', "/"));
    const DIRS: &[&str] = &[
        "/test/",
        "/tests/",
        "/__tests__/",
        "/testdata/",
        "/examples/",
        "/docs/",
        "/node_modules/",
        "/.venv/",
        "/envs/",
        "/target/",
        "/benchmarks/",
        "/src/test/",
        "/.dart_tool/",
        "/integration_test/",
        "/Tests/",
        "/.build/",
        "/spec/",
        "/vendor/",
        "/bin/",
        "/obj/",
        "/deps/",
        "/_build/",
    ];
    if DIRS.iter().any(|d| s.contains(d)) {
        return true;
    }
    let name = s.rsplit('/').next().unwrap_or("");
    let stem_hit = [".test.", ".spec."].iter().any(|m| name.contains(m));
    let suffix_hit = ["_test.go", "_test.py", "conftest.py", "_spec.rb", "Test.php", "_test.dart", "_test.ts", "_test.js", "Test.java", "Tests.java", "Test.kt", "Tests.kt", "_test.sql", "_tests.sql"]
        .iter()
        .any(|m| name.ends_with(m));
    stem_hit || suffix_hit || name.starts_with("test_") || name.ends_with(".config.js") || name.ends_with(".config.ts")
}

/// One place a mutation can go.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub(crate) file: String,
    /// Zero-based line index.
    pub(crate) line: usize,
    pub(crate) pattern: &'static str,
    pub(crate) replacement: &'static str,
}

/// Mutation candidates in `text`, restricted to the (one-based) lines in `only` (`None` = every line).
/// Comments, docstrings and matches inside string literals are skipped.
pub(crate) fn candidates(file: &str, ext: &str, text: &str, only: Option<&[usize]>) -> Vec<Candidate> {
    let Some(ops) = operators(ext) else { return Vec::new() };
    let compiled: Vec<(Regex, &'static str, &'static str)> = ops.iter().filter_map(|(p, r)| Some((Regex::new(p).ok()?, *p, *r))).collect();
    let docstrings = matches!(ext, "py" | "ex");
    let mut in_doc = false;
    let mut out = Vec::new();
    for (i, raw) in text.split('\n').enumerate() {
        let line = raw.trim_end_matches('\r');
        if docstrings {
            let n = line.matches("\"\"\"").count() + line.matches("'''").count();
            if in_doc || n > 0 {
                if n % 2 == 1 {
                    in_doc = !in_doc;
                }
                continue;
            }
        }
        let t = line.trim();
        if t.is_empty() || SKIP_PREFIXES.iter().any(|p| t.starts_with(p)) {
            continue;
        }
        if let Some(only) = only {
            if !only.contains(&(i + 1)) {
                continue;
            }
        }
        for (rx, pattern, replacement) in &compiled {
            if let Some(m) = rx.find(line) {
                let before = &line[..m.start()];
                if before.matches('"').count() % 2 == 0 && before.matches('\'').count() % 2 == 0 {
                    out.push(Candidate { file: file.to_string(), line: i, pattern, replacement });
                }
            }
        }
    }
    out
}

/// `text` with the first match of `c` on its line replaced (line endings are kept), and the trimmed line
/// before and after. `None` if the line no longer matches.
pub(crate) fn mutate(text: &str, c: &Candidate) -> Option<(String, String, String)> {
    let rx = Regex::new(c.pattern).ok()?;
    let mut out = String::with_capacity(text.len());
    let mut changed = None;
    for (i, seg) in text.split_inclusive('\n').enumerate() {
        if i != c.line {
            out.push_str(seg);
            continue;
        }
        let body = seg.trim_end_matches(['\n', '\r']);
        let eol = &seg[body.len()..];
        let m = rx.find(body)?;
        let mutated = format!("{}{}{}", &body[..m.start()], c.replacement, &body[m.end()..]);
        changed = Some((body.trim().to_string(), mutated.trim().to_string()));
        out.push_str(&mutated);
        out.push_str(eol);
    }
    changed.map(|(b, a)| (out, b, a))
}

/// Small deterministic generator (splitmix64) so `--seed` reproduces a run without a `rand` dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn shuffle<T>(v: &mut [T], rng: &mut Rng) {
    for i in (1..v.len()).rev() {
        v.swap(i, (rng.next() % (i as u64 + 1)) as usize);
    }
}

// ---------------------------------------------------------------------------------------------------------
// Changed lines

/// The new-file line numbers touched since `reference`, or `None` when git cannot say (untracked file, no
/// usable reference): then every line counts as changed, which only ever means more candidates.
fn changed_lines(root: &Path, reference: &str, file: &str) -> Option<Vec<usize>> {
    if reference.is_empty() || reference == "full" || reference == "none" {
        return None;
    }
    let out = std::process::Command::new("git").arg("-C").arg(root).args(["diff", "-U0", "--no-color", "--no-ext-diff", reference, "--", file]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let lines = parse_hunks(&String::from_utf8_lossy(&out.stdout));
    if lines.is_empty() {
        None
    } else {
        Some(lines)
    }
}

/// New-file line numbers of every `@@ -a,b +c,d @@` hunk in a zero-context diff.
pub(crate) fn parse_hunks(diff: &str) -> Vec<usize> {
    let mut lines = Vec::new();
    for l in diff.lines().filter(|l| l.starts_with("@@")) {
        let Some(plus) = l.split_whitespace().find(|w| w.starts_with('+')) else { continue };
        let spec = &plus[1..];
        let (start, count) = match spec.split_once(',') {
            Some((s, c)) => (s.parse::<usize>().unwrap_or(0), c.parse::<usize>().unwrap_or(1)),
            None => (spec.parse::<usize>().unwrap_or(0), 1),
        };
        lines.extend(start..start + count);
    }
    lines
}

// ---------------------------------------------------------------------------------------------------------
// Running

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Res {
    Pass,
    Fail,
    Timeout,
}

/// Run one adapter's part of a selection. A failing command ends it; a timed-out one sets `timed_out` (kept even
/// when a later command cannot start) and the next command still runs.
fn run_adapter(root: &Path, a: &dyn Adapter, s: &AdapterSelection, reference: bool, timeout: Option<std::time::Duration>, level: Level, timed_out: &mut bool) -> Result<Res> {
    let tests: Vec<String> = s.selected.iter().map(|t| t.test.clone()).collect();
    let full = s.full.is_some();
    if nothing_to_run(a, s) {
        return Ok(Res::Pass);
    }
    // A selection runs the commands `run` would use. The reference suite keeps the bare command: it is there
    // to find tests the selection cannot see.
    let (shaped, size) = run_shape(a, s);
    let full = if reference { full } else { shaped };
    let batches: Vec<Vec<String>> = if full { vec![Vec::new()] } else { tests.chunks(size).map(|c| c.to_vec()).collect() };
    for batch in batches {
        for (cmd, _) in commands(a, &batch, full) {
            if crate::signals::received() {
                bail!("interrupted");
            }
            let dir = root.join(join("", &cmd.cwd));
            let mut p = trimtest_core::proc::command(&cmd.argv, &dir);
            // The tree is swapped between versions of one file within a second: Python would reuse a `.pyc`
            // compiled from the other version (it checks only a whole-second mtime and the size). Write none, and
            // read none: the prefix names a directory nothing is ever written to, so neither a cache beside the
            // source nor one under the user's own prefix is consulted.
            // The directory is removed before every command, so nothing a runner (or `py_compile`) wrote there
            // for an earlier version of the source is ever read.
            let prefix = empty_cache_prefix(&Map::dir(root))?;
            p.env("PYTHONDONTWRITEBYTECODE", "1").env("PYTHONPYCACHEPREFIX", prefix);
            // Ruby's bootsnap cache gets the same treatment: emptied here, before every command, and pointed at.
            let bootsnap = empty_bootsnap_cache(&Map::dir(root))?;
            p.env("BOOTSNAP_CACHE_DIR", bootsnap);
            if level != Level::Verbose {
                p.stdout(Stdio::null()).stderr(Stdio::null());
            }
            match run_process(&mut p, timeout).with_context(|| format!("failed to start `{}`; is it installed?", cmd.argv[0]))? {
                Outcome::Passed => {}
                Outcome::Failed => return Ok(Res::Fail),
                Outcome::TimedOut => *timed_out = true,
            }
        }
    }
    Ok(if *timed_out { Res::Timeout } else { Res::Pass })
}

/// Run a selection quietly (verbose shows the runner output). Stops at the first failing command.
fn run_quiet(root: &Path, c: &Computed, reference: bool, timeout: Option<std::time::Duration>, level: Level) -> Result<Res> {
    let mut result = Res::Pass;
    for (a, s) in c.adapters.iter().zip(&c.sel.adapters) {
        match run_adapter(root, a.as_ref(), s, reference, timeout, level, &mut false)? {
            Res::Fail => return Ok(Res::Fail),
            Res::Timeout => result = Res::Timeout,
            Res::Pass => {}
        }
    }
    Ok(result)
}

/// What the reference suite did, project by project: the ones that failed and whether any timed out.
struct Reference {
    failed: std::collections::BTreeSet<String>,
    /// Projects whose runner could not start. Also in `failed`, so they never turn a verdict into a MISS.
    unrunnable: std::collections::BTreeSet<String>,
    timed_out: bool,
    /// The projects that timed out, so a hang in one cannot hide what a mutation did to another.
    timed_out_in: std::collections::BTreeSet<String>,
}

/// Does this newly failing project say nothing about the selection? A project that timed out (here or on the
/// unmodified tree) or whose runner could not start here only is not a test failure.
fn unjudgeable(mutated: &Reference, clean: &Reference, p: &str) -> bool {
    mutated.timed_out_in.contains(p) || clean.timed_out_in.contains(p) || (mutated.unrunnable.contains(p) && !clean.unrunnable.contains(p))
}

/// The newly failing projects that really failed. One that hung or could not start beside them neither hides
/// nor makes a miss: a genuine failure elsewhere is still judged.
fn genuine_failures<'a>(mutated: &Reference, clean: &Reference, newly: &[&'a String]) -> Vec<&'a String> {
    newly.iter().copied().filter(|p| !unjudgeable(mutated, clean, p)).collect()
}

/// Run the whole reference suite without stopping at the first failing project, so the failures can be
/// attributed: a project that already fails on the unmodified tree must not be blamed on a mutation.
fn run_reference(root: &Path, c: &Computed, timeout: Option<std::time::Duration>, level: Level) -> Result<Reference> {
    let mut r = Reference { failed: Default::default(), unrunnable: Default::default(), timed_out: false, timed_out_in: Default::default() };
    for (a, s) in c.adapters.iter().zip(&c.sel.adapters) {
        let mut timed_out = false;
        let ran = run_adapter(root, a.as_ref(), s, true, timeout, level, &mut timed_out);
        r.timed_out |= timed_out;
        if timed_out {
            r.timed_out_in.insert(s.adapter.clone());
        }
        match ran {
            Ok(Res::Fail) => {
                r.failed.insert(s.adapter.clone());
            }
            Ok(Res::Timeout) => {
                // Cannot be told from a failure when the unmodified tree does it too.
                r.failed.insert(s.adapter.clone());
            }
            Ok(Res::Pass) => {}
            Err(e) if crate::signals::received() => return Err(e),
            Err(_) => {
                // A runner that cannot start (a tool that is not installed) is that project's problem, and it is
                // the same on both trees: record it and keep what the other projects showed.
                r.failed.insert(s.adapter.clone());
                r.unrunnable.insert(s.adapter.clone());
            }
        }
    }
    Ok(r)
}

fn selected_tests(sel: &Selection) -> Vec<String> {
    sel.adapters.iter().flat_map(|a| a.selected.iter().map(|t| t.test.clone())).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Verdict {
    Caught,
    Survived,
    Miss,
    Unstable,
    Inconclusive,
}

impl Verdict {
    fn name(self) -> &'static str {
        match self {
            Verdict::Caught => "CAUGHT",
            Verdict::Survived => "SURVIVED",
            Verdict::Miss => "MISS",
            Verdict::Unstable => "UNSTABLE",
            Verdict::Inconclusive => "INCONCLUSIVE",
        }
    }
}

struct Report {
    file: String,
    line: usize,
    before: String,
    after: String,
    verdict: Verdict,
    note: String,
    selected: Vec<String>,
    total: usize,
    full_selection: bool,
}

/// Exit code for a set of verdicts: a miss outranks an unjudged mutation.
pub(crate) fn exit_code_for(verdicts: &[&str]) -> i32 {
    if verdicts.contains(&"MISS") {
        EXIT_MISS
    } else if verdicts.iter().any(|v| *v == "UNSTABLE" || *v == "INCONCLUSIVE") {
        EXIT_INCONCLUSIVE
    } else {
        0
    }
}

pub(crate) fn verify_cmd(root: &Path, o: VerifyOpts, level: Level) -> Result<()> {
    // An error leaves through `main`, which waits for a signal's cleanup before reporting it.
    let code = verify(root, o, level)?;
    crate::signals::exit(code);
}

fn verify(root: &Path, o: VerifyOpts, level: Level) -> Result<i32> {
    let VerifyOpts { base, mutations, seed, timeout, json, tier, scope } = o;
    let cfg = Config::load(root)?;
    let timeout = limit(Some(timeout.or(cfg.timeout).unwrap_or(DEFAULT_TIMEOUT_SECS)));
    let say = |s: String| {
        if !json && level != Level::Quiet {
            println!("{s}");
        }
    };

    let clean = compute(root, base.clone(), false, tier.into(), &scope)?;
    let changed: Vec<String> = clean.sel.changed.clone();
    if changed.is_empty() {
        say("trimtest verify: nothing changed since the baseline; nothing to verify".to_string());
        emit_json(json, &clean.sel, &[], 0, &[])?;
        return Ok(0);
    }

    // Candidate mutations on changed lines of changed product files.
    let mut all: Vec<Candidate> = Vec::new();
    let mut originals: BTreeMap<String, String> = BTreeMap::new();
    let mut sorted = changed.clone();
    sorted.sort();
    for rel in &sorted {
        let ext = Path::new(rel).extension().and_then(|e| e.to_str()).unwrap_or("");
        if operators(ext).is_none() || is_test_path(rel) {
            continue;
        }
        let Ok(bytes) = std::fs::read(root.join(rel)) else { continue };
        let Ok(text) = String::from_utf8(bytes) else { continue };
        let lines = changed_lines(root, &clean.base_id, rel);
        all.extend(candidates(rel, ext, &text, lines.as_deref()));
        originals.insert(rel.clone(), text);
    }
    if all.is_empty() {
        say("trimtest verify: no mutable changed lines (only tests, comments, strings or unsupported files changed)".to_string());
        emit_json(json, &clean.sel, &[], 0, &[])?;
        return Ok(0);
    }
    let mut rng = Rng(seed);
    shuffle(&mut all, &mut rng);
    all.truncate(mutations);

    say(format!("trimtest verify: baseline {} · {} changed file(s) · {} mutation(s)", clean.sel.baseline, changed.len(), all.len()));
    let _guard = Guard;
    crate::signals::exit_through(restore_after_signal);
    let failed_path = Map::dir(root).join("lastfailed.json");
    // Put the user's failed-test record back at the end, whatever happens.
    arm(&failed_path, std::fs::read(&failed_path).ok());
    let _ = std::fs::remove_file(&failed_path);
    // The unmodified tree must pass its own selection, or every mutation would look caught.
    if run_quiet(root, &clean, false, timeout, level)? != Res::Pass {
        bail!("the selected tests do not pass on the unmodified tree, so verification would prove nothing; fix them first (run `trimtest run`)");
    }

    let mut reports: Vec<Report> = Vec::new();
    // How the unmodified tree fares on the whole reference suite, found the first time a judgement needs it.
    let mut clean_reference: Option<Reference> = None;
    for cand in &all {
        let path = root.join(&cand.file);
        let original = std::fs::read(&path).with_context(|| format!("cannot read {}", cand.file))?;
        let text = originals.get(&cand.file).cloned().unwrap_or_default();
        let Some((mutant, before, after)) = mutate(&text, cand) else { continue };
        // Armed before the write: a signal between the two still finds the original to put back.
        arm(&path, Some(original.clone()));
        let mutant_bytes = mutant.clone().into_bytes();
        let written = write_mutation(&path, mutant.as_bytes()).with_context(|| format!("cannot write {}", cand.file));
        let judged = match written {
            Ok(()) => {
                // The reference suite's verdict on the unmutated tree needs the original back for a while.
                let swap = |mutated: bool| write_mutation(&path, if mutated { &mutant_bytes } else { &original }).with_context(|| format!("cannot write {}", cand.file));
                judge(root, base.clone(), tier, &scope, timeout, level, &failed_path, &mut clean_reference, &swap)
            }
            Err(e) => Err(e),
        };
        // Only the mutated file goes back now; the lastfailed entry (first in the list) stays armed.
        restore_mutant(&path)?;
        let (verdict, note, selected, total, full_selection) = match judged {
            Ok(j) => j,
            Err(e) if crate::signals::received() => return Err(e),
            Err(e) => (Verdict::Inconclusive, format!("{e:#}"), Vec::new(), 0, false),
        };
        say(format!(
            "  [{}] {}:{} `{}` -> `{}`: {} (selected {}/{}{})",
            reports.len() + 1,
            cand.file,
            cand.line + 1,
            before,
            after,
            verdict.name(),
            selected.len(),
            total,
            if full_selection { ", FULL" } else { "" }
        ));
        if !note.is_empty() && level != Level::Quiet && !json {
            println!("      {note}");
        }
        reports.push(Report { file: cand.file.clone(), line: cand.line + 1, before, after, verdict, note, selected, total, full_selection });
    }
    drop(_guard);

    let names: Vec<&str> = reports.iter().map(|r| r.verdict.name()).collect();
    let code = exit_code_for(&names);
    let count = |v: Verdict| reports.iter().filter(|r| r.verdict == v).count();
    say(format!(
        "\ntrimtest verify: {} mutation(s): {} caught, {} survived, {} MISS, {} unstable, {} inconclusive",
        reports.len(),
        count(Verdict::Caught),
        count(Verdict::Survived),
        count(Verdict::Miss),
        count(Verdict::Unstable),
        count(Verdict::Inconclusive)
    ));
    if count(Verdict::Miss) > 0 {
        say("a MISS means the full suite fails on the mutated code but the selected tests pass: trimtest would have let it through (please report it)".to_string());
    } else if count(Verdict::Survived) > 0 {
        say("SURVIVED means the full suite shows no new failure either: the mutation says nothing about selection, only about the suite (a note names any project that already fails on the unmodified tree; while one does, a new failure there would be hidden, so the verdict is INCONCLUSIVE instead)".to_string());
    }
    emit_json(json, &clean.sel, &reports, code, &names)?;
    Ok(code)
}

/// Put one file back and drop its entry from the pending list.
fn restore_mutant(path: &Path) -> Result<()> {
    let mut p = pending();
    let Some(i) = p.iter().rposition(|(q, _)| q == path) else { return Ok(()) };
    let (_, bytes) = p.remove(i);
    if let Some(b) = bytes {
        write_source(path, &b).with_context(|| format!("could not restore {}: restore it from git or your editor history", path.display()))?;
    }
    Ok(())
}

/// Why a survivor could not be judged, naming each project by what happened to it on the unmodified tree:
/// it failed, its runner could not start, or it timed out. Empty when nothing stood in the way.
fn survivor_note(mutated: &Reference, clean: &Reference) -> String {
    let mut failing = vec![];
    let mut unstarted = vec![];
    let mut hung = vec![];
    for p in &clean.failed {
        if clean.unrunnable.contains(p) {
            unstarted.push(p.as_str());
        } else if clean.timed_out_in.contains(p) {
            hung.push(p.as_str());
        } else {
            failing.push(p.as_str());
        }
    }
    let mut parts = vec![];
    if !failing.is_empty() {
        parts.push(format!("{} already fail(s) on the unmodified tree", failing.join(", ")));
    }
    if !unstarted.is_empty() {
        parts.push(format!("{} could not start on the unmodified tree", unstarted.join(", ")));
    }
    if !hung.is_empty() {
        parts.push(format!("{} timed out on the unmodified tree", hung.join(", ")));
    }
    if !parts.is_empty() {
        format!("not judged: {}", parts.join("; "))
    } else if mutated.timed_out || clean.timed_out {
        "the full suite timed out".to_string()
    } else {
        String::new()
    }
}

type Judged = (Verdict, String, Vec<String>, usize, bool);

/// Was what the selection ran the reference suite itself? One `(full, needs_files, total_tests)` per adapter.
fn ran_the_reference(adapters: &[(bool, bool, usize)]) -> bool {
    adapters.iter().all(|(full, needs_files, total)| *total == 0 && !*full || *full && !*needs_files)
}

/// Select on the mutated tree, run the selection, and consult the full suite when the selection passes.
///
/// The full suite is judged project by project against the same run on the unmodified tree: a project that
/// already fails there (a missing fixture, a broken toolchain) is not evidence about this mutation.
#[allow(clippy::too_many_arguments)]
fn judge(
    root: &Path,
    base: Option<String>,
    tier: TierArg,
    scope: &Scope,
    timeout: Option<std::time::Duration>,
    level: Level,
    failed_path: &Path,
    clean_reference: &mut Option<Reference>,
    swap: &dyn Fn(bool) -> Result<()>,
) -> Result<Judged> {
    // Failed-first ordering must not mask a miss.
    let _ = std::fs::remove_file(failed_path);
    let sub = compute(root, base.clone(), false, tier.into(), scope)?;
    let selected = selected_tests(&sub.sel);
    let total: usize = sub.sel.adapters.iter().map(|a| a.total_tests).sum();
    let full_sel = sub.sel.adapters.iter().any(|a| a.full.is_some());
    let done = |v: Verdict, note: &str| Ok((v, note.to_string(), selected.clone(), total, full_sel));
    match run_quiet(root, &sub, false, timeout, level)? {
        Res::Fail => return done(Verdict::Caught, ""),
        Res::Timeout => return done(Verdict::Inconclusive, "the selected tests timed out"),
        Res::Pass => {}
    }
    let adapters: Vec<_> = sub.adapters.iter().zip(&sub.sel.adapters).map(|(a, s)| (s.full.is_some(), a.full_run_needs_files(), s.total_tests)).collect();
    if full_sel && ran_the_reference(&adapters) {
        // The selection already was the full suite and it passed without a timeout: there is no failure to
        // attribute, so nothing to compare with the unmodified tree.
        return done(Verdict::Survived, "");
    }
    let _ = std::fs::remove_file(failed_path);
    let full = compute(root, None, true, tier.into(), scope)?;
    let mutated = run_reference(root, &full, timeout, level)?;
    if clean_reference.is_none() {
        // Take the mutation out, run the same reference suite, put it back.
        swap(false)?;
        let _ = std::fs::remove_file(failed_path);
        let clean_full = compute(root, None, true, tier.into(), scope);
        let measured = clean_full.and_then(|c| run_reference(root, &c, timeout, level));
        swap(true)?;
        *clean_reference = Some(measured?);
    }
    let clean = clean_reference.as_ref().expect("measured above");
    let newly: Vec<&String> = mutated.failed.difference(&clean.failed).collect();
    if !newly.is_empty() && genuine_failures(&mutated, clean, &newly).is_empty() {
        // Only timeouts and runners that could not start differ: that proves nothing about the selection.
        let note = if newly.iter().any(|p| mutated.timed_out_in.contains(*p) || clean.timed_out_in.contains(*p)) {
            "a project timed out in the full suite, here or on the unmodified tree"
        } else {
            "a project's runner could not start in the full suite, though it did on the unmodified tree"
        };
        return done(Verdict::Inconclusive, note);
    }
    if newly.is_empty() {
        // Nothing fails that did not already: say which projects could not be judged.
        let blind = !clean.failed.is_empty();
        let timed_out = mutated.timed_out || clean.timed_out;
        let note = survivor_note(&mutated, clean);
        // A project that already fails cannot show what the mutation did to it, and it may depend on the mutated
        // file from another directory: a new failure there would be hidden. Nothing can be concluded.
        return done(if blind || timed_out { Verdict::Inconclusive } else { Verdict::Survived }, &note);
    }
    // The oracle newly fails and the selection passed. Run the selection once more: a result that flips
    // is an unstable run, not a selection miss.
    let _ = std::fs::remove_file(failed_path);
    match run_quiet(root, &sub, false, timeout, level)? {
        Res::Fail => done(Verdict::Unstable, "the selected tests passed once and failed on a re-run"),
        Res::Timeout => done(Verdict::Inconclusive, "the selected tests timed out on a re-run"),
        Res::Pass => done(Verdict::Miss, "the full suite fails on this mutation but the selected tests pass"),
    }
}

fn emit_json(json: bool, sel: &Selection, reports: &[Report], code: i32, names: &[&str]) -> Result<()> {
    if !json {
        return Ok(());
    }
    let count = |n: &str| names.iter().filter(|v| **v == n).count();
    let muts: Vec<_> = reports
        .iter()
        .map(|r| {
            json!({
                "file": r.file, "line": r.line, "before": r.before, "after": r.after,
                "verdict": r.verdict.name(), "note": r.note,
                "selected": r.selected, "selected_count": r.selected.len(), "total_tests": r.total, "full_run": r.full_selection,
            })
        })
        .collect();
    let v = json!({
        "baseline": sel.baseline,
        "changed": sel.changed,
        "mutations": muts,
        "summary": {
            "total": reports.len(), "caught": count("CAUGHT"), "survived": count("SURVIVED"), "miss": count("MISS"),
            "unstable": count("UNSTABLE"), "inconclusive": count("INCONCLUSIVE"),
        },
        "exit_code": code,
    });
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_write_that_waits_out_the_restore_does_not_happen_after_it() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("m.js");
        std::fs::write(&f, "a + b\n").unwrap();
        let interrupted = std::sync::Arc::new(AtomicBool::new(false));
        // The restore holds the pending list while it writes; the signal arrives while the writer waits.
        let restoring = super::pending();
        let writer = {
            let (f, interrupted) = (f.clone(), interrupted.clone());
            std::thread::spawn(move || super::write_unless_interrupted(&f, b"a - b\n", || interrupted.load(Ordering::SeqCst)).unwrap())
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        interrupted.store(true, Ordering::SeqCst);
        drop(restoring);
        assert!(!writer.join().unwrap(), "no write may start once cleanup has");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "a + b\n");
    }

    use super::*;

    fn reference(failed: &[&str], unrunnable: &[&str]) -> Reference {
        Reference { failed: failed.iter().map(|s| s.to_string()).collect(), unrunnable: unrunnable.iter().map(|s| s.to_string()).collect(), timed_out: false, timed_out_in: Default::default() }
    }

    #[test]
    fn a_runner_or_timeout_beside_a_real_failure_does_not_hide_it() {
        let (a, b) = ("a".to_string(), "b".to_string());
        let hang_b = Reference { timed_out: true, timed_out_in: ["b".to_string()].into(), ..reference(&["a", "b"], &[]) };
        let clean = reference(&[], &[]);
        // `a` really failed and `b` hung only here: `a` is still the evidence.
        assert_eq!(genuine_failures(&hang_b, &clean, &[&a, &b]), vec![&a]);
        // Only the hang differs: nothing genuine.
        assert!(genuine_failures(&hang_b, &clean, &[&b]).is_empty());
        // A runner that could not start only here is not a failure; one that could not start on both trees is
        // the same on both and is not newly failing in the first place.
        let nostart = reference(&["a", "b"], &["b"]);
        assert_eq!(genuine_failures(&nostart, &clean, &[&a, &b]), vec![&a]);
        assert!(genuine_failures(&nostart, &clean, &[&b]).is_empty());
        // A hang on the unmodified tree only is unjudgeable too.
        let clean_hang = Reference { timed_out: true, timed_out_in: ["a".to_string()].into(), ..reference(&["b"], &[]) };
        assert!(genuine_failures(&reference(&["a"], &[]), &clean_hang, &[&a]).is_empty());
    }

    #[test]
    fn the_survivor_note_says_what_happened_to_each_project() {
        let clean = Reference { timed_out: true, timed_out_in: ["c".to_string()].into(), ..reference(&["a", "b", "c"], &["b"]) };
        let note = survivor_note(&reference(&[], &[]), &clean);
        assert_eq!(note, "not judged: a already fail(s) on the unmodified tree; b could not start on the unmodified tree; c timed out on the unmodified tree");
        assert_eq!(survivor_note(&reference(&[], &[]), &reference(&[], &[])), "");
        let hang = Reference { timed_out: true, ..reference(&[], &[]) };
        assert_eq!(survivor_note(&hang, &reference(&[], &[])), "the full suite timed out");
    }

    #[test]
    fn writing_a_python_source_drops_its_cached_bytecode() {
        let d = tempfile::tempdir().unwrap();
        let cache = d.path().join("__pycache__");
        std::fs::create_dir(&cache).unwrap();
        let src = d.path().join("m.py");
        std::fs::write(&src, "x = 1 + 2\n").unwrap();
        for f in ["m.cpython-311.pyc", "m.cpython-312.opt-1.pyc", "other.cpython-311.pyc"] {
            std::fs::write(cache.join(f), b"stale").unwrap();
        }
        drop_bytecode(&src);
        assert!(!cache.join("m.cpython-311.pyc").exists() && !cache.join("m.cpython-312.opt-1.pyc").exists());
        assert!(cache.join("other.cpython-311.pyc").exists(), "another module's cache is left alone");
        drop_bytecode(&d.path().join("not_python.rb"));
    }

    #[test]
    fn new_contents_never_share_a_second_with_the_old_ones() {
        // A `.pyc` is valid for the same whole-second mtime and size, so an equal-size rewrite within one second
        // must still look different.
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("m.py");
        std::fs::write(&f, "a + b\n").unwrap();
        let secs = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
        let before = secs(&f);
        write_source(&f, b"a - b\n").unwrap();
        assert_ne!(secs(&f), before, "the mutant must not share the original's second");
        let mutant = secs(&f);
        write_source(&f, b"a + b\n").unwrap();
        assert_ne!(secs(&f), mutant, "nor the original put back share the mutant's");
    }

    #[cfg(unix)]
    #[test]
    fn a_cache_prefix_that_cannot_be_emptied_is_an_error_not_a_stale_read() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        assert_eq!(empty_cache_prefix(d.path()).unwrap(), d.path().join("verify-pycache"), "nothing to remove is fine");
        let stale = d.path().join("verify-pycache/sub");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("m.pyc"), b"stale").unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = empty_cache_prefix(d.path());
        // With elevated rights (root, some CI runners) the removal succeeds anyway; otherwise the failure must
        // surface and the directory is still there.
        if stale.exists() {
            assert!(r.is_err(), "a prefix that is still there must stop the command");
            let _ = std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o700));
        } else {
            assert!(r.is_ok());
        }
    }

    #[test]
    fn hunks_give_new_file_lines() {
        let d = "@@ -1,2 +1,3 @@\n@@ -10 +12 @@\n@@ -20,3 +30,0 @@\n";
        assert_eq!(parse_hunks(d), vec![1, 2, 3, 12]);
    }

    #[test]
    fn candidates_skip_comments_strings_and_unchanged_lines() {
        let src = "a = x == 1\n# b == 2\nc = \"x == y\"\nd = z != 3\n";
        let all = candidates("f.py", "py", src, None);
        let lines: Vec<usize> = all.iter().map(|c| c.line).collect();
        assert_eq!(lines, vec![0, 3]);
        let only = candidates("f.py", "py", src, Some(&[4]));
        assert_eq!(only.iter().map(|c| c.line).collect::<Vec<_>>(), vec![3]);
    }

    #[test]
    fn python_docstrings_are_skipped() {
        let src = "\"\"\"\nx == 1\n\"\"\"\ny = a == b\n";
        let all = candidates("f.py", "py", src, None);
        assert_eq!(all.iter().map(|c| c.line).collect::<Vec<_>>(), vec![3]);
    }

    #[test]
    fn mutate_keeps_line_endings() {
        let src = "a == b\r\nc\r\n";
        let c = candidates("f.go", "go", src, None).remove(0);
        let (out, before, after) = mutate(src, &c).unwrap();
        assert_eq!(out, "a != b\r\nc\r\n");
        assert_eq!((before.as_str(), after.as_str()), ("a == b", "a != b"));
    }

    #[test]
    fn test_files_are_not_mutated() {
        assert!(is_test_path("src/foo.test.js"));
        assert!(is_test_path("tests/a.py"));
        assert!(is_test_path("pkg/x_test.go"));
        assert!(!is_test_path("src/math.js"));
    }

    #[test]
    fn a_miss_outranks_unjudged_mutations() {
        assert_eq!(exit_code_for(&["CAUGHT", "SURVIVED"]), 0);
        assert_eq!(exit_code_for(&["CAUGHT", "INCONCLUSIVE"]), EXIT_INCONCLUSIVE);
        assert_eq!(exit_code_for(&["UNSTABLE", "MISS"]), EXIT_MISS);
    }

    #[test]
    fn same_seed_same_order() {
        let mut a: Vec<u32> = (0..20).collect();
        let mut b = a.clone();
        shuffle(&mut a, &mut Rng(7));
        shuffle(&mut b, &mut Rng(7));
        assert_eq!(a, b);
    }
}

#[cfg(test)]
mod reference_tests {
    use super::ran_the_reference;

    #[test]
    fn a_partly_selected_adapter_still_needs_the_reference_suite() {
        assert!(ran_the_reference(&[(true, false, 3), (false, false, 0)]));
        assert!(!ran_the_reference(&[(true, false, 3), (false, false, 2)]));
        assert!(!ran_the_reference(&[(true, true, 3)]));
    }
}
