//! `trimtest cache`: share the recorded baseline (`.trimtest/map.json`) between CI jobs and developers.
//!
//! Soundness rules, in order of importance:
//! - A map is only ever installed after it parsed, matched this binary's map format and trimtest version,
//!   named the commit its key says, and passed the path checks. Anything else is refused and the local
//!   map is left untouched, so `select` falls back to "no map", which is a full run.
//! - An older map is fine: selection compares working-tree fingerprints, so a map from an ancestor commit
//!   only selects more. That is why `restore` walks back through ancestors.
//! - Only `map.json` ever leaves the machine. `lastfailed.json`, `last-selection.json` and `history.json`
//!   are specific to a machine and branch and are never read here.
//! - The HTTP backend runs `curl` directly (no shell). A bearer token is passed on curl's stdin as config,
//!   never in argv or the URL.

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use trimtest_core::map::{write_atomic, Map, MAP_VERSION, TOOL_VERSION};

/// How many commits `restore` looks back through for a cached map.
const MAX_WALK: usize = 50;

#[derive(Subcommand)]
pub(crate) enum CacheCmd {
    /// Upload the recorded map (`.trimtest/map.json`) under a key naming its commit.
    Save {
        /// Directory (local, NFS, mounted bucket) or http(s):// URL to store it in. Default: $TRIMTEST_CACHE.
        #[arg(long, value_name = "DIR|URL")]
        to: Option<String>,
        /// Keep separate maps in one location (monorepo packages, long-lived branches): letters, digits, `.`, `_`, `-`.
        #[arg(long)]
        namespace: Option<String>,
        /// Save even though the working tree differs from HEAD or the map was recorded at another commit.
        #[arg(long)]
        allow_dirty: bool,
        /// Name of an environment variable holding a bearer token for an http(s):// location (never put it in the URL).
        #[arg(long, value_name = "VAR")]
        token_env: Option<String>,
    },
    /// Install a cached map: the one for the commit, else for the nearest ancestor that has one.
    Restore {
        /// Directory or http(s):// URL to read from. Default: $TRIMTEST_CACHE.
        #[arg(long, value_name = "DIR|URL")]
        from: Option<String>,
        /// Start from this commit instead of HEAD.
        #[arg(long, conflicts_with = "base")]
        commit: Option<String>,
        /// Start from the merge-base of HEAD and this ref (what `select --base <ref>` compares against).
        #[arg(long)]
        base: Option<String>,
        /// Same namespace as `save`.
        #[arg(long)]
        namespace: Option<String>,
        /// Replace an existing local map. Without it a local map is always kept.
        #[arg(long)]
        force: bool,
        /// Name of an environment variable holding a bearer token for an http(s):// location.
        #[arg(long, value_name = "VAR")]
        token_env: Option<String>,
    },
    /// Print the cache key for a commit (HEAD by default), for use as a CI cache key.
    Key {
        /// Commit to name instead of HEAD.
        #[arg(long)]
        commit: Option<String>,
        /// Same namespace as `save`.
        #[arg(long)]
        namespace: Option<String>,
    },
}

pub(crate) fn cache_cmd(root: &Path, cmd: CacheCmd) -> Result<()> {
    match cmd {
        CacheCmd::Save { to, namespace, allow_dirty, token_env } => save(root, to, namespace, allow_dirty, token_env),
        CacheCmd::Restore { from, commit, base, namespace, force, token_env } => restore(root, from, commit, base, namespace, force, token_env),
        CacheCmd::Key { commit, namespace } => {
            check_namespace(namespace.as_deref())?;
            let sha = match commit {
                Some(c) => resolve(root, &c)?,
                None => git(root, &["rev-parse", "HEAD"]).context("cannot read HEAD (is this a git repository?)")?,
            };
            println!("{}", object_key(namespace.as_deref(), &sha));
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// Keys

fn check_namespace(ns: Option<&str>) -> Result<()> {
    if let Some(n) = ns {
        if n.is_empty() || n.len() > 64 || !n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) || n.starts_with('.') {
            bail!("invalid --namespace {n:?}: use 1-64 letters, digits, '.', '_' or '-' (not starting with '.')");
        }
    }
    Ok(())
}

fn valid_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `trimtest-map[-<namespace>]-v<MAP_VERSION>-<tool version>-<commit>.json`: a map is only reused by the same
/// map format and trimtest version, which is also what `Map::load` insists on.
fn object_key(ns: Option<&str>, sha: &str) -> String {
    let ns = ns.map(|n| format!("-{n}")).unwrap_or_default();
    format!("trimtest-map{ns}-v{MAP_VERSION}-{TOOL_VERSION}-{sha}")
}

fn object_name(ns: Option<&str>, sha: &str) -> String {
    format!("{}.json", object_key(ns, sha))
}

// ---------------------------------------------------------------------------------------------------------
// git

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let o = Command::new("git").arg("-C").arg(root).args(args).output().context("cannot run git")?;
    if !o.status.success() {
        bail!("git {} failed: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn resolve(root: &Path, rev: &str) -> Result<String> {
    if rev.starts_with('-') {
        bail!("invalid commit {rev:?}");
    }
    let spec = format!("{rev}^{{commit}}");
    git(root, &["rev-parse", "--verify", "--quiet", &spec]).map_err(|_| anyhow::anyhow!("cannot resolve {rev:?} to a commit"))
}

fn short(sha: &str) -> String {
    sha.chars().take(10).collect()
}

// ---------------------------------------------------------------------------------------------------------
// Backends

enum Backend {
    Dir(PathBuf),
    Http { base: String, token: Option<String> },
}

fn is_http(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

fn backend(loc: Option<String>, token_env: Option<&str>) -> Result<Backend> {
    let loc = match loc.filter(|s| !s.is_empty()).or_else(|| std::env::var("TRIMTEST_CACHE").ok().filter(|s| !s.is_empty())) {
        Some(l) => l,
        None => bail!("no cache location: pass --to/--from <dir|url> or set TRIMTEST_CACHE"),
    };
    if !is_http(&loc) {
        if let Some(i) = loc.find("://") {
            bail!("unsupported cache location scheme {:?}: use a directory (mount the bucket) or an http(s):// URL", &loc[..i]);
        }
        return Ok(Backend::Dir(PathBuf::from(loc)));
    }
    if loc.chars().any(|c| c.is_whitespace() || c.is_control() || c == '?' || c == '#') {
        bail!("the cache URL must not contain whitespace, a query string or a fragment; pass credentials with --token-env");
    }
    let after = &loc[loc.find("://").unwrap() + 3..];
    let authority = after.split('/').next().unwrap_or("");
    if authority.is_empty() {
        bail!("the cache URL has no host");
    }
    if authority.contains('@') {
        bail!("the cache URL must not contain credentials (user:password@); pass a token with --token-env");
    }
    let token = match token_env {
        None => None,
        Some(name) => {
            let v = std::env::var(name).ok().filter(|v| !v.is_empty()).with_context(|| format!("--token-env {name}: that environment variable is not set"))?;
            if v.chars().any(|c| c.is_control() || c == '"' || c == '\\') {
                bail!("the token in ${name} contains characters that cannot be passed safely to curl");
            }
            let host = if authority.starts_with('[') { authority.split(']').next().unwrap_or("").trim_start_matches('[').to_string() } else { authority.split(':').next().unwrap_or("").to_string() };
            if loc.to_ascii_lowercase().starts_with("http://") && !matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1") {
                bail!("refusing to send a bearer token over plain http to {host}; use https://");
            }
            Some(v)
        }
    };
    // Fail now, before any git work, when curl is not installed.
    match Command::new("curl").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status() {
        Ok(_) => {}
        Err(_) => bail!("the http(s) cache backend needs `curl` on PATH (or use a directory location)"),
    }
    Ok(Backend::Http { base: loc.trim_end_matches('/').to_string(), token })
}

impl Backend {
    fn describe(&self) -> String {
        match self {
            Backend::Dir(d) => d.display().to_string(),
            Backend::Http { base, .. } => base.clone(),
        }
    }

    fn put(&self, root: &Path, name: &str, bytes: &[u8]) -> Result<()> {
        match self {
            Backend::Dir(d) => write_atomic(&d.join(name), bytes).with_context(|| format!("cannot write {}", d.join(name).display())),
            Backend::Http { base, token } => {
                let tmp = Map::dir(root).join(format!(".cache-upload.{}.tmp", std::process::id()));
                write_atomic(&tmp, bytes)?;
                let r = curl(token.as_deref(), &["-X", "PUT", "-T", &tmp.to_string_lossy()], &format!("{base}/{name}"), root);
                let _ = std::fs::remove_file(&tmp);
                let (code, _) = r?;
                if !matches!(code, 200 | 201 | 204) {
                    bail!("the server answered HTTP {code} to the upload of {name}");
                }
                Ok(())
            }
        }
    }

    /// `Ok(None)` is a plain miss; an `Err` is a failure that must stop the restore.
    fn get(&self, root: &Path, name: &str) -> Result<Option<Vec<u8>>> {
        match self {
            Backend::Dir(d) => match std::fs::read(d.join(name)) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e).with_context(|| format!("cannot read {}", d.join(name).display())),
            },
            Backend::Http { base, token } => {
                let tmp = Map::dir(root).join(format!(".cache-download.{}.tmp", std::process::id()));
                std::fs::create_dir_all(Map::dir(root))?;
                let r = curl(token.as_deref(), &["-o", &tmp.to_string_lossy()], &format!("{base}/{name}"), root);
                let body = std::fs::read(&tmp);
                let _ = std::fs::remove_file(&tmp);
                match r?.0 {
                    200 => Ok(Some(body.context("cannot read the downloaded file")?)),
                    404 | 403 => Ok(None),
                    code => bail!("the server answered HTTP {code} for {name}"),
                }
            }
        }
    }
}

/// Run curl without a shell. Returns the HTTP status. The token, if any, is given as curl config on stdin.
fn curl(token: Option<&str>, extra: &[&str], url: &str, cwd: &Path) -> Result<(u32, String)> {
    let mut cmd = Command::new("curl");
    cmd.current_dir(if cwd.exists() { cwd } else { Path::new(".") })
        .args(["--silent", "--show-error", "--proto", "=http,https", "--connect-timeout", "20", "--max-time", "900", "--write-out", "%{http_code}"])
        .args(extra);
    if token.is_some() {
        cmd.args(["--config", "-"]);
    }
    // The URL is last; `--` keeps it from ever being read as an option.
    cmd.arg("--").arg(url);
    cmd.stdin(if token.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().context("cannot run curl")?;
    if let (Some(t), Some(mut stdin)) = (token, child.stdin.take()) {
        // A broken pipe means curl exited early; its exit status below reports why.
        let _ = writeln!(stdin, "header = \"Authorization: Bearer {t}\"");
    }
    let o = child.wait_with_output()?;
    let stdout = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if !o.status.success() {
        bail!("curl failed: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    let code = stdout.parse::<u32>().with_context(|| format!("curl printed an unexpected status {stdout:?}"))?;
    Ok((code, stdout))
}

// ---------------------------------------------------------------------------------------------------------
// Map checks

fn is_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/') || p.starts_with('\\') || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\'))
}

/// The first absolute path found among the map's repo-relative path fields.
fn absolute_path_in(m: &Map) -> Option<String> {
    let mut keys: Vec<&String> = m.snap.keys().chain(m.ignored.keys()).collect();
    for files in m.cache.values() {
        for (p, e) in files {
            keys.push(p);
            keys.extend(e.edges.iter());
        }
    }
    for tests in m.rec.values() {
        for (t, e) in tests {
            keys.push(t);
            keys.extend(e.files.iter());
            keys.extend(e.exec.keys());
        }
    }
    keys.into_iter().find(|k| is_absolute(k)).cloned()
}

/// Everything `Map::load` checks, on bytes that are not yet installed, plus that the map names `commit`.
fn validate(bytes: &[u8], commit: &str) -> Result<()> {
    let m: Map = serde_json::from_slice(bytes).map_err(|e| anyhow::anyhow!("not a valid map ({e})"))?;
    if !trimtest_core::map::readable_version(m.version) {
        bail!("map format v{} (this trimtest reads v{} to v{MAP_VERSION})", m.version, trimtest_core::map::OLDEST_READABLE_MAP_VERSION);
    }
    if m.tool != TOOL_VERSION {
        bail!("recorded by trimtest {:?}, this is {TOOL_VERSION}", m.tool);
    }
    if m.commit != commit {
        bail!("it records commit {:?}, not the {commit} its key names", m.commit);
    }
    if m.snap.is_empty() {
        bail!("it has no files in its snapshot");
    }
    if let Some(p) = absolute_path_in(&m) {
        bail!("it contains the absolute path {p:?}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// save

fn save(root: &Path, to: Option<String>, namespace: Option<String>, allow_dirty: bool, token_env: Option<String>) -> Result<()> {
    check_namespace(namespace.as_deref())?;
    let be = backend(to, token_env.as_deref())?;
    // Read the file itself: what is uploaded is exactly what `Map::load` would trust.
    let m = Map::load(root)?.context("no baseline to save: run `trimtest record` first (a missing, corrupt or old-format map counts as none)")?;
    if !valid_sha(&m.commit) {
        bail!("the map has no git commit (recorded outside a git repository?), so it cannot be keyed; refusing to save");
    }
    if let Some(p) = absolute_path_in(&m) {
        bail!("refusing to save: the map contains the absolute path {p:?}; run `trimtest record` again");
    }
    let bytes = std::fs::read(Map::path(root))?;
    if String::from_utf8_lossy(&bytes).contains(&*root.to_string_lossy()) {
        bail!("refusing to save: the map contains this machine's absolute repository path ({}); run `trimtest record` again", root.display());
    }
    if !allow_dirty {
        let head = git(root, &["rev-parse", "HEAD"]).context("cannot read HEAD")?;
        if head != m.commit {
            bail!("the map was recorded at {} but HEAD is {}; record at HEAD first, or pass --allow-dirty to save it under {}", short(&m.commit), short(&head), short(&m.commit));
        }
        let dirty = git(root, &["status", "--porcelain", "--untracked-files=all", "--", ".", ":(exclude).trimtest"])?;
        if !dirty.is_empty() {
            bail!("the working tree has uncommitted changes, so a map recorded now may not describe {}; commit or stash them, or pass --allow-dirty", short(&m.commit));
        }
    }
    let name = object_name(namespace.as_deref(), &m.commit);
    be.put(root, &name, &bytes)?;
    println!("saved {name} to {}", be.describe());
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// restore

fn restore(root: &Path, from: Option<String>, commit: Option<String>, base: Option<String>, namespace: Option<String>, force: bool, token_env: Option<String>) -> Result<()> {
    check_namespace(namespace.as_deref())?;
    let be = backend(from, token_env.as_deref())?;
    if !force {
        if let Some(local) = Map::load(root)? {
            println!("kept the existing local map (recorded at {}); pass --force to replace it with a cached one", short(&local.commit));
            return Ok(());
        }
    }
    let start = match (commit, base) {
        (Some(c), _) => resolve(root, &c)?,
        (None, Some(b)) => {
            let b = resolve(root, &b)?;
            git(root, &["merge-base", "HEAD", &b]).with_context(|| format!("no merge-base between HEAD and {b}"))?
        }
        (None, None) => git(root, &["rev-parse", "HEAD"]).context("cannot read HEAD (is this a git repository?)")?,
    };
    let limit = format!("--max-count={MAX_WALK}");
    let walk = git(root, &["rev-list", &limit, &start])?;
    let candidates: Vec<&str> = walk.lines().filter(|l| valid_sha(l)).collect();
    if candidates.is_empty() {
        bail!("no commits to look up from {}", short(&start));
    }
    let mut problems: Vec<String> = Vec::new();
    for (depth, sha) in candidates.iter().enumerate() {
        let name = object_name(namespace.as_deref(), sha);
        let bytes = match be.get(root, &name)? {
            Some(b) => b,
            None => continue,
        };
        if let Err(e) = validate(&bytes, sha) {
            eprintln!("trimtest: cache: skipping {name}: {e}");
            problems.push(format!("{name}: {e}"));
            continue;
        }
        write_atomic(&Map::path(root), &bytes)?;
        if depth == 0 {
            println!("restored the map for {} from {}", short(sha), be.describe());
        } else {
            println!(
                "restored the map for {}, {depth} commit(s) before {}, from {}; changes since are treated as changes, so selection runs more, never fewer, tests",
                short(sha),
                short(&start),
                be.describe()
            );
        }
        return Ok(());
    }
    let shallow = if candidates.len() < MAX_WALK { " (a shallow clone hides older commits; use fetch-depth: 0)" } else { "" };
    if problems.is_empty() {
        bail!(
            "no cached map for {} or its previous {} commit(s) in {}{shallow}; the local map was not touched, so `select` will run everything until you `trimtest record`",
            short(&start),
            candidates.len() - 1,
            be.describe()
        );
    }
    bail!("no usable cached map for {} in {}; every candidate was refused ({}); the local map was not touched", short(&start), be.describe(), problems.join("; "));
}
