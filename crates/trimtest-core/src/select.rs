use crate::adapter::{under_root, Adapter, Extracted, Index, Unit, UnitKind};
use crate::config::Config;
use crate::glob;
use crate::hash_bytes;
use crate::map::{CacheEntry, Map, RecEntry};
use anyhow::{bail, Result};
use ignore::WalkBuilder;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::process::Command as Proc;

/// Files up to this size are parsed; larger ones are still hashed (streamed) so edits are seen.
const MAX_PARSE_BYTES: u64 = 32 * 1024 * 1024;

/// Directories that are never source, wherever they appear.
const ALWAYS_SKIP: &[&str] = &["node_modules", ".git", ".trimtest", "__pycache__", ".venv", ".dart_tool", ".gradle", ".build", "zig-cache", ".zig-cache", "zig-out"];

/// Changed files with these extensions cannot affect test results, unless they sit in a
/// test-data directory (see `is_inert`).
const INERT_EXT: &[&str] = &["md", "markdown", "txt", "png", "jpg", "jpeg", "gif", "svg", "ico", "rst", "license", "profraw", "profdata"];

/// Is `path` a directory trimtest should not descend into? `build`, `dist`, `target`, `venv` and
/// `Pods` are build output only next to the file that produces them: a real source package can be
/// called `build`, so those are skipped only when a marker confirms it.
pub fn is_skipped_dir(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    if ALWAYS_SKIP.contains(&name) {
        return true;
    }
    // A CMake build directory, whatever its name. One made inside the sources is not only that.
    if path.join("CMakeCache.txt").exists() && !path.join("CMakeLists.txt").exists() {
        return true;
    }
    let parent = path.parent().unwrap_or(path);
    let has = |files: &[&str]| files.iter().any(|f| parent.join(f).exists());
    match name {
        "target" => has(&["Cargo.toml", "pom.xml", "build.sbt"]),
        // A package of its own is source, whatever it is called. Tools rarely write a package.json into `build`.
        "build" if path.join("package.json").exists() => false,
        "build" => has(&[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
            "CMakeLists.txt",
            "Makefile",
            "pubspec.yaml",
            "package.json",
            "build.xml",
            "setup.py",
            "pyproject.toml",
        ]),
        "dist" => has(&["package.json", "setup.py", "pyproject.toml", "setup.cfg"]),
        "venv" => path.join("pyvenv.cfg").exists(),
        "Pods" => has(&["Podfile"]),
        "bin" | "obj" => std::fs::read_dir(parent).map(|rd| rd.flatten().any(|e| matches!(e.path().extension().and_then(|x| x.to_str()), Some("csproj" | "fsproj" | "vbproj")))).unwrap_or(false),
        "_build" | "deps" => has(&["mix.exs"]),
        _ => false,
    }
}

/// Is any directory above `rel` one we never descend into (`node_modules`, `.trimtest`, build output)?
fn under_skipped_dir(root: &Path, rel: &str) -> bool {
    let mut cur = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        cur.push(part);
        if is_skipped_dir(&cur) {
            return true;
        }
    }
    false
}

/// Files that git tracks although a `.gitignore` pattern matches them (`git add -f`, or a pattern added later). Git
/// reports their changes like any other, so leaving them out of a walk would hide them, tests included.
pub fn tracked_but_ignored(root: &Path) -> Vec<String> {
    let Ok(out) = Proc::new("git").args(["ls-files", "-z", "--cached", "--ignored", "--exclude-standard"]).current_dir(root).output() else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }
    let files = out.stdout.split(|b| *b == 0).filter_map(|p| std::str::from_utf8(p).ok()).filter(|p| !p.is_empty());
    files.filter(|rel| root.join(rel).is_file() && !under_skipped_dir(root, rel)).map(String::from).collect()
}

/// `filter_entry` predicate shared by every directory walk.
pub fn skip_entry(e: &ignore::DirEntry) -> bool {
    e.file_type().map(|t| t.is_dir()).unwrap_or(false) && is_skipped_dir(e.path())
}

/// The extension of a file name, lowercased. A name with no dot (`README`), or a leading dot only
/// (`.gitignore`), has none.
fn file_ext(base: &str) -> Option<String> {
    base.rfind('.').filter(|&i| i > 0).map(|i| base[i + 1..].to_ascii_lowercase())
}

/// A conventional top-level document name (`README`, `LICENSE.md`, `CHANGELOG-2024.txt`): the name before
/// any extension, uppercased, is one of these, and is followed by nothing, a dot, or a `-`, `_` separator.
fn is_doc_name(base: &str) -> bool {
    let name = base.to_ascii_uppercase();
    ["README", "CHANGELOG", "CHANGES", "HISTORY", "LICENSE", "LICENCE", "NOTICE", "AUTHORS", "CONTRIBUTING", "CODE_OF_CONDUCT", "SECURITY"]
        .iter()
        .any(|n| name.strip_prefix(n).is_some_and(|rest| rest.is_empty() || rest.starts_with('.') || rest.starts_with('-') || rest.starts_with('_')))
}

/// Inert = documentation or media that no test can depend on. A file is inert when its extension is
/// in `INERT_EXT`, or when it has no extension and is a conventional document name (`README`, `LICENSE`).
/// Anything under a test-data style directory is never inert (image fixtures, golden files, snapshot text).
fn is_inert(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or("");
    let inert = match file_ext(base) {
        Some(ext) => INERT_EXT.contains(&ext.as_str()),
        None => is_doc_name(base),
    };
    inert
        && !path
            .split('/')
            .any(|c| matches!(c.to_ascii_lowercase().as_str(), "test" | "tests" | "testdata" | "fixtures" | "__fixtures__" | "__snapshots__" | "snapshots" | "goldens" | "golden" | "spec"))
}

/// Extensions of files that are program text some adapter parses for imports.
pub const CODE_EXT: &[&str] = &[
    "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "py", "pyi", "rs", "go", "java", "kt", "kts", "rb", "php", "cs", "fs", "vb", "ex", "exs", "erl", "hrl", "dart", "swift", "m", "mm", "h",
    "hpp", "hh", "hxx", "inl", "ipp", "tpp", "c", "cc", "cpp", "cxx", "cu", "zig", "scala", "groovy", "gradle",
];

/// A tracked file a test may read at run time without executing a line of it: data, fixtures, configuration,
/// lockfiles, manifests, anything that is neither program text nor plain documentation or media. No import edge or
/// recording names such a file, so a result cache key must hash it separately.
pub fn is_runtime_data(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or("");
    let code = file_ext(base).is_some_and(|e| CODE_EXT.contains(&e.as_str()));
    !code && !is_inert(path)
}

/// Plainly documentation: an inert file that is a conventional document name (`README`, `CHANGELOG.md`,
/// `LICENSE`) anywhere in the tree, or a markup document (`.md`, `.rst`) under a `docs`/`doc` directory.
/// These are the only inert changes that stay silent. Any other inert file, including a data or text file
/// under `docs/`, is reported as unobserved, because a test may load it through a path it computes.
pub fn is_doc_noise(path: &str) -> bool {
    if !is_inert(path) {
        return false;
    }
    let mut parts: Vec<&str> = path.split('/').collect();
    let base = parts.pop().unwrap_or("");
    if is_doc_name(base) {
        return true;
    }
    let markup = matches!(file_ext(base).as_deref(), Some("md" | "rst"));
    markup && parts.iter().any(|c| matches!(c.to_ascii_lowercase().as_str(), "docs" | "doc"))
}

/// `__snapshots__/Foo.test.ts.snap` belongs to the test `Foo.test.ts` next to that directory.
fn snapshot_owner(path: &str) -> Option<String> {
    let stem = path.strip_suffix(".snap")?;
    let (dir, name) = stem.rsplit_once('/')?;
    let base = dir.strip_suffix("/__snapshots__").or_else(|| (dir == "__snapshots__").then_some(""))?;
    Some(if base.is_empty() { name.to_string() } else { format!("{base}/{name}") })
}

/// Does `s` start with a brace alternation (`{a,b}`) or a character class (`[ab]`)? An
/// interpolation (`{name}`, `${n}`) or a list of patterns (`[a/*.py, b/*.py]`) is neither.
fn starts_glob_group(s: &str) -> bool {
    // Each scan stops at the first character a group cannot hold, another opener included, so
    // trying every opener of a long run of them stays linear.
    let mut chars = s.chars();
    match chars.next() {
        Some('{') => {
            let mut comma = false;
            for c in chars {
                match c {
                    '}' => return comma,
                    ',' => comma = true,
                    c if c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '*' | '?') => {}
                    _ => return false,
                }
            }
            false
        }
        Some('[') => {
            let mut empty = true;
            for c in chars {
                match c {
                    ']' => return !empty,
                    c if c.is_whitespace() || matches!(c, '[' | '/' | '*' | '?' | '.' | ',') => return false,
                    _ => empty = false,
                }
            }
            false
        }
        _ => false,
    }
}

/// An unquoted word without the list syntax around it: `%w[t/[ab].json]` and `[t/[ab].json,`
/// both hold the pattern `t/[ab].json`.
fn bare_word(word: &str) -> &str {
    let mut w = ["%w", "%W"].iter().find_map(|p| word.strip_prefix(p)).unwrap_or(word);
    while w.starts_with(['[', '{', ',']) && !starts_glob_group(w) {
        w = &w[1..];
    }
    let opened = w.matches(['[', '{']).count();
    let mut unmatched = w.matches([']', '}']).count().saturating_sub(opened);
    loop {
        if let Some(rest) = w.strip_suffix(',') {
            w = rest;
        } else if let Some(rest) = w.strip_suffix([']', '}']).filter(|_| unmatched > 0) {
            w = rest;
            unmatched -= 1;
        } else {
            return w;
        }
    }
}

/// Does the source name the directory `d` (with its trailing slash) as a path of its own?
/// `Some(false)` is a maybe: a bracket or brace list follows that may be a glob this does not read,
/// or an unknown prefix comes before it.
/// A directory path that is only part of a longer one does not count: neither the front of it
/// (`d/x.json`, `d/*.json`, `d/[ab].json`, `d/{a,b}.json`) nor the end of it (`data/` for `a`, `x/d/` for `d`). Quotes, spaces
/// and interpolation (`d/{n}`, `d/${n}`) and prefixes like `./` or `$ROOT/` still count.
fn dir_mention(s: &str, d: &str) -> Option<bool> {
    fn is_name(c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
    }
    let needle = format!("{d}/");
    let standalone = |at: usize| {
        let rest = &s[at + needle.len()..];
        let mut after = rest.chars();
        let continues = match after.next() {
            Some('.') => after.next().is_some_and(char::is_alphanumeric),
            Some(c) => c.is_alphanumeric() || matches!(c, '/' | '_' | '-' | '*' | '?'),
            None => false,
        };
        if continues || starts_glob_group(rest) {
            return false;
        }
        let before = &s[..at];
        let Some(parent) = before.strip_suffix('/') else { return !before.ends_with(is_name) };
        // An earlier segment that is a plain name makes this a different directory.
        let head = parent.trim_end_matches(is_name);
        matches!(&parent[head.len()..], "" | "." | "..") || head.ends_with('$')
    };
    // The surest of all the mentions.
    s.match_indices(&needle)
        .filter(|(at, _)| standalone(*at))
        .map(|(at, _)| {
            let rest = &s[at + needle.len()..];
            let list = rest.strip_prefix('{').and_then(|r| r.split_once('}')).is_some_and(|(body, _)| body.contains(','));
            // Only `./` says where a prefix leads. After `{root}/`, `$ROOT/`, `../`, `*/` or the
            // `/` of `base + "/t/"` the directory may be somewhere else.
            let behind_unknown = match s[..at].strip_suffix('/') {
                Some(parent) => parent.strip_suffix('.').is_none_or(|head| head.ends_with(['.', '/'])),
                None => s[..at].ends_with('}'),
            };
            !(list || rest.starts_with('[') || behind_unknown)
        })
        .max()
}

/// Is `name` in `s` as a name of its own, not only inside a longer one (`a.json` in `data.json`)?
fn stands_alone(s: &str, name: &str) -> bool {
    fn is_name(c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '-')
    }
    s.match_indices(name).any(|(at, _)| {
        let mut after = s[at + name.len()..].chars();
        let longer_after = match after.next() {
            Some('.') => after.next().is_some_and(char::is_alphanumeric),
            Some(c) => is_name(c),
            None => false,
        };
        !longer_after && !s[..at].ends_with(|c| is_name(c) || c == '.')
    })
}

/// Directory prefixes of a repo-relative path: "a/b/c.json" -> ["a", "a/b"].
fn dir_prefixes(c: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let parts: Vec<&str> = c.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            cur.push('/');
        }
        cur.push_str(part);
        if i + 1 < parts.len() {
            out.push(cur.clone());
        }
    }
    out
}

/// The directory that contains both test `t` and the changed file `c`, if any.
fn shared_dir(t: &str, c: &str) -> Option<String> {
    let mut dir = parent_dir(t);
    while let Some(d) = dir {
        if c.starts_with(&format!("{d}/")) {
            return Some(d);
        }
        dir = parent_dir(&d);
    }
    None
}

/// The directory part of a repo-relative path: "a/b/c.py" -> Some("a/b"); "c.py" -> None.
fn parent_dir(rel: &str) -> Option<String> {
    let idx = rel.rfind('/')?;
    let dir = &rel[..idx];
    if dir.is_empty() {
        None
    } else {
        Some(dir.to_string())
    }
}

/// Glob patterns a source mentions: quoted strings and bare path/glob tokens that contain glob
/// metacharacters. A pattern is only a candidate here; matching it against a path is up to the
/// caller. The two passes are independent, so an unpaired quote (`# Don't`, a Rust lifetime)
/// cannot hide what follows it.
fn glob_patterns_in(s: &str) -> Vec<String> {
    fn is_quote(c: char) -> bool {
        matches!(c, '"' | '\'' | '`')
    }
    fn is_delim(c: char) -> bool {
        c.is_whitespace() || is_quote(c) || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '=' | '|' | '<' | '>' | '&')
    }
    /// A pattern made of wildcards and punctuation only (`*`, `**`, the `*/` closing a comment)
    /// would match nearly every file.
    fn has_literal(pattern: &str) -> bool {
        let mut in_class = false;
        pattern.chars().any(|c| {
            match c {
                '[' => in_class = true,
                ']' => in_class = false,
                _ => return !in_class && c.is_alphanumeric(),
            }
            false
        })
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |pattern: &str| {
        if has_literal(pattern) && seen.insert(pattern.to_string()) {
            out.push(pattern.to_string());
        }
    };
    // Quoted strings, which may hold spaces, braces or brackets. Every quote is tried as an opening
    // one and closes on the same line, so a stray quote cannot shift the pairing of the others.
    for line in s.lines() {
        for (i, quote) in line.char_indices().filter(|(_, c)| is_quote(*c)) {
            let rest = &line[i + 1..];
            // An escaped quote (`"cmd \"t/*.json\""`) closes at the next quote, escaped or not. That
            // keeps the scan linear: letting each one run on to an unescaped quote is quadratic.
            let escaped_opener = line[..i].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1;
            let mut escaped = false;
            let end = rest.find(|c| {
                let close = c == quote && (escaped_opener || !escaped);
                escaped = c == '\\' && !escaped;
                close
            });
            let quoted = end.map(|e| &rest[..e]).map(|q| if escaped_opener { q.trim_end_matches('\\') } else { q });
            if let Some(quoted) = quoted.filter(|q| q.contains(['*', '?', '[', '{'])) {
                push(quoted);
            }
        }
    }
    // Bare tokens: only ones that look like a path or a file name (`2 * 3` is arithmetic).
    let is_path = |t: &str| t.contains(['/', '.']);
    for word in s.split(|c| is_delim(c) && !matches!(c, '[' | ']' | '{' | '}' | ',')) {
        // A word holding `{a,b}` or `[ab]` is one pattern, with or without `*`: its pieces
        // (`*.json` out of `t/{a,b}*.json`) would match files the pattern does not.
        let whole = bare_word(word);
        if is_path(whole) && whole.match_indices(['{', '[']).any(|(at, _)| starts_glob_group(&whole[at..])) {
            push(whole);
            continue;
        }
        for tok in word.split(is_delim) {
            if tok.contains(['*', '?']) && is_path(tok) {
                push(tok);
            }
        }
    }
    out
}

/// `pattern` without leading parts that cannot be resolved from the source (`$ROOT/`, `../`, or
/// the `/` left over from `base + "/t/*.json"`), as long as a directory name remains to anchor it.
fn anchored_glob(pattern: &str) -> &str {
    let mut rest = pattern;
    while let Some((head, tail)) = rest.split_once('/') {
        // `{a,b}/` also ends in `}`, but it says which directories are read.
        let alternation = head.match_indices('{').any(|(at, _)| starts_glob_group(&head[at..]));
        let unresolved = matches!(head, "" | "." | "..") || (head.contains(['$', '}']) && !alternation);
        if !unresolved || !tail.contains('/') {
            break;
        }
        rest = tail;
    }
    rest
}

/// A fingerprint that can never equal an earlier one: unreadable files always count as changed.
fn unreadable_fp() -> String {
    format!("unreadable:{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0))
}

fn hash_file_streaming(path: &Path) -> std::io::Result<String> {
    let mut h = blake3::Hasher::new();
    h.update_reader(std::fs::File::open(path)?)?;
    Ok(h.finalize().to_hex()[..16].to_string())
}

/// The current state of the working tree, parsed once and shared by all adapters.
pub struct Scan {
    pub root: std::path::PathBuf,
    pub snap: BTreeMap<String, String>,
    /// Files whose fingerprint in `snap` leaves something out (comments, layout): path -> hash of the whole text.
    pub text: BTreeMap<String, String>,
    /// adapter index -> path -> extraction cache entry (edges resolved against the current tree).
    pub graphs: Vec<BTreeMap<String, CacheEntry>>,
    /// Sources of files owned by at least one adapter.
    pub sources: BTreeMap<String, String>,
    pub commit: String,
    /// Files matched by `cfg.ignore`: path -> content fingerprint (empty when truncated).
    pub ignored: BTreeMap<String, String>,
    /// More than `MAX_IGNORED_TRACKED` ignored files, so none were fingerprinted.
    pub ignored_truncated: bool,
}

fn discovery_hash(a: &dyn Adapter) -> String {
    let key = a.discovery_key();
    if key.is_empty() {
        key
    } else {
        crate::hash_str(&key)
    }
}

/// What an adapter reads from one file: its path, fingerprint, imports and units.
type FileRead = (String, String, Extracted, Option<Vec<Unit>>);

/// The fingerprint of a file, and its text when an adapter reads it.
fn read_file(abs: &Path, rel: &str, owner: Option<&dyn Adapter>) -> (String, Option<String>) {
    match std::fs::metadata(abs).map(|m| m.len()) {
        Err(_) => (unreadable_fp(), None),
        // Too large to parse: hash the real bytes so an edit (a big lockfile) is still seen.
        Ok(n) if n > MAX_PARSE_BYTES => (hash_file_streaming(abs).unwrap_or_else(|_| unreadable_fp()), None),
        Ok(_) => match std::fs::read(abs) {
            Err(_) => (unreadable_fp(), None),
            // Line endings are not content: a CRLF checkout (core.autocrlf on Windows) must select
            // exactly what an LF checkout does, so text is normalised before it is hashed or parsed.
            Ok(bytes) => match (owner, std::str::from_utf8(&bytes)) {
                (Some(a), Ok(text)) => {
                    let text = crate::adapter::normalize_eol(text);
                    (a.fingerprint(rel, &text), Some(text.into_owned()))
                }
                // Not UTF-8: keep it in the graph (lossy text) but fingerprint the exact bytes.
                (Some(_), Err(_)) => (hash_bytes(&bytes), Some(String::from_utf8_lossy(&bytes).into_owned())),
                (None, Ok(text)) => (hash_bytes(crate::adapter::normalize_eol(text).as_bytes()), None),
                (None, Err(_)) => (hash_bytes(&bytes), None),
            },
        },
    }
}

/// `f` of every item, in the order of the items, on all cores: parsing is most of a scan.
pub fn in_parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    in_parallel_from(64, items, f)
}

/// The same for work that is worth another core for every `least` items.
pub fn in_parallel_from<T: Sync, R: Send>(least: usize, items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(items.len().div_ceil(least));
    if threads <= 1 {
        return items.iter().map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let mut out = Vec::new();
        loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some(item) = items.get(i) else { return out };
            out.push((i, f(item)));
        }
    };
    let mut done: Vec<(usize, R)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

pub fn scan(root: &Path, adapters: &[Box<dyn Adapter>], cfg: &Config, old: Option<&Map>) -> Result<Scan> {
    let mut snap = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut paths: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut ignored_paths: Vec<String> = Vec::new();

    let gi = cfg.respect_gitignore;
    let walker = WalkBuilder::new(root).hidden(false).require_git(false).follow_links(true).git_ignore(gi).git_global(gi).git_exclude(gi).ignore(gi).filter_entry(|e| !skip_entry(e)).build();
    let mut found: BTreeSet<String> = if gi { tracked_but_ignored(root).into_iter().collect() } else { BTreeSet::new() };
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                skipped.push(err.to_string());
                continue;
            }
        };
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let Some(rel) = rel.to_str() else {
            skipped.push(format!("{} (name is not valid UTF-8)", rel.to_string_lossy()));
            continue;
        };
        found.insert(crate::adapter::norm_slashes(rel));
    }
    for rel in found {
        if cfg.ignore.iter().any(|g| glob::matches(g, &rel)) {
            ignored_paths.push(rel);
        } else {
            paths.push(rel);
        }
    }
    if !skipped.is_empty() {
        eprintln!("trimtest: warning: {} path(s) could not be read and are not tracked, e.g. {}", skipped.len(), skipped.iter().take(3).cloned().collect::<Vec<_>>().join("; "));
    }

    // Cached extractions are only trusted when the same trimtest version wrote them.
    let old = old.filter(|m| m.tool == crate::map::TOOL_VERSION);
    let old_caches: Vec<Option<&BTreeMap<String, CacheEntry>>> =
        adapters.iter().map(|a| old.filter(|m| m.discovery.get(&a.name()).cloned().unwrap_or_default() == discovery_hash(a.as_ref())).and_then(|m| m.cache.get(&a.name()))).collect();
    // Everything that needs a file's syntax tree happens in one go, for all adapters, so that it is parsed once.
    let mut texts = BTreeMap::new();
    let files = in_parallel(&paths, |rel| {
        let owners: Vec<usize> = (0..adapters.len()).filter(|i| adapters[*i].owns(rel)).collect();
        let (fp, src) = read_file(&root.join(rel), rel, owners.first().map(|i| adapters[*i].as_ref()));
        let read: Vec<(usize, FileRead)> = src
            .iter()
            .flat_map(|src| owners.iter().map(move |i| (*i, src)))
            .map(|(i, src)| {
                let a = &adapters[i];
                let fp = a.fingerprint(rel, src);
                let (ex, units) = match old_caches[i].and_then(|c| c.get(rel)) {
                    Some(hit) if hit.fp == fp && hit.units.is_some() => (hit.ex.clone(), hit.units.clone()),
                    Some(hit) if hit.fp == fp => (hit.ex.clone(), a.units(rel, src)),
                    _ => (a.extract(rel, src), a.units(rel, src)),
                };
                (i, (rel.clone(), fp, ex, units))
            })
            .collect();
        let text = src.as_ref().map(|src| hash_bytes(src.as_bytes())).filter(|h| *h != fp);
        (fp, src, text, read)
    });
    let mut read_by: Vec<Vec<FileRead>> = adapters.iter().map(|_| Vec::new()).collect();
    for (rel, (fp, src, text, read)) in paths.iter().zip(files) {
        if let Some(text) = text {
            texts.insert(rel.clone(), text);
        }
        if let Some(text) = src {
            sources.insert(rel.clone(), text);
        }
        snap.insert(rel.clone(), fp);
        for (i, file) in read {
            read_by[i].push(file);
        }
    }

    // `ignore`-matched files never enter the graph; only their content fingerprints are kept so a
    // Map baseline can report an edit as unobserved. Too many and nothing is stored.
    let mut ignored = BTreeMap::new();
    let ignored_truncated = ignored_paths.len() > crate::map::MAX_IGNORED_TRACKED;
    if !ignored_truncated {
        for rel in ignored_paths {
            let abs = root.join(&rel);
            let fp = match std::fs::metadata(&abs).map(|m| m.len()) {
                Err(_) => unreadable_fp(),
                Ok(n) if n > MAX_PARSE_BYTES => hash_file_streaming(&abs).unwrap_or_else(|_| unreadable_fp()),
                Ok(_) => match std::fs::read(&abs) {
                    Err(_) => unreadable_fp(),
                    Ok(bytes) => match std::str::from_utf8(&bytes) {
                        Ok(text) => hash_bytes(crate::adapter::normalize_eol(text).as_bytes()),
                        Err(_) => hash_bytes(&bytes),
                    },
                },
            };
            ignored.insert(rel, fp);
        }
    }

    let mut graphs = Vec::new();
    for (a, read) in adapters.iter().zip(read_by) {
        let mut entries: BTreeMap<String, CacheEntry> = BTreeMap::new();
        let mut idx = Index::default();
        for (rel, fp, mut ex, units) in read {
            let rel = &rel;
            if !ex.is_test && cfg.tests.iter().any(|g| glob::matches(g, rel)) {
                ex.is_test = true;
            }
            idx.files.insert(rel.clone());
            for sym in &ex.provides {
                idx.provides.entry(sym.clone()).or_default().push(rel.clone());
            }
            entries.insert(rel.clone(), CacheEntry { fp, ex, edges: Vec::new(), units });
        }
        let froms: Vec<String> = entries.keys().cloned().collect();
        let mut base: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        // Files with a computed load: they import every non-test file but themselves (a test that is edited is
        // selected anyway). One marker edge says so; an edge to each file would make the graph quadratic.
        let mut any_source: Vec<&str> = Vec::new();
        // Links that only a server makes (see `SERVER_SPEC`).
        let mut served: BTreeSet<(String, String)> = BTreeSet::new();
        for (from, entry) in &entries {
            let mut edges: BTreeSet<String> = BTreeSet::new();
            let (servers, imports): (Vec<&String>, Vec<&String>) = entry.ex.imports.iter().partition(|s| s.starts_with(crate::adapter::SERVER_SPEC));
            for (spec, server) in imports.into_iter().map(|s| (s, false)).chain(servers.into_iter().map(|s| (s, true))) {
                for target in a.resolve(from, spec, &idx) {
                    if target != *from && idx.has(&target) && edges.insert(target.clone()) && server {
                        served.insert((from.clone(), target));
                    }
                }
            }
            if entry.ex.imports.iter().any(|s| s == crate::adapter::ANY_SPEC) {
                edges.insert(crate::adapter::ANY_SOURCE_SPEC.to_string());
                any_source.push(from.as_str());
            }
            base.insert(from.clone(), edges);
        }
        // A process started by a file can run any project file, and no import says which. Every file that
        // spawns processes, and every file that reaches one through its imports, is found by walking the
        // import edges backwards from the spawning files. A test in that set depends on every file, as the
        // recording tier does (see `Adapter::spawns_processes`); a test that only imports a spawner is covered.
        let mut importers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (from, edges) in &base {
            for to in edges.iter().filter(|to| !served.contains(&(from.clone(), to.to_string()))) {
                importers.entry(to.as_str()).or_default().push(from.as_str());
            }
        }
        let with_importers = |matches: &(dyn Fn(&String, &str) -> bool + Sync), through: &dyn Fn(&str) -> bool| {
            let matching = in_parallel(&froms, |f| sources.get(f).is_some_and(|src| matches(f, src)));
            let mut out: BTreeSet<String> = froms.iter().zip(matching).filter(|(_, m)| *m).map(|(f, _)| f.clone()).collect();
            let mut queue: Vec<String> = out.iter().cloned().collect();
            // The files with a computed load import every non-test file: they join once, at the first one.
            let mut any_joined = false;
            while let Some(file) = queue.pop() {
                let any = !any_joined && !entries[&file].ex.is_test;
                any_joined |= any;
                for &importer in importers.get(file.as_str()).into_iter().flatten().chain(any_source.iter().filter(|_| any)) {
                    if through(importer) && out.insert(importer.to_string()) {
                        queue.push(importer.to_string());
                    }
                }
            }
            out
        };
        // Behind a `stop_at` file, what spawns processes is no concern of the tests in front of it.
        let stop = stop_globs(cfg, &a.name());
        let open = |f: &str| entries[f].ex.is_test || !is_stopped(stop, f);
        let reaches = with_importers(&|f, src| open(f) && a.spawns_processes(src), &open);
        // What is only run from build output is out of a started process's reach unless the test looks for it.
        let built_only = froms.iter().any(|f| a.runs_only_when_built(f));
        // Passed on through test code alone: nothing else can use what a test file says.
        let finds = if built_only { with_importers(&|f, src| a.test_side(f) && a.finds_build_output(f, src), &|f| a.test_side(f)) } else { BTreeSet::new() };
        for from in &froms {
            let mut edges = base.remove(from).unwrap_or_default();
            // One marker stands for "every other file". Naming each file would store N edges per spawning test.
            if entries[from].ex.is_test && reaches.contains(from) {
                let marker = if !built_only || finds.contains(from) { crate::adapter::ANY_SPEC } else { crate::adapter::ANY_UNBUILT_SPEC };
                edges.insert(marker.to_string());
            }
            entries.get_mut(from).unwrap().edges = edges.into_iter().collect();
        }
        graphs.push(entries);
    }

    Ok(Scan { root: root.to_path_buf(), snap, text: texts, graphs, sources, commit: git_head(root), ignored, ignored_truncated })
}

impl Scan {
    pub fn to_map(&self, adapters: &[Box<dyn Adapter>]) -> Map {
        let mut cache = BTreeMap::new();
        for (a, g) in adapters.iter().zip(&self.graphs) {
            cache.insert(a.name(), g.clone());
        }
        Map {
            rewritten: BTreeMap::new(),
            discovery: adapters.iter().map(|a| (a.name(), discovery_hash(a.as_ref()))).collect(),
            version: crate::map::MAP_VERSION,
            tool: crate::map::TOOL_VERSION.to_string(),
            created: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            commit: self.commit.clone(),
            snap: self.snap.clone(),
            text: self.text.clone(),
            cache,
            rec: BTreeMap::new(),
            ignored: self.ignored.clone(),
            ignored_truncated: self.ignored_truncated,
        }
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct SelectedTest {
    pub test: String,
    pub reason: String,
    /// 0 = failed last run, 1 = changed/new, 2 = affected
    pub rank: u8,
    /// Every reason this test was picked (`reason` is the first).
    #[serde(default)]
    pub reasons: Vec<String>,
    /// Evidence behind the pick: `static` graph, `recorded` execution, `rule` (config, snapshot,
    /// name match, previous failure) or `full` (everything runs).
    #[serde(default)]
    pub tier: String,
    /// True only when every reason this test was picked is a recording (`recorded` tier). Result reuse may skip such
    /// a test, because its recorded closure is all the selection depends on. Not serialized.
    #[serde(skip)]
    pub recorded_only: bool,
    /// Changed files that pulled this test in (empty for `full`, failed-last-run).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Keys of the changed units (functions, classes, statements) behind a function-level pick.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
    /// How many more distinct reasons the test had than `reasons` holds (capped, see `MAX_REASONS`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_reasons: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Serialize, Clone)]
pub struct AdapterSelection {
    pub adapter: String,
    pub full: Option<String>,
    pub total_tests: usize,
    pub selected: Vec<SelectedTest>,
    /// Changed files this adapter's own tests reach (graph, `[map]` rules, files a test names). Not serialized:
    /// `--project` uses it to tell a file another project covers from one nothing covers.
    #[serde(skip)]
    pub reached: Vec<String>,
}

#[derive(Debug, Serialize, Clone)]
pub struct Selection {
    pub baseline: String,
    pub changed: Vec<String>,
    /// Changed files that no test is known to reach, and those in `partly_reached`.
    pub unobserved: Vec<String>,
    /// The part of `unobserved` that some selected test does reach, while other tests may use it unseen (specs that
    /// open the running app, see `Pass::e2e_gap`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub partly_reached: Vec<String>,
    pub adapters: Vec<AdapterSelection>,
}

/// How "what changed" is determined.
pub enum Baseline<'a> {
    /// Compare against the recorded map by fingerprint (works on uncommitted edits).
    Map(&'a Map),
    /// Compare against a git ref; no map is needed.
    /// `ancestors`: changed files above the project root that can still trigger a full run, as paths relative
    /// to their anchor directory (`Cargo.lock`, `.github/workflows/ci.yml`). Never tests, never unobserved.
    Git { changed: Vec<String>, deleted: Vec<String>, ancestors: Vec<String>, label: String, merge_base: String },
}

/// Which evidence selection may use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    /// Use recorded coverage for tests that have a valid recording; static graph for the rest.
    Auto,
    /// Ignore recordings.
    Static,
}

impl SelectedTest {
    /// A test picked because the whole adapter runs (`tier` is `full`).
    fn full(test: &str, reason: &str) -> SelectedTest {
        SelectedTest {
            test: test.to_string(),
            reason: reason.to_string(),
            rank: 2,
            reasons: vec![reason.to_string()],
            tier: "full".into(),
            recorded_only: false,
            files: Vec::new(),
            units: Vec::new(),
            more_reasons: 0,
        }
    }
}

/// The tests picked so far for one adapter, keyed by path. Only files the graph marks as tests count.
struct Chosen<'a> {
    graph: &'a BTreeMap<String, CacheEntry>,
    picked: BTreeMap<String, SelectedTest>,
    /// Reasons left out past `MAX_REASONS`, per test.
    dropped: BTreeMap<String, std::collections::BTreeSet<u64>>,
}

/// A reason later code looks for by name (`is_new`, result reuse, the budget): never dropped, never counted.
fn is_marker_reason(r: &str) -> bool {
    r == "new test" || r == "failed last run" || r == UNSKIPPABLE_REASON
}

/// Most reasons kept per selected test; the rest are counted.
const MAX_REASONS: usize = 20;

impl Chosen<'_> {
    fn add(&mut self, t: &str, reason: String, rank: u8, tier: &str) {
        if !self.graph.get(t).map(|e| e.ex.is_test).unwrap_or(false) {
            return;
        }
        // A pick that only forces a run (failed last run, unskippable) does not depend on any file outside the test's
        // own recording, so it does not stop a recorded pass from being reused.
        let neutral = tier == "recorded" || reason == "failed last run" || reason == UNSKIPPABLE_REASON;
        self.picked
            .entry(t.to_string())
            .and_modify(|s| {
                s.rank = s.rank.min(rank);
                s.recorded_only &= neutral;
                if !s.reasons.contains(&reason) {
                    // Marker reasons carry meaning for later code and are always kept; they do not count against the cap.
                    if is_marker_reason(&reason) || s.reasons.iter().filter(|r| !is_marker_reason(r)).count() < MAX_REASONS {
                        s.reasons.push(reason.clone());
                    } else {
                        // Thousands of chains per test would make the stored selection gigabytes (issue 109).
                        // Only a hash is kept, so the count stays exact without holding the strings.
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        std::hash::Hash::hash(&reason, &mut h);
                        let seen = self.dropped.entry(t.to_string()).or_default();
                        seen.insert(std::hash::Hasher::finish(&h));
                        s.more_reasons = seen.len();
                    }
                }
            })
            .or_insert(SelectedTest {
                test: t.to_string(),
                reason: reason.clone(),
                rank,
                reasons: vec![reason],
                tier: tier.to_string(),
                recorded_only: neutral,
                files: Vec::new(),
                units: Vec::new(),
                more_reasons: 0,
            });
    }

    /// Record the changed file (and unit) behind the pick just made for `t`.
    fn note(&mut self, t: &str, file: &str, unit: Option<&str>) {
        if let Some(s) = self.picked.get_mut(t) {
            if !s.files.iter().any(|f| f == file) {
                s.files.push(file.to_string());
            }
            if let Some(u) = unit.filter(|u| !s.units.iter().any(|x| x == u)) {
                s.units.push(u.to_string());
            }
        }
    }
}

/// What one run of `select` knows about the change, shared by every adapter.
struct Change<'a> {
    scan: &'a Scan,
    adapters: &'a [Box<dyn Adapter>],
    cfg: &'a Config,
    /// Changed files followed by deleted ones.
    all_changed: &'a [String],
    deleted: &'a [String],
    /// Changed files above the project root, checked only for full-run triggers (see `Baseline::Git`).
    ancestors: &'a [String],
    /// The map the change is measured against (`None` for a git baseline).
    old_map: Option<&'a Map>,
    /// The map that holds recordings (`None` when none was given).
    recorded: Option<&'a Map>,
    /// The same map, and the deleted files, before renames were carried over: to a test that opens files by name, a
    /// renamed file is gone.
    unmoved: (Option<&'a Map>, &'a [String]),
    tier: Tier,
}

/// Selection state for one adapter once the full-run triggers did not fire.
struct Pass<'a> {
    ch: &'a Change<'a>,
    a: &'a dyn Adapter,
    graph: &'a BTreeMap<String, CacheEntry>,
    tests: &'a [&'a String],
    /// Reverse dependency graph: importee -> importers.
    rev: Rev<'a>,
    /// Tests that depend on every file (the broad marker). They are importers of every file, kept out of `rev`.
    broad: BTreeMap<&'a str, bool>,
    /// Recordings usable for this adapter (`None` on the static tier).
    rec: Option<&'a BTreeMap<String, RecEntry>>,
    cur_tool: String,
    /// Changed files some valid recording executed.
    rec_hit: BTreeSet<&'a str>,
    /// Module-level reverse graph (`Adapter::coarse_resolve`), built when a changed file needs it.
    coarse: std::cell::OnceCell<Option<HashMap<&'a str, Vec<&'a str>>>>,
    /// See [`Pass::guesses`].
    guesses: std::cell::OnceCell<HashMap<&'a str, BTreeSet<String>>>,
    /// The files behind the computed-load marker, by each file they name (see [`Pass::naming_importers`]).
    named_by_any: std::cell::OnceCell<HashMap<String, Vec<&'a str>>>,
    /// The git revision the change is measured against, when there is no baseline map.
    base: Option<&'a str>,
}

/// Stage 1: why this adapter must run everything, if it must. The reason names one file, which goes into `handled`.
/// `covered` gets every changed file that is a trigger for this adapter: its full run accounts for all of them.
fn full_run_reason(ch: &Change, a: &dyn Adapter, graph: &BTreeMap<String, CacheEntry>, force_full: &Option<String>, handled: &mut BTreeSet<String>, covered: &mut BTreeSet<String>) -> Option<String> {
    let triggers = a.full_run_triggers();
    let extra = ch.cfg.full_run.extra.clone();
    let mut full_reason = force_full.clone();
    // Ancestor files were filtered to the ones that govern this project (see `git_changes`), so they are
    // matched by name alone; a glob that over-matches only widens the run.
    for c in ch.ancestors {
        if full_reason.is_some() {
            break;
        }
        if c.starts_with("../") {
            if a.external_roots().iter().any(|r| under_root(r.trim_end_matches('/'), c)) {
                full_reason = Some(format!("{c} is outside the project but it builds from that directory"));
                break;
            }
            continue;
        }
        let hit = triggers.iter().any(|g| glob::matches_trigger(g, c)) || ch.cfg.full_run.default_hit(c) || extra.iter().any(|g| glob::matches_trigger(g, c));
        if hit {
            full_reason = Some(format!("../{c} is a full-run trigger"));
            break;
        }
    }
    for c in ch.all_changed {
        let t_hit = a.is_trigger_outside(c) || !a.traces(c) && trigger_applies(a.root(), c) && triggers.iter().any(|g| glob::matches_trigger(g, c));
        // Cross-cutting defaults (CI, Docker, env, ...) also fire for a file outside every project (a root `.github/`).
        // A CI folder (`.github/`) governs everything beside it, whether or not a project sits at that level.
        let t_hit = t_hit
            || (ch.cfg.full_run.default_hit(c)
                && !a.traces(c)
                && match ci_scope(c) {
                    Some(dir) => under_root(dir, a.root()) || under_root(a.root(), dir),
                    None => trigger_applies(a.root(), c) || !ch.adapters.iter().any(|x| x.holds_projects() && trigger_applies(x.root(), c) || x.keeps_from(c, a)),
                });
        if t_hit || extra.iter().any(|g| glob::matches_trigger(g, c)) {
            covered.insert(c.clone());
            if full_reason.is_none() {
                full_reason = Some(format!("{c} is a full-run trigger"));
                handled.insert(c.clone());
            }
        }
    }
    let builds_from = a.path_dependencies(&ch.scan.root);
    for c in ch.all_changed.iter().filter(|c| builds_from.iter().any(|d| under_root(d, c) && dependency_change_matters(ch, a, graph, d, c))) {
        covered.insert(c.clone());
        full_reason.get_or_insert_with(|| format!("{c} is outside the project but it builds from that directory"));
    }
    // Deleting a tracked source file we cannot trace without a map edge -> be conservative.
    if full_reason.is_none() && ch.old_map.is_none() {
        if let Some(d) = ch.deleted.iter().find(|d| a.owns(d)) {
            full_reason = Some(format!("{d} was deleted and there is no map to trace its dependents"));
        }
    }
    full_reason
}

/// Can a change to `c`, in the directory `dir` that `a` builds from, change what `a` tests in a way its edges do not
/// show? Of a dependency, neither the documentation nor the test files are built into anything.
fn dependency_change_matters(ch: &Change, a: &dyn Adapter, graph: &BTreeMap<String, CacheEntry>, dir: &str, c: &str) -> bool {
    // The project's own files are traced one by one. That includes a dependency inside it, once an import from outside
    // the dependency was resolved to a file of it: until then nothing says that the adapter knows its name.
    let linked = || graph.iter().any(|(from, e)| !under_root(dir, from) && e.edges.iter().any(|to| under_root(dir, to)));
    if is_doc_noise(c) || a.owns(c) && (under_root(dir, a.root()) || linked()) {
        return false;
    }
    // A test file alone does not say so: a Rust source file with a `#[cfg(test)]` module is one too.
    let in_test_dir = crate::adapter::strip_root(dir, c).split('/').rev().skip(1).any(|p| matches!(p, "test" | "tests" | "Tests" | "spec"));
    !(in_test_dir && ch.scan.graphs.iter().any(|g| g.get(c).is_some_and(|e| e.ex.is_test)))
}

/// The importers of one file, in the order [`Rev::new`] met them.
#[derive(Default)]
struct Importers<'a> {
    list: Vec<&'a str>,
    /// `list[..cur]` come from current edges, `list[cur..old]` from recorded ones, the rest from names removed since
    /// (`Pass::keep_users_of_removed_names`).
    cur: usize,
    old: usize,
}

/// The files whose edges hold [`crate::adapter::ANY_SOURCE_SPEC`]: each imports every non-test file but itself.
/// `cur` are those of the current graph, which cover its non-test files; `old` those of the recorded graph that are
/// still present, which cover the files that were not tests there. Exactly what their explicit edges used to reach.
/// Both are sorted, as the importers in [`Rev`] are.
struct AnySource<'a> {
    graph: &'a BTreeMap<String, CacheEntry>,
    old_cache: Option<&'a BTreeMap<String, CacheEntry>>,
    cur: Vec<&'a str>,
    old: Vec<&'a str>,
}

impl<'a> AnySource<'a> {
    fn new(graph: &'a BTreeMap<String, CacheEntry>, old_cache: Option<&'a BTreeMap<String, CacheEntry>>) -> AnySource<'a> {
        let has = |e: &CacheEntry| e.edges.iter().any(|t| t == crate::adapter::ANY_SOURCE_SPEC);
        let cur = graph.iter().filter(|(_, e)| has(e)).map(|(p, _)| p.as_str()).collect();
        let old = old_cache.into_iter().flatten().filter(|(p, e)| graph.contains_key(*p) && has(e)).map(|(p, _)| p.as_str()).collect();
        AnySource { graph, old_cache, cur, old }
    }

    /// Do the current markers, and the recorded ones, reach `n`?
    fn covers(&self, n: &str) -> (bool, bool) {
        let cur = !self.cur.is_empty() && self.graph.get(n).is_some_and(|e| !e.ex.is_test);
        let old = !self.old.is_empty() && self.old_cache.and_then(|c| c.get(n)).is_some_and(|e| !e.ex.is_test);
        (cur, old)
    }

    /// Is `f` behind the current marker, the recorded one, or both?
    fn holds(&self, f: &str) -> (bool, bool) {
        (self.cur.binary_search(&f).is_ok(), self.old.binary_search(&f).is_ok())
    }
}

/// Stage 2: reverse dependency graph (importee -> importers): current edges plus edges recorded in the map (covers
/// deletions). Broad markers stay out of it; the computed-load marker is expanded where it is read (see
/// [`AnySource`]).
struct Rev<'a> {
    map: HashMap<&'a str, Importers<'a>>,
    any: AnySource<'a>,
}

impl<'a> Rev<'a> {
    fn new(graph: &'a BTreeMap<String, CacheEntry>, old_cache: Option<&'a BTreeMap<String, CacheEntry>>) -> Rev<'a> {
        let mut map: HashMap<&str, Importers> = HashMap::new();
        for (p, e) in graph {
            for t in e.edges.iter().filter(|t| !is_marker(t)) {
                map.entry(t.as_str()).or_default().list.push(p.as_str());
            }
        }
        map.values_mut().for_each(|i| i.cur = i.list.len());
        if let Some(old_cache) = old_cache {
            for (p, e) in old_cache {
                if !graph.contains_key(p) {
                    continue;
                }
                for t in e.edges.iter().filter(|t| !is_marker(t)) {
                    map.entry(t.as_str()).or_default().list.push(p.as_str());
                }
            }
        }
        map.values_mut().for_each(|i| i.old = i.list.len());
        Rev { map, any: AnySource::new(graph, old_cache) }
    }

    /// Record one more importer, after the current and recorded ones.
    fn push(&mut self, to: &'a str, from: &'a str) {
        self.map.entry(to).or_default().list.push(from);
    }

    /// Call `f` on each importer of `n` in the order explicit edges listed them, with the files that import it
    /// through the current or the recorded computed-load marker only when `with` says so: pass what
    /// [`AnySource::covers`] says for `n`, or `false` for a marker whose files the caller has already met.
    fn each(&self, n: &str, with: (bool, bool), mut f: impl FnMut(&'a str)) {
        let (list, cur, old): (&[&'a str], usize, usize) = match self.map.get(n) {
            Some(i) => (&i.list, i.cur, i.old),
            None => (&[], 0, 0),
        };
        merge_sorted(&list[..cur], if with.0 { &self.any.cur } else { &[] }, n, &mut f);
        merge_sorted(&list[cur..old], if with.1 { &self.any.old } else { &[] }, n, &mut f);
        list[old..].iter().for_each(|&p| f(p));
    }

    /// Every importer of `n`, the computed-load marker's included.
    fn all(&self, n: &str) -> Vec<&'a str> {
        let mut out = Vec::new();
        self.each(n, self.any.covers(n), |p| out.push(p));
        out
    }
}

/// Merge two sorted lists into `f`, once per path, leaving `skip` out of `extra` (a file does not import itself).
fn merge_sorted<'a>(list: &[&'a str], extra: &[&'a str], skip: &str, f: &mut impl FnMut(&'a str)) {
    let (mut i, mut j) = (0, 0);
    loop {
        if extra.get(j) == Some(&skip) {
            j += 1;
            continue;
        }
        match (list.get(i), extra.get(j)) {
            (Some(&x), Some(&y)) if x == y => {
                f(x);
                i += 1;
                j += 1;
            }
            (Some(&x), Some(&y)) if x < y => {
                f(x);
                i += 1;
            }
            (_, Some(&y)) => {
                f(y);
                j += 1;
            }
            (Some(&x), None) => {
                f(x);
                i += 1;
            }
            (None, None) => return,
        }
    }
}

fn is_broad(edge: &str) -> bool {
    edge == crate::adapter::ANY_SPEC || edge == crate::adapter::ANY_UNBUILT_SPEC
}

/// An edge that stands for many files rather than naming one.
pub fn is_marker(edge: &str) -> bool {
    is_broad(edge) || edge == crate::adapter::ANY_SOURCE_SPEC
}

/// Tests that depend on every file through a broad marker (see the spawning pass in `scan`), each with whether that
/// includes the files only run from build output. Current edges and recorded ones count, as in `reverse_graph`, so a
/// stale recording can only widen the set.
fn broad_tests<'a>(graph: &'a BTreeMap<String, CacheEntry>, old_cache: Option<&'a BTreeMap<String, CacheEntry>>) -> BTreeMap<&'a str, bool> {
    let mut out: BTreeMap<&str, bool> = BTreeMap::new();
    for (p, e) in graph.iter().chain(old_cache.into_iter().flatten().filter(|(p, _)| graph.contains_key(*p))) {
        for edge in e.edges.iter().filter(|t| is_broad(t)) {
            *out.entry(p.as_str()).or_default() |= edge == crate::adapter::ANY_SPEC;
        }
    }
    out
}

fn is_playwright(adapter: &str) -> bool {
    adapter.strip_prefix("playwright").is_some_and(|rest| rest.is_empty() || rest.starts_with(['@', '#']))
}

/// The `[playwright] stop_at` globs, for the adapters they apply to.
pub fn stop_globs<'a>(cfg: &'a Config, adapter: &str) -> &'a [String] {
    if is_playwright(adapter) {
        &cfg.playwright.stop_at
    } else {
        &[]
    }
}

/// The `[playwright] by_function` globs, for the adapters they apply to.
pub fn function_globs<'a>(cfg: &'a Config, adapter: &str) -> &'a [String] {
    if is_playwright(adapter) {
        &cfg.playwright.by_function
    } else {
        &[]
    }
}

pub fn is_stopped(stop: &[String], path: &str) -> bool {
    stop.iter().any(|g| glob::matches(g, path))
}

/// Add to `seen` every file that imports one in `queue`, directly or through others, noting how it got there.
/// The importers of a file `open` rejects are not followed. What an earlier walk has `done` is left out.
fn walk_importers<'a>(rev: &Rev<'a>, open: &dyn Fn(&str) -> bool, done: &BTreeSet<&str>, queue: &mut VecDeque<&'a str>, seen: &mut BTreeSet<&'a str>, parent: &mut HashMap<&'a str, &'a str>) {
    // The files behind a computed-load marker import every file it covers. Once met they are all in `seen`, so they
    // are not listed again: that keeps the walk linear.
    let mut fresh = (true, true);
    // Where projects share many files, most edges lead to a file that has been met. A path is stored once per graph, so
    // its address tells that without comparing text. A path met at two addresses is only looked up twice.
    let mut met: HashSet<*const u8> = HashSet::new();
    while let Some(n) = queue.pop_front() {
        if !open(n) {
            continue;
        }
        let covers = rev.any.covers(n);
        rev.each(n, (fresh.0 && covers.0, fresh.1 && covers.1), |imp| {
            if met.insert(imp.as_ptr()) && !done.contains(imp) && seen.insert(imp) {
                parent.insert(imp, n);
                queue.push_back(imp);
            }
        });
        fresh = (fresh.0 && !covers.0, fresh.1 && !covers.1);
    }
}

/// The changed files that a test of `a` reads without importing them (`include_str!`, `//go:embed`), itself or
/// through the files it imports.
fn read_by_tests(a: &dyn Adapter, graph: &BTreeMap<String, CacheEntry>, all_changed: &[String]) -> Vec<String> {
    let readers = |c: &String| graph.iter().filter(|(_, e)| e.ex.reads.iter().any(|g| !a.reads_skip(g, c) && glob::matches(g, c))).map(|(f, _)| f.as_str()).collect::<VecDeque<&str>>();
    let mut rev = None;
    let mut reached = Vec::new();
    for c in all_changed {
        let mut queue = readers(c);
        if queue.is_empty() {
            continue;
        }
        let mut seen: BTreeSet<&str> = queue.iter().copied().collect();
        walk_importers(rev.get_or_insert_with(|| Rev::new(graph, None)), &|_| true, &BTreeSet::new(), &mut queue, &mut seen, &mut HashMap::new());
        if seen.iter().any(|f| graph.get(*f).is_some_and(|e| e.ex.is_test)) {
            reached.push(c.clone());
        }
    }
    reached
}

impl<'a> Pass<'a> {
    /// For an adapter that runs in full: the changed files its selection would have traced without the full run. A
    /// trigger changed beside a file does not make that file untraced. One the adapter cannot trace is left out, so it
    /// is still reported and `--strict` still runs every project. Selects nothing.
    fn traced(&self) -> BTreeSet<String> {
        let mut scratch = Chosen { graph: self.graph, picked: BTreeMap::new(), dropped: BTreeMap::new() };
        let (mut handled, mut traced, mut missed) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        self.reach(&mut scratch, &mut handled, &mut traced, &mut missed);
        self.user_mappings(&mut scratch, &mut handled, &mut traced);
        self.non_code_files(&mut scratch, &mut traced);
        traced.extend(handled.into_iter().filter(|c| !missed.contains(c)));
        traced
    }

    fn new(ch: &'a Change<'a>, a: &'a dyn Adapter, graph: &'a BTreeMap<String, CacheEntry>, tests: &'a [&'a String]) -> Pass<'a> {
        let rev = Rev::new(graph, ch.old_map.and_then(|m| m.cache.get(&a.name())));
        // Recorded tier: only trust a recording made against the current version of the test file.
        let rec: Option<&BTreeMap<String, RecEntry>> = if ch.tier == Tier::Auto { ch.recorded.and_then(|m| m.rec.get(&a.name())) } else { None };
        // A recording is also stale when the coverage tool changed since it was made.
        let cur_tool = if rec.is_some() { a.tool_version(&ch.scan.root) } else { String::new() };
        let broad = broad_tests(graph, ch.old_map.and_then(|m| m.cache.get(&a.name())));
        let mut pass =
            Pass { ch, a, graph, tests, rev, broad, rec, cur_tool, rec_hit: BTreeSet::new(), coarse: Default::default(), guesses: Default::default(), named_by_any: Default::default(), base: None };
        if let Some(r) = rec {
            for (t, e) in r {
                if pass.valid_rec(t).is_some() {
                    for c in ch.all_changed {
                        if e.files.contains(c) {
                            pass.rec_hit.insert(c.as_str());
                        }
                    }
                }
            }
        }
        pass
    }

    fn coarse_graph(&self) -> Option<&HashMap<&'a str, Vec<&'a str>>> {
        self.coarse
            .get_or_init(|| {
                let mut idx = Index::default();
                idx.files.extend(self.graph.keys().cloned());
                let mut rev: HashMap<&str, Vec<&str>> = HashMap::new();
                // Many files share an import (`self:`), and resolving one walks every file.
                for (from, e) in self.graph {
                    for spec in &e.ex.imports {
                        if spec.starts_with("sym:") {
                            continue;
                        }
                        for target in self.a.coarse_resolve(from, spec, &idx)? {
                            if let Some((to, _)) = self.graph.get_key_value(&target) {
                                if to != from {
                                    rev.entry(to.as_str()).or_default().push(from.as_str());
                                }
                            }
                        }
                    }
                }
                Some(rev)
            })
            .as_ref()
    }

    /// For each file whose edges include guesses (a computed or literal runtime lookup), what it really names.
    /// Current and recorded specs both count, as their edges do in `reverse_graph`.
    fn guesses(&self) -> &HashMap<&'a str, BTreeSet<String>> {
        self.guesses.get_or_init(|| {
            let mut idx = Index::default();
            for (p, e) in self.graph {
                idx.files.insert(p.clone());
                for sym in &e.ex.provides {
                    idx.provides.entry(sym.clone()).or_default().push(p.clone());
                }
            }
            let old_cache = self.ch.old_map.and_then(|m| m.cache.get(&self.a.name()));
            let mut out = HashMap::new();
            for (from, e) in self.graph {
                let old = old_cache.and_then(|c| c.get(from));
                let specs: Vec<&String> = e.ex.imports.iter().chain(old.into_iter().flat_map(|o| &o.ex.imports)).collect();
                if specs.iter().any(|s| s.as_str() == crate::adapter::ANY_SPEC || s.starts_with("rt:")) {
                    let named = specs.iter().filter(|s| s.as_str() != crate::adapter::ANY_SPEC).flat_map(|s| self.a.resolve_named(from, s, &idx)).collect();
                    out.insert(from.as_str(), named);
                }
            }
            out
        })
    }

    /// The importers of `n` that name it: a file with a guessed edge only counts where it names `n`.
    fn naming_importers(&self, n: &str) -> Vec<&'a str> {
        let guesses = self.guesses();
        let mut out = Vec::new();
        self.rev.each(n, (false, false), |imp| {
            if guesses.get(imp).is_none_or(|named| named.contains(n)) {
                out.push(imp);
            }
        });
        // A file behind the computed-load marker has a guessed edge to every file it covers, so only the ones it
        // names count; look those up by name rather than walking every such file.
        let covers = self.rev.any.covers(n);
        if covers != (false, false) {
            let by_name = self.named_by_any.get_or_init(|| {
                let mut by_name: HashMap<String, Vec<&'a str>> = HashMap::new();
                for &f in self.rev.any.cur.iter().chain(&self.rev.any.old) {
                    for name in guesses.get(f).into_iter().flatten() {
                        by_name.entry(name.clone()).or_default().push(f);
                    }
                }
                by_name
            });
            for &f in by_name.get(n).into_iter().flatten() {
                let holds = self.rev.any.holds(f);
                if f != n && ((covers.0 && holds.0) || (covers.1 && holds.1)) {
                    out.push(f);
                }
            }
        }
        out
    }

    /// Does a test reach `seed` through names alone, with no guessed edge on the way?
    fn test_names(&self, seed: &str) -> bool {
        let mut seen: BTreeSet<&str> = BTreeSet::from([seed]);
        let mut queue: Vec<&str> = vec![seed];
        while let Some(n) = queue.pop() {
            if self.graph.get(n).is_some_and(|e| e.ex.is_test) {
                return true;
            }
            for imp in self.naming_importers(n) {
                if seen.insert(imp) {
                    queue.push(imp);
                }
            }
        }
        false
    }

    /// Does a test that no recording rules out name `seed`, directly or through other files (a guessed edge is not a
    /// name)? That is what makes a change no declaration of it can carry still a traced one.
    fn names_unrecorded_test(&self, seed: &str) -> bool {
        let mut seen: BTreeSet<&str> = BTreeSet::from([seed]);
        let mut queue: Vec<&str> = vec![seed];
        while let Some(n) = queue.pop() {
            if n != seed && self.graph.get(n).is_some_and(|e| e.ex.is_test) && self.valid_rec(n).is_none() {
                return true;
            }
            for imp in self.naming_importers(n) {
                if seen.insert(imp) {
                    queue.push(imp);
                }
            }
        }
        false
    }

    /// Tests that reach `seed` module by module, for a file none reaches by name.
    fn coarse_reach(&self, chosen: &mut Chosen, seed: &str) -> bool {
        let Some(rev) = self.coarse_graph() else { return false };
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut queue: Vec<&str> = vec![seed];
        while let Some(n) = queue.pop() {
            for &imp in rev.get(n).into_iter().flatten() {
                if seen.insert(imp) {
                    queue.push(imp);
                }
            }
        }
        let mut reached = false;
        for t in seen {
            if self.graph.get(t).is_some_and(|e| e.ex.is_test) && self.valid_rec(t).is_none() {
                chosen.add(t, format!("no test names anything in {seed}; its module is imported"), 2, "static");
                chosen.note(t, seed, None);
                reached = true;
            }
        }
        reached
    }

    fn valid_rec(&self, t: &str) -> Option<&'a RecEntry> {
        self.rec
            .and_then(|r| r.get(t))
            .filter(|e| self.graph.get(t).map(|g| g.fp == e.fp).unwrap_or(false) && e.made_with(self.a, &self.cur_tool))
            .filter(|e| !(e.unbuilt && self.broad.get(t) == Some(&true)))
            .filter(|e| e.stop_at == stop_globs(self.ch.cfg, &self.a.name()) && e.by_function == function_globs(self.ch.cfg, &self.a.name()))
    }

    /// The valid recording of `t`, if it saw every file access.
    fn saw_all(&self, t: &str) -> Option<&'a crate::map::Traced> {
        self.valid_rec(t).and_then(|e| e.traced.as_ref())
    }

    /// Without a map, a declaration removed or renamed since `base` has no edge left from its users. Read the old
    /// version of each changed file and link whoever still names what only it declared. Only for adapters that
    /// resolve by name.
    fn keep_users_of_removed_names(&mut self, base: &str) {
        if !self.a.resolves_by_name() {
            return;
        }
        let mut old = Index::default();
        for c in self.ch.all_changed.iter().filter(|c| self.a.owns(c)) {
            let Some((path, now)) = self.graph.get_key_value(c) else { continue };
            let Some(src) = git_show(&self.ch.scan.root, base, path) else { continue };
            old.files.insert(path.clone());
            for sym in self.a.extract(path, &src).provides {
                if !now.ex.provides.contains(&sym) {
                    old.provides.entry(sym).or_default().push(path.clone());
                }
            }
        }
        if old.provides.is_empty() {
            return;
        }
        for (from, e) in self.graph {
            // Every spec: `self:` is what reaches an operator or subscript that is never named.
            for spec in &e.ex.imports {
                for target in self.a.resolve(from, spec, &old) {
                    if let Some((to, _)) = self.graph.get_key_value(&target) {
                        self.rev.push(to.as_str(), from.as_str());
                    }
                }
            }
        }
    }

    /// Stage 3: propagate each owned change through the reverse graph. Returns the reason to run
    /// everything when a deleted file turned out to be an orphan.
    fn reach(&self, chosen: &mut Chosen, handled: &mut BTreeSet<String>, observed: &mut BTreeSet<String>, unobserved: &mut BTreeSet<String>) -> Option<String> {
        let (a, graph, tests, rev) = (self.a, self.graph, self.tests, &self.rev);
        let all_changed = self.ch.all_changed;
        let deleted = self.ch.deleted;
        // Seeds: changed files this adapter owns, plus files that read a changed file at build or run
        // time without importing it (`//go:embed`, `include_str!`).
        let mut seeds: Vec<(String, Option<String>)> = all_changed.iter().filter(|c| a.owns(c)).map(|c| (c.clone(), None)).collect();
        for c in all_changed {
            for (f, e) in graph.iter() {
                if e.ex.reads.iter().any(|g| !a.reads_skip(g, c) && glob::matches(g, c)) {
                    seeds.push((f.clone(), Some(c.clone())));
                }
            }
        }
        let stop = stop_globs(self.ch.cfg, &a.name());
        let open = |f: &str| !is_stopped(stop, f) || graph.get(f).is_some_and(|e| e.ex.is_test);
        let mut orphan_deleted: Option<String> = None;
        let by_unit_all = self.reach_by_units(&seeds);
        // Hundreds of files can read one changed file, and each can reach most of the project. The seeds that read the same
        // file follow each other, so what one of them reached is not walked again for the next. A recording is judged
        // for each reader on its own, so with recordings every reader is walked in full.
        let mut done: BTreeSet<&str> = BTreeSet::new();
        let mut done_for: Option<&str> = None;
        for (seed, via) in &seeds {
            if done_for != via.as_deref() {
                done.clear();
                done_for = via.as_deref();
            }
            if let Some(v) = via.as_ref().filter(|_| open(seed) && done.contains(seed.as_str())) {
                chosen.add(seed, format!("reads {v}"), 1, "static");
                chosen.note(seed, v, None);
                continue;
            }
            if via.is_none() {
                handled.insert(seed.clone());
            }
            let mut parent: HashMap<&str, &str> = HashMap::new();
            let mut seen: BTreeSet<&str> = BTreeSet::new();
            let mut queue: VecDeque<&str> = VecDeque::new();
            seen.insert(seed.as_str());
            queue.push_back(seed.as_str());
            // Reached through the graph, whether or not a recording then rules that test out. Decided before the broad
            // tests join: they are reached from every file, so they say nothing about who depends on this one.
            // An adapter that follows declarations replaces the walk over files by one over the declarations the change
            // can reach; the file-level walk still says whether a test names the file at all.
            let by_unit = if via.is_none() { by_unit_all.get(seed.as_str()) } else { None };
            let mut named_by_a_test = false;
            let mut linked_by_file = false;
            if let Some(files) = &by_unit {
                named_by_a_test = self.names_unrecorded_test(seed);
                let (mut file_seen, mut file_queue) = (seen.clone(), queue.clone());
                walk_importers(rev, &open, &BTreeSet::new(), &mut file_queue, &mut file_seen, &mut HashMap::new());
                linked_by_file = file_seen.iter().any(|r| graph.get(*r).is_some_and(|e| e.ex.is_test));
                for (f, from) in files.iter() {
                    if let (Some((f, _)), Some((from, _))) = (graph.get_key_value(f), graph.get_key_value(from)) {
                        if seen.insert(f.as_str()) {
                            parent.insert(f.as_str(), from.as_str());
                        }
                    }
                }
            } else {
                walk_importers(rev, &open, &done, &mut queue, &mut seen, &mut parent);
            }
            let linked = linked_by_file || seen.iter().any(|r| graph.get(*r).is_some_and(|e| e.ex.is_test));
            // A broad test imports every file, so each seed reaches it in one step.
            let built_only = a.runs_only_when_built(seed);
            for (&b, &full) in &self.broad {
                if (full || !built_only) && b != seed.as_str() && !done.contains(b) && seen.insert(b) {
                    parent.insert(b, seed.as_str());
                    queue.push_back(b);
                }
            }
            // A test's own computed import may load a stopped file directly, and the walk does not leave that file.
            if !open(seed) {
                for t in tests {
                    let computed = graph.get(t.as_str()).is_some_and(|e| e.ex.imports.iter().any(|s| s == crate::adapter::ANY_SPEC));
                    if computed && seen.insert(t.as_str()) {
                        parent.insert(t.as_str(), seed.as_str());
                        queue.push_back(t.as_str());
                    }
                }
            }
            if by_unit.is_none() {
                walk_importers(rev, &open, &done, &mut queue, &mut seen, &mut parent);
            }
            // A change no declaration a test uses can see still belongs to a file a test names: nothing to run, but
            // not untraced.
            let mut reached_test = named_by_a_test;
            let mut ruled_out = false;
            for &r in &seen {
                if !graph.get(r).map(|e| e.ex.is_test).unwrap_or(false) {
                    continue;
                }
                // Every access of this test was seen, so nothing but the recording counts (see `by_accesses`).
                if (r != seed.as_str() || via.is_some()) && self.saw_all(r).is_some() {
                    ruled_out = true;
                    continue;
                }
                // A recording rules out a broad test only if it checked what ran for code that starts processes:
                // what child processes run is never measured.
                if r != seed.as_str() && (!self.broad.contains_key(r) || self.valid_rec(r).is_some_and(|e| e.checked_for(self.a))) {
                    if let Some(e) = self.valid_rec(r) {
                        // Measured execution replaces the static guess for this test (see below). A changed data
                        // file is not code, so it never shows up in the recording: if the test ran the file that
                        // reads it, that is the only evidence there is and the test is selected.
                        // A file that never ran there read no file that was measured function by function.
                        let never_read = |v: &String| e.exec.contains_key(v) && e.unrun.contains(seed);
                        if via.as_ref().is_none_or(never_read) || !e.files.iter().any(|f| f == seed) {
                            continue;
                        }
                    }
                }
                reached_test = true;
                if r == seed {
                    chosen.add(
                        r,
                        match via {
                            Some(v) => format!("reads {v}"),
                            None => "test changed".to_string(),
                        },
                        1,
                        "static",
                    );
                    chosen.note(r, via.as_deref().unwrap_or(seed), None);
                } else {
                    let mut chain = vec![r];
                    let mut cur = r;
                    while let Some(&p) = parent.get(cur) {
                        chain.push(p);
                        cur = p;
                    }
                    let mut hops: Vec<&str> = chain.iter().rev().cloned().collect();
                    // A file that reads a changed one is only the middle of the chain.
                    if let Some(v) = via {
                        hops.insert(0, v.as_str());
                    }
                    chosen.add(r, hops.join(" -> "), 2, "static");
                    chosen.note(r, via.as_deref().unwrap_or(seed), None);
                }
            }
            // The module fallback: for a file no test names. A guessed edge (a runtime lookup) is not a name.
            if via.is_none() && !self.rec_hit.contains(seed.as_str()) && !tests.contains(&seed) && self.coarse_graph().is_some() && !self.test_names(seed) {
                // It traces the change only when nothing else linked it: a file whose linked tests were all ruled
                // out by recordings stays unobserved, so strict mode still runs everything.
                let reached = self.coarse_reach(chosen, seed);
                reached_test |= reached && !linked;
            }
            if via.is_none() {
                if reached_test || self.rec_hit.contains(seed.as_str()) {
                    observed.insert(seed.clone());
                } else if !deleted.contains(seed) {
                    unobserved.insert(seed.clone());
                }
            } else if let Some(v) = via {
                // A reader glob matching the change only handles it when the reader reaches a test. Otherwise the
                // change stays untraced and is reported as unobserved, so strict runs the full suite.
                if reached_test {
                    handled.insert(v.clone());
                }
            }
            // A deleted file nothing is known to depend on can still break the build (a bench or
            // example target the manifest declares, a file pulled in by a macro): run everything.
            // Acknowledged deletions (`unobserved_exclude`) are exempt: not test input by fiat.
            // A stopped file is not an orphan because its importers were not followed: `[map]` covers it, or it is unobserved.
            let only_stopped = || {
                let (mut all, mut q) = (BTreeSet::from([seed.as_str()]), VecDeque::from([seed.as_str()]));
                walk_importers(rev, &|_| true, &BTreeSet::new(), &mut q, &mut all, &mut HashMap::new());
                !open(seed) && all.iter().any(|f| graph.get(*f).is_some_and(|e| e.ex.is_test))
            };
            if via.is_none()
                && !reached_test
                && !ruled_out
                && deleted.contains(seed)
                && !tests.contains(&seed)
                && !self.ch.cfg.unobserved_exclude.iter().any(|g| glob::matches(g, seed))
                && !only_stopped()
            {
                orphan_deleted.get_or_insert_with(|| format!("{seed} was deleted and no test is known to depend on it"));
            }
            // Scope files (conftest.py etc.) affect everything beneath their directory, whether
            // they changed themselves or something they import did.
            let mut scoped = false;
            for &r in &seen {
                if let Some(dir) = a.scope_dir(r) {
                    // A recording only knows the files that existed when it was made: a scope file added or
                    // removed since changes what every test below it loads, so it cannot narrow them.
                    let appeared_or_gone = deleted.iter().any(|d| d == r) || self.ch.recorded.is_some_and(|m| !m.snap.contains_key(r));
                    for t in tests {
                        // A valid recording already includes everything a conftest-style file ran for this
                        // test, so the measured set decides (see 3b). A scope file the recording never listed
                        // (added since, or never executed for this test) cannot be ruled out by it: it applies
                        // as if unrecorded, which runs more tests, never fewer.
                        if under_root(&dir, t) && (appeared_or_gone || self.valid_rec(t).is_none_or(|e| !e.files.iter().any(|f| f == r))) {
                            chosen.add(t, if r == seed.as_str() { format!("{seed} changed (applies to {dir}/)") } else { format!("{r} imports a changed file (applies to {dir}/)") }, 1, "static");
                            scoped = true;
                        }
                    }
                }
            }
            // A change that selected a test this way reached it, though no test imports the scope file. A file only
            // read by the seed is left as it was: `handled` above decides that one.
            if scoped && via.is_none() {
                observed.insert(seed.clone());
            }
            // A file only run from build output reaches fewer broad tests than the next reader may.
            if via.is_some() && self.rec.is_none() && !built_only {
                done.extend(seen);
            }
        }
        orphan_deleted
    }

    /// For adapters that follow declarations: what each changed file reaches (see `Adapter::reach_units`).
    fn reach_by_units(&self, seeds: &[(String, Option<String>)]) -> BTreeMap<String, Vec<(String, String)>> {
        let (a, graph) = (self.a, self.graph);
        if !a.resolves_by_name() {
            return BTreeMap::new();
        }
        let old_cache = self.ch.old_map.and_then(|m| m.cache.get(&a.name()));
        let mut olds: Vec<(&str, Option<CacheEntry>)> = Vec::new();
        for (seed, via) in seeds {
            if via.is_some() || self.ch.deleted.contains(seed) || !graph.contains_key(seed) {
                continue;
            }
            let old = match (old_cache, self.base) {
                (Some(c), _) => c.get(seed).cloned(),
                // Against a git revision the old declarations come from the file as it was there.
                (None, Some(base)) => git_show(&self.ch.scan.root, base, seed).map(|src| CacheEntry { fp: String::new(), ex: a.extract(seed, &src), edges: Vec::new(), units: a.units(seed, &src) }),
                (None, None) => None,
            };
            olds.push((seed.as_str(), old));
        }
        let wanted: Vec<(&str, Option<&CacheEntry>)> = olds.iter().map(|(s, o)| (*s, o.as_ref())).collect();
        if wanted.is_empty() {
            return BTreeMap::new();
        }
        a.reach_units(&wanted, graph)
    }

    /// Stage 3b. Recorded tier: tests that actually executed a changed file, narrowed to the
    /// changed functions/statements when line-level data is available.
    fn narrow_by_recording(&self, chosen: &mut Chosen) {
        let Some(r) = self.rec else { return };
        let a = self.a;
        let graph = self.graph;
        let rev = &self.rev;
        let types_matter = a.types_matter(&self.ch.scan.sources);
        let old_cache = self.ch.recorded.and_then(|m| m.cache.get(&a.name()));
        let apart = a.checks_types_apart(&self.ch.scan.sources);
        for (t, e) in r {
            if self.valid_rec(t).is_none_or(|e| e.traced.is_some()) {
                continue;
            }
            // What only the type check can notice is left to `type_checks`: this test counts for the code it ran.
            let apart = apart && a.type_checks(t).is_some();
            let types_matter = types_matter && !apart;
            let ran = |f: &str| e.files.iter().any(|x| x == f) && !(apart && e.checked.iter().any(|x| x == f));
            for f in self.ch.all_changed.iter().filter(|c| ran(c)) {
                let new_units = graph.get(f.as_str()).and_then(|g| g.units.as_ref());
                let old_units = old_cache.and_then(|c| c.get(f.as_str())).and_then(|c| c.units.as_ref());
                let mut unit_key = String::new();
                let reason = match (new_units, old_units, e.exec.get(f)) {
                    // The recording knows that this file was used, not which of its functions ran.
                    _ if e.whole.contains(f) => Some(format!("executes {f} (recorded)")),
                    (Some(n), Some(o), Some(exec)) => {
                        let mut importers: Vec<&str> = rev.all(f).into_iter().filter(|g| ran(g)).collect();
                        let built_only = a.runs_only_when_built(f);
                        importers.extend(self.broad.iter().filter(|(_, full)| **full || !built_only).map(|(g, _)| *g).filter(|g| *g != f.as_str() && ran(g)));
                        unit_decision(f, o, n, exec, e, &importers, old_cache, types_matter).map(|(r, k)| {
                            unit_key = k;
                            r
                        })
                    }
                    // Line-level data exists for other files but not this one: still run unit_decision with no
                    // executed units, so name-based propagation (e.g. folded constants) can select tests, while a
                    // changed function that never ran is not selected. A recording with no line data at all keeps
                    // the conservative file-level fallback.
                    // Exec data exists for other files but not this one. A changed function that never ran is not selected.
                    // A changed statement or class header keeps the conservative file-level fallback (e.g. folded
                    // constants), so tests are not dropped. A recording with no exec data at all (widened for a test
                    // that starts processes, whose children coverage cannot see) says nothing about which functions
                    // ran: it falls through to the file-level arm below.
                    (Some(n), Some(o), None) if !e.exec.is_empty() => {
                        let runs_on_import = |k: UnitKind| k != UnitKind::Func && (k != UnitKind::Type || types_matter);
                        let changed_stmt = n.iter().any(|nu| {
                            let old_same = o.iter().find(|ou| ou.key == nu.key);
                            let changed = match old_same {
                                Some(ou) => ou.hash != nu.hash,
                                None => true,
                            };
                            changed && runs_on_import(nu.kind)
                        }) || o.iter().any(|ou| !n.iter().any(|nu| nu.key == ou.key) && runs_on_import(ou.kind));
                        if changed_stmt {
                            Some(format!("executes {f} (recorded)"))
                        } else {
                            let mut importers: Vec<&str> = rev.all(f).into_iter().filter(|g| ran(g)).collect();
                            let built_only = a.runs_only_when_built(f);
                            importers.extend(self.broad.iter().filter(|(_, full)| **full || !built_only).map(|(g, _)| *g).filter(|g| *g != f.as_str() && ran(g)));
                            unit_decision(f, o, n, &[], e, &importers, old_cache, types_matter).map(|(r, k)| {
                                unit_key = k;
                                r
                            })
                        }
                    }
                    // No line-level data or no parse: the whole file counts.
                    _ => Some(format!("executes {f} (recorded)")),
                };
                if let Some(reason) = reason {
                    chosen.add(t, reason, 2, "recorded");
                    chosen.note(t, f, Some(&unit_key).filter(|k| !k.is_empty()).map(|k| k.as_str()));
                    break;
                }
            }
        }
    }

    /// Stage 3b for recordings that saw every file access: a test is selected by what it opened or checked, by what it
    /// looked for and would find now, and by what came or went in a folder it listed. `retouched` files differ in
    /// comments only, which such a test may read. Returns the changes that selected a test.
    fn by_accesses(&self, chosen: &mut Chosen, retouched: &[String]) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let (Some(map), deleted) = self.ch.unmoved else { return seen };
        let Some(recordings) = map.rec.get(&self.a.name()) else { return seen };
        // With `--base`, the recording may be from a work tree that had other content than the base.
        let now = &self.ch.scan.snap;
        let listed: HashSet<&String> = self.ch.all_changed.iter().chain(deleted).collect();
        let drift: Vec<&String> = map.snap.keys().chain(now.keys().filter(|f| !map.snap.contains_key(*f))).filter(|f| !listed.contains(f) && !map.has_state(f, now.get(*f))).collect();
        let gone: BTreeSet<&String> = deleted.iter().chain(drift.iter().copied().filter(|f| !now.contains_key(*f))).collect();
        for t in self.tests.iter().filter(|t| self.saw_all(t).is_some()) {
            // A test that was renamed itself is a changed one.
            let Some((e, traced)) = recordings.get(*t).and_then(|e| Some((e, e.traced.as_ref()?))) else { continue };
            if let Some(link) = traced.turned_link(&self.ch.scan.root) {
                chosen.add(t, format!("uses the link {link}, which led elsewhere (recorded)"), 2, "recorded");
                seen.extend(self.ch.all_changed.iter().chain(deleted).filter(|c| crate::adapter::under_root(link, c)).cloned());
            }
            let used: HashSet<&String> = e.files.iter().collect();
            for c in self.ch.all_changed.iter().chain(deleted).chain(retouched).chain(drift.iter().copied()) {
                let (is_gone, is_new) = (gone.contains(c), !map.snap.contains_key(c));
                let why = if used.contains(c) {
                    Some(format!("opens {c} (recorded)"))
                } else if let Some(why) = &traced.every {
                    Some(format!("{why} (recorded)"))
                } else if is_gone {
                    traced.notices(c, false, &self.ch.scan.snap)
                } else if is_new {
                    traced.notices(c, true, &map.snap)
                } else {
                    None
                };
                if let Some(why) = why {
                    chosen.add(t, why, 2, "recorded");
                    chosen.note(t, c, None);
                    seen.insert(c.clone());
                }
            }
        }
        seen
    }

    /// Stage 8a. A fingerprint leaves out comments and layout, which cannot matter to code that runs. A test that hands
    /// the files to another program can still notice them: a bundler warns about a misplaced `@__PURE__`, a linter
    /// reads its own directives. `retouched` files changed in nothing else; returns a file for each test selected.
    fn whole_text(&self, chosen: &mut Chosen, retouched: &[String]) -> BTreeSet<String> {
        let (a, graph) = (self.a, self.graph);
        let mut seen = BTreeSet::new();
        let files: Vec<&String> = retouched.iter().filter(|f| graph.contains_key(*f)).collect();
        if files.is_empty() {
            return seen;
        }
        for t in self.tests {
            let marked = |spec: &str| graph[*t].edges.iter().any(|e| e == spec);
            let every = marked(crate::adapter::ANY_SPEC);
            let unbuilt = marked(crate::adapter::ANY_UNBUILT_SPEC) && !every;
            let rec = self.valid_rec(t);
            // What the test ran says more than what it could reach, if the recording kept it.
            let hands_over = rec.and_then(|e| e.every_file).unwrap_or(every || unbuilt);
            if !hands_over {
                continue;
            }
            // One file is reason enough: reformatting a project touches thousands.
            if let Some(f) = files.iter().find(|f| rec.map_or(!unbuilt || !a.runs_only_when_built(f), |e| e.files.contains(f))) {
                // Not a recorded reason: a pass from before the edit must not be reused.
                chosen.add(t, format!("starts other processes or bundles code, which can read the comments of {f}"), 2, "rule");
                chosen.note(t, f, None);
                seen.insert((*f).clone());
            }
        }
        seen
    }

    /// Stage 8b, after everything that picks tests. A type check covers its whole project whichever test starts it:
    /// for each one that reads a changed file, make sure a test that starts it runs. Tests selected already are
    /// preferred; otherwise the recorded one that uses the fewest files.
    fn type_checks(&self, chosen: &mut Chosen) {
        let (Some(r), a) = (self.rec, self.a) else { return };
        if !a.checks_types_apart(&self.ch.scan.sources) {
            return;
        }
        // check -> the changed file and the test that would start it
        let mut needed: BTreeMap<String, (&String, &RecEntry, &String)> = BTreeMap::new();
        for (t, e) in r.iter().filter(|(t, _)| self.valid_rec(t).is_some()) {
            let Some(f) = self.ch.all_changed.iter().find(|c| e.files.contains(c)) else { continue };
            for check in a.type_checks(t).into_iter().flatten() {
                let best = needed.entry(check).or_insert((t, e, f));
                if e.files.len() < best.1.files.len() {
                    *best = (t, e, f);
                }
            }
        }
        for (check, (candidate, _, changed)) in needed {
            let starts = |t: &&String| a.type_checks(t).is_some_and(|c| c.contains(&check));
            let t = chosen.picked.keys().find(starts).unwrap_or(candidate).clone();
            // Not a recorded reason: its own recording does not say what the check read, so a pass is not reused.
            chosen.add(&t, format!("type-checks {check}, where {changed} changed"), 2, "rule");
            chosen.note(&t, changed, None);
        }
    }

    /// Stage 4. New tests (not seen when the map was recorded) always run.
    fn new_tests(&self, chosen: &mut Chosen) {
        if let Some(old_cache) = self.ch.old_map.and_then(|m| m.cache.get(&self.a.name())) {
            for t in self.tests {
                if !old_cache.contains_key(*t) {
                    chosen.add(t, "new test".to_string(), 1, "rule");
                }
            }
        }
    }

    /// Stage 5. User-declared path mappings (E2E suites with no import link to app code).
    fn user_mappings(&self, chosen: &mut Chosen, handled: &mut BTreeSet<String>, observed: &mut BTreeSet<String>) {
        for c in self.ch.all_changed {
            for (pat, targets) in &self.ch.cfg.map {
                if glob::matches(pat, c) {
                    for t in self.tests {
                        if targets.iter().any(|g| glob::matches(g, t)) {
                            chosen.add(t, format!("mapped from {c} via [{pat}]"), 2, "rule");
                            chosen.note(t, c, None);
                            // Only a rule that selected a test handles the change: a typo in the target
                            // globs must not make a file look traced.
                            handled.insert(c.clone());
                            // A mapped change that selects a test is reached: it is not unobserved.
                            observed.insert(c.clone());
                        }
                    }
                }
            }
        }
    }

    /// Why test `t`, with source `s` and the glob patterns in it, is linked to the changed file
    /// `c` by a source mention: the file name or repo-relative path, a directory that contains it,
    /// or a glob that matches it. `None` means no link. The flag is false for a maybe, which runs
    /// the test without counting the file as traced: a name inside a longer one, a glob with no
    /// directory, or one that matches only if its `*` crosses directories.
    fn specific_link(s: &str, globs: &[String], c: &str) -> Option<(String, bool)> {
        let base = c.rsplit('/').next().unwrap_or(c);
        let mut maybe = None;
        // The file name (the original basename fallback), which the repo-relative path ends in.
        if s.contains(base) {
            let link = (format!("mentions {base}"), stands_alone(s, base));
            if link.1 {
                return Some(link);
            }
            maybe = Some(link);
        }
        // A directory that contains the file: the source names that directory with a trailing slash.
        for d in dir_prefixes(c) {
            if let Some(sure) = dir_mention(s, &d) {
                let link = (format!("mentions {d}/"), sure);
                if sure {
                    return Some(link);
                }
                maybe.get_or_insert(link);
            }
        }
        // A glob in the test's source that matches the file.
        for g in globs {
            let patterns = [g.as_str(), anchored_glob(g)];
            // Only a pattern that says where the files are, and matches there as written, is sure:
            // the anchored form drops a prefix such as `{root}/` that may lead elsewhere.
            if g.contains('/') && glob::matches_segments(g, c) {
                return Some((format!("matches {g}"), true));
            }
            if maybe.is_none() && patterns.iter().any(|p| glob::matches(p, c) || glob::matches_segments(p, c)) {
                maybe = Some((format!("matches {g}"), false));
            }
        }
        maybe
    }

    /// Changed files that are data to every adapter: nobody owns them, or only adapters that say
    /// they are also shared data (`.sql`).
    fn data_changes(&self) -> impl Iterator<Item = &'a String> + '_ {
        let (a, adapters) = (self.a, self.ch.adapters);
        self.ch.all_changed.iter().filter(move |c| !a.owns(c) && adapters.iter().all(|x| !x.owns(c) || x.shares_data(c)))
    }

    /// Stage 6. Non-code files (fixtures, snapshots, data): tests whose source mentions the file
    /// name, its path, a directory that contains it or a glob that matches it. This runs whatever
    /// else handled the file: one adapter's link must not hide another's.
    fn non_code_files(&self, chosen: &mut Chosen, mentioned: &mut BTreeSet<String>) {
        let data: Vec<&String> = self.data_changes().collect();
        if data.is_empty() {
            return;
        }
        // Each source is scanned for globs once, however many files changed.
        let sources: Vec<(&String, &str, Vec<String>)> = self.tests.iter().filter_map(|t| self.ch.scan.sources.get(*t).map(|s| (*t, s.as_str(), glob_patterns_in(s)))).collect();
        for c in data {
            let base = c.rsplit('/').next().unwrap_or(c);
            if let Some(owner) = snapshot_owner(c) {
                if self.tests.iter().any(|t| **t == owner) {
                    chosen.add(&owner, format!("snapshot {base} changed"), 2, "rule");
                    chosen.note(&owner, c, None);
                    mentioned.insert(c.clone());
                }
            }
            // Specific links: the test source names the file, its path, a containing directory,
            // or a glob that matches the file.
            for (t, s, globs) in sources.iter().filter(|(t, _, _)| self.saw_all(t).is_none()) {
                if let Some((reason, sure)) = Self::specific_link(s, globs, c) {
                    chosen.add(t, reason, 2, "rule");
                    chosen.note(t, c, None);
                    // A maybe runs the test without counting the file as traced.
                    if sure {
                        mentioned.insert(c.clone());
                    }
                }
            }
        }
    }

    /// For an end-to-end adapter: may a test that was not selected use the changed file `c`, although another one
    /// reaches it? A spec opens the running app, and no import says which of its files it uses.
    fn e2e_gap(&self, chosen: &Chosen, c: &str) -> bool {
        let is_test = |f: &str| self.graph.get(f).is_some_and(|e| e.ex.is_test);
        // A test of any project (a unit test beside the code) is no part of the app.
        let any_test = self.ch.scan.graphs.iter().any(|g| g.get(c).is_some_and(|e| e.ex.is_test));
        let mut skipped = self.tests.iter().filter(|t| !chosen.picked.contains_key(t.as_str())).peekable();
        if skipped.peek().is_none() || any_test || self.in_test_dir(c) || self.is_mapped(c) {
            return false;
        }
        // A valid recording says what a spec used, so it settles that spec.
        if self.a.opens_running_app() && skipped.any(|t| self.valid_rec(t).is_none_or(|e| e.partial)) {
            return true;
        }
        // A test that depends on every file (it starts processes, say) is no evidence about this one.
        let stop = stop_globs(self.ch.cfg, &self.a.name());
        let (mut seen, mut queue) = (BTreeSet::from([c]), VecDeque::from([c]));
        walk_importers(&self.rev, &|f| !is_stopped(stop, f) || is_test(f), &BTreeSet::new(), &mut queue, &mut seen, &mut HashMap::new());
        !self.rec_hit.contains(c) && !seen.iter().any(|f| is_test(f) && self.valid_rec(f).is_none())
    }

    /// Is `c` below a test folder (`tests`, `e2e`, `web-e2e`, ...) that holds tests of this adapter? The app does not
    /// serve such a file, so only its importers use it. Judged by name: specs also sit beside app code.
    fn in_test_dir(&self, c: &str) -> bool {
        dir_prefixes(c).iter().any(|d| {
            let name = d.rsplit('/').next().unwrap_or(d).to_ascii_lowercase();
            let named = matches!(name.as_str(), "test" | "__tests__" | "spec" | "cypress" | "playwright" | "detox") || ["tests", "e2e", "specs"].iter().any(|s| name.ends_with(s));
            named && self.tests.iter().any(|t| under_root(d, t))
        })
    }

    /// Does a `[map]` rule link `c` to a test of this adapter?
    fn is_mapped(&self, c: &str) -> bool {
        self.ch.cfg.map.iter().any(|(pat, targets)| glob::matches(pat, c) && self.tests.iter().any(|t| targets.iter().any(|g| glob::matches(g, t))))
    }

    /// Stage 6b. Directory ownership: tests that live in a directory containing the file. A
    /// fallback, so it runs after every adapter and only for files nothing handled or mentioned.
    /// It is a guess, so not for files the config says are not test input (`unobserved_exclude`).
    /// Returns the files it linked.
    fn directory_fallback(&self, chosen: &mut Chosen, linked: &BTreeSet<String>) -> Vec<String> {
        let mut found = Vec::new();
        if self.a.runs_for_any_file() {
            return found;
        }
        let excluded = |c: &str| self.ch.cfg.unobserved_exclude.iter().any(|g| glob::matches(g, c));
        for c in self.data_changes().filter(|c| !linked.contains(*c) && !excluded(c)) {
            for t in self.tests.iter().filter(|t| self.saw_all(t).is_none()) {
                if let Some(dir) = shared_dir(t, c) {
                    chosen.add(t, format!("in {dir}/"), 2, "rule");
                    chosen.note(t, c, None);
                    found.push(c.clone());
                }
            }
        }
        found
    }
}

pub fn select(scan: &Scan, adapters: &[Box<dyn Adapter>], cfg: &Config, baseline: &Baseline, failed: &[String], recorded: Option<&Map>, tier: Tier) -> Result<Selection> {
    let mut force_full: Option<String> = None;
    // Changes reported under ignored or skipped paths: never traced, so reported as unobserved.
    let mut untraced: Vec<String> = Vec::new();
    let mut too_many_ignored = false;
    let mut ancestors: Vec<String> = Vec::new();
    // Files that differ from the map in comments or layout only. Git counts every edit as a change already.
    let mut retouched: Vec<String> = Vec::new();
    let (changed, deleted, old_map, label): (Vec<String>, Vec<String>, Option<&Map>, String) = match baseline {
        Baseline::Map(m) => {
            let mut changed = Vec::new();
            let mut deleted = Vec::new();
            for (p, fp) in &scan.snap {
                if !m.has_state(p, Some(fp)) {
                    changed.push(p.clone());
                } else if !m.rewritten.contains_key(p) && m.text.get(p).is_some_and(|old| scan.text.get(p).is_some_and(|new| new != old)) {
                    retouched.push(p.clone());
                }
            }
            for p in m.snap.keys() {
                if !scan.snap.contains_key(p) && !m.has_state(p, None) {
                    deleted.push(p.clone());
                }
            }
            // `ignore`d files are fingerprinted apart from the snapshot; any difference is untraced.
            for (p, fp) in &scan.ignored {
                if m.ignored.get(p) != Some(fp) {
                    untraced.push(p.clone());
                }
            }
            untraced.extend(m.ignored.keys().filter(|p| !scan.ignored.contains_key(*p)).cloned());
            if m.ignored_truncated || scan.ignored_truncated {
                too_many_ignored = true;
            }
            (changed, deleted, Some(*m), format!("map {}", short(&m.commit)))
        }
        Baseline::Git { changed, deleted, label, ancestors: above, .. } => {
            ancestors = above.clone();
            let mut known = Vec::new();
            for p in changed {
                if scan.snap.contains_key(p) {
                    known.push(p.clone());
                } else if cfg.ignore.iter().any(|g| glob::matches(g, p)) || under_skipped_dir(&scan.root, p) || cfg.unobserved_exclude.iter().any(|g| glob::matches(g, p)) {
                    // Deliberately outside the graph (`ignore`, `node_modules`, build output) or
                    // acknowledged as not test input (`unobserved_exclude`): not traced, and never
                    // a force-full. Acknowledged paths are filtered out of `unobserved` below;
                    // both stay listed in `changed`.
                    untraced.push(p.clone());
                } else {
                    // A path git reports but we do not track (a submodule bump, a tracked file that
                    // is gitignored, a file that vanished mid-run): we cannot tell what it affects.
                    force_full.get_or_insert_with(|| format!("{p} changed but is not a tracked source file (submodule or ignored path)"));
                }
            }
            (known, deleted.clone(), None, label.clone())
        }
    };
    // Renamed or moved files carry their recorded edges and recordings (see rename.rs).
    let renames = old_map.map(|m| crate::rename::Renames::detect(m, scan, adapters)).unwrap_or_default();
    let adjusted = old_map.and_then(|m| renames.apply(m));
    let (all_deleted, unmoved) = (deleted.clone(), recorded);
    let deleted = old_map.map(|m| renames.without_moved(m, adapters, deleted.clone())).unwrap_or(deleted);
    let recorded = match (recorded, old_map, &adjusted) {
        (Some(r), Some(m), Some(adj)) if std::ptr::eq(r, m) => Some(adj),
        (r, _, _) => r,
    };
    let old_map = adjusted.as_ref().or(old_map);
    let all_changed: Vec<String> = changed.iter().chain(deleted.iter()).cloned().collect();
    let ch = Change { scan, adapters, cfg, all_changed: &all_changed, deleted: &deleted, ancestors: &ancestors, old_map, recorded, unmoved: (unmoved, &all_deleted), tier };

    let merge_base = match baseline {
        Baseline::Git { merge_base, .. } => Some(merge_base.as_str()),
        Baseline::Map(_) => None,
    };

    // `run_full_on_default_branch`: on the default branch every test runs, whatever changed.
    let default_branch_run = cfg.run_full_on_default_branch && on_default_branch(&scan.root);
    let mut out = Vec::new();
    let mut handled: BTreeSet<String> = BTreeSet::new();
    // Changed files that are full-run triggers for a project that runs in full. Kept apart from `handled`, which also
    // turns the directory fallback off for a file: these only stop being reported as unobserved.
    let mut covered: BTreeSet<String> = BTreeSet::new();
    // Changed files a project that runs in full traces (see `Pass::traced`). Kept apart from `observed` for that reason.
    let mut traced_in_full: BTreeSet<String> = BTreeSet::new();
    let mut unobserved: BTreeSet<String> = BTreeSet::new();
    // Changed files some adapter's test does reach: the others tracking them does not make them unobserved.
    let mut observed: BTreeSet<String> = BTreeSet::new();
    // Non-code files some adapter's test names.
    let mut mentioned: BTreeSet<String> = BTreeSet::new();
    // The same for adapters over other projects, which turn nothing off for the tests of those.
    let mut settled: BTreeSet<String> = BTreeSet::new();
    let mut reached_over: BTreeSet<String> = BTreeSet::new();
    // Does it show that a file is tested when the tests of `a` run for it? Not when they run for any file and another
    // project may hold that one, or another adapter reads it.
    let others = |x: &dyn Adapter, root: &str, c: &str| x.holds_projects() && (under_root(x.root(), c) || under_root(root, x.root())) || !x.runs_for_any_file() && x.owns(c);
    let settles = |a: &dyn Adapter, c: &str| !a.runs_for_any_file() || !adapters.iter().any(|x| others(x.as_ref(), a.root(), c));
    let tests_by_adapter: Vec<Vec<&String>> = scan.graphs.iter().map(|g| g.iter().filter(|(_, e)| e.ex.is_test).map(|(p, _)| p).collect()).collect();
    // Adapters that do not run everything, finished once every adapter has had its say.
    let mut pending = Vec::new();

    for (ai, a) in adapters.iter().enumerate() {
        let graph = &scan.graphs[ai];
        let tests = &tests_by_adapter[ai];
        let mut sel = AdapterSelection { adapter: a.name(), full: None, total_tests: tests.len(), selected: Vec::new(), reached: Vec::new() };

        let full = match full_run_reason(&ch, a.as_ref(), graph, &force_full, &mut handled, &mut covered) {
            Some(r) => Some(r),
            None if default_branch_run => {
                handled.extend(all_changed.iter().filter(|c| a.owns(c)).cloned());
                Some(DEFAULT_BRANCH_REASON.to_string())
            }
            None => None,
        };
        if let Some(r) = full {
            if all_changed.iter().any(|c| !handled.contains(c) && !covered.contains(c) && !is_doc_noise(c)) {
                let mut pass = Pass::new(&ch, a.as_ref(), graph, tests);
                if let Some(base) = merge_base {
                    pass.base = Some(base);
                    pass.keep_users_of_removed_names(base);
                }
                traced_in_full.extend(pass.traced().into_iter().filter(|c| settles(a.as_ref(), c)));
            }
            sel.selected = tests.iter().map(|t| SelectedTest::full(t, &r)).collect();
            sel.full = Some(r);
            out.push(sel);
            continue;
        }

        if let Some(r) = a.run_all_reason(tests.len()).filter(|_| all_changed.iter().any(|c| a.owns(c) && !is_doc_noise(c))) {
            // The change is covered by running everything here, so it is not "unobserved".
            handled.extend(all_changed.iter().filter(|c| a.owns(c)).cloned());
            sel.selected = tests.iter().map(|t| SelectedTest::full(t, &r)).collect();
            sel.full = Some(r);
            out.push(sel);
            continue;
        }

        let mut pass = Pass::new(&ch, a.as_ref(), graph, tests);
        if let Some(base) = merge_base {
            pass.base = Some(base);
            pass.keep_users_of_removed_names(base);
        }
        let mut chosen = Chosen { graph, picked: BTreeMap::new(), dropped: BTreeMap::new() };
        let mut local_observed: BTreeSet<String> = BTreeSet::new();
        // What an adapter over other projects traces says nothing about their tests, so they keep the directory fallback.
        let mut own_handled: BTreeSet<String> = BTreeSet::new();
        let orphan_deleted = pass.reach(&mut chosen, &mut own_handled, &mut local_observed, &mut unobserved);
        if a.holds_projects() {
            handled.append(&mut own_handled);
        } else {
            let name = a.name();
            own_handled.extend(renames.from_paths(&name).cloned());
            local_observed.extend(renames.from_paths(&name).cloned());
        }
        pass.narrow_by_recording(&mut chosen);
        local_observed.extend(pass.by_accesses(&mut chosen, &retouched));
        pass.new_tests(&mut chosen);
        pass.user_mappings(&mut chosen, &mut handled, &mut local_observed);
        if a.holds_projects() {
            observed.extend(local_observed.iter().cloned());
        } else {
            // A file that no test here reaches is settled by nothing: it stays unobserved.
            reached_over.extend(local_observed.iter().filter(|c| settles(a.as_ref(), c)).cloned());
            settled.extend(local_observed.union(&own_handled).filter(|c| settles(a.as_ref(), c)).cloned());
        }
        pass.non_code_files(&mut chosen, &mut mentioned);

        if let Some(r) = orphan_deleted {
            sel.selected = tests.iter().map(|t| SelectedTest::full(t, &r)).collect();
            sel.full = Some(r);
            out.push(sel);
            continue;
        }
        pending.push((out.len(), pass, chosen, local_observed, own_handled));
        out.push(sel);
    }

    // A shared data file its owner tracked without reaching any test is not linked yet.
    let untested = |c: &String| !observed.contains(c) && (unobserved.contains(c) || deleted.contains(c)) && adapters.iter().any(|a| a.owns(c));
    let linked: BTreeSet<String> = handled.iter().filter(|c| !untested(c)).chain(&mentioned).cloned().collect();
    // A file some test names is traced, even when its owner (`.sql`) reached no test from it.
    observed.extend(mentioned.iter().cloned());
    let mentioned_all = mentioned.clone();
    handled.append(&mut mentioned);
    let mut e2e_missed: BTreeSet<String> = BTreeSet::new();
    let mut seen_whole: BTreeSet<String> = BTreeSet::new();
    observed.append(&mut reached_over);
    handled.append(&mut settled);
    for (at, pass, mut chosen, mut local_observed, own) in pending {
        let found = if own.is_empty() { pass.directory_fallback(&mut chosen, &linked) } else { pass.directory_fallback(&mut chosen, &linked.union(&own).cloned().collect()) };
        handled.extend(found.iter().cloned());
        local_observed.extend(found.iter().cloned());
        local_observed.extend(mentioned_all.iter().cloned());
        observed.extend(found);
        let a = pass.a;
        // 7. Failed last time.
        for f in failed {
            if pass.graph.contains_key(f) {
                chosen.add(f, "failed last run".to_string(), 0, "rule");
            }
        }
        // 8. Unskippable: `unskippable` globs run whatever changed (no import edge needed).
        for t in pass.tests.iter() {
            if cfg.unskippable.iter().any(|g| glob::matches(g, t)) {
                chosen.add(t, UNSKIPPABLE_REASON.to_string(), 0, "rule");
            }
        }

        let seen = pass.whole_text(&mut chosen, &retouched);
        seen_whole.extend(seen);
        pass.type_checks(&mut chosen);

        // Another adapter's unit test reaching a file says nothing about an end-to-end suite, and neither does one spec
        // about the others: a changed file this adapter owns stays unobserved unless its own tests settle who uses it,
        // so strict mode runs the suite.
        if a.is_e2e() {
            let owned = all_changed.iter().filter(|c| a.owns(c) && !a.borrows(c) && !is_doc_noise(c));
            e2e_missed.extend(owned.filter(|c| !local_observed.contains(*c) || pass.e2e_gap(&chosen, c)).cloned());
        }

        renames.annotate(&a.name(), &mut chosen.picked);
        out[at].reached = local_observed.iter().cloned().collect();
        let mut v: Vec<SelectedTest> = chosen.picked.into_values().collect();
        v.sort_by(|x, y| x.rank.cmp(&y.rank).then(x.test.cmp(&y.test)));
        out[at].selected = v;
    }

    // A project that runs in full skipped the walk above, yet its run covers the files its tests read.
    for ((a, graph), sel) in adapters.iter().zip(&scan.graphs).zip(&mut out) {
        if sel.full.is_some() {
            sel.reached = read_by_tests(a.as_ref(), graph, &all_changed);
        }
    }

    unobserved.retain(|c| !observed.contains(c) && !traced_in_full.contains(c));
    unobserved.extend(e2e_missed.iter().cloned());
    for c in &all_changed {
        if !handled.contains(c) && !covered.contains(c) && !traced_in_full.contains(c) && !is_doc_noise(c) {
            unobserved.insert(c.clone());
        }
    }
    for c in &untraced {
        unobserved.insert(c.clone());
    }
    if too_many_ignored {
        unobserved.insert("(ignored paths too many to track)".to_string());
    }
    // trimtest's own state and VCS metadata are never test input.
    // `meson setup` leaves an empty lock file beside the subprojects.
    unobserved.retain(|c| !c.split('/').any(|p| p == ".trimtest" || p == ".git") && !format!("/{c}").ends_with("/subprojects/.wraplock"));
    // Paths the user acknowledges as not test input (`unobserved_exclude`, e.g. agent skills):
    // never reported as unobserved, so no strict full run and no exit-3 uncertainty. They are
    // still listed in `changed`, and a test reaching one still selects normally.
    unobserved.retain(|c| !cfg.unobserved_exclude.iter().any(|g| glob::matches(g, c)));

    let mut all_changed = all_changed;
    all_changed.extend(untraced);
    // The others reach no test, like any edit of a comment.
    all_changed.extend(seen_whole);

    let unobserved: Vec<String> = unobserved.into_iter().collect();
    let reaches = |c: &String| out.iter().any(|a| a.selected.iter().any(|t| t.files.contains(c)));
    let partly_reached = unobserved.iter().filter(|c| e2e_missed.contains(*c) && reaches(c)).cloned().collect();

    Ok(Selection { baseline: label, changed: all_changed, unobserved, partly_reached, adapters: out })
}

/// Reason on every test a `run_full_on_default_branch` full run selects.
pub const DEFAULT_BRANCH_REASON: &str = "default branch (run_full_on_default_branch)";
/// Reason on a test picked by an `unskippable` glob.
pub const UNSKIPPABLE_REASON: &str = "unskippable";

/// Is the checkout at `root` on the repository's default branch? The default is `origin/HEAD` when git knows it;
/// otherwise `main` or `master`. A detached HEAD (a PR merge ref, for example) is never the default branch.
pub fn on_default_branch(root: &Path) -> bool {
    let git = |args: &[&str]| -> Option<String> {
        let o = Proc::new("git").args(args).current_dir(root).output().ok().filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty())
    };
    let Some(current) = git(&["symbolic-ref", "--short", "-q", "HEAD"]) else {
        return false;
    };
    match git(&["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"]).map(|r| r.strip_prefix("origin/").unwrap_or(&r).to_string()) {
        Some(default) => current == default,
        None => current == "main" || current == "master",
    }
}

fn git_show(root: &Path, rev: &str, rel: &str) -> Option<String> {
    let o = Proc::new("git").args(["show", &format!("{rev}:./{rel}")]).current_dir(root).output().ok().filter(|o| o.status.success())?;
    Some(crate::adapter::normalize_eol(&String::from_utf8_lossy(&o.stdout)).into_owned())
}

fn short(sha: &str) -> String {
    sha.chars().take(10).collect()
}

pub fn git_head(root: &Path) -> String {
    Proc::new("git").args(["rev-parse", "HEAD"]).current_dir(root).output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// Does a changed file apply to an adapter rooted at `root`? Anything inside the project, or a
/// file in one of its ancestor directories (a root lockfile or shared tsconfig).
/// The directory holding the CI folder `changed` is in, if it is in one.
fn ci_scope(changed: &str) -> Option<&str> {
    [".github/", ".gitlab/", ".circleci/", ".buildkite/", ".cargo/"].iter().find_map(|folder| {
        let at = changed.find(folder)?;
        (at == 0 || changed[..at].ends_with('/')).then(|| changed[..at].trim_end_matches('/'))
    })
}

fn trigger_applies(root: &str, changed: &str) -> bool {
    under_root(root, changed) || under_root(crate::adapter::parent(changed), root)
}

/// Is `changed` covered by a full run of `a`? True when the adapter treats it as a full-run trigger, including a bare
/// file name such as `Cargo.toml` in any directory below the root (each workspace member's manifest). A full run of the
/// project runs every one of its tests, so such a change needs no further test.
pub fn full_run_covers(a: &dyn Adapter, changed: &str) -> bool {
    let name = changed.rsplit('/').next().unwrap_or(changed);
    trigger_applies(a.root(), changed) && a.full_run_triggers().iter().any(|g| glob::matches_trigger(g, changed) || (!g.contains('/') && g == name))
}

/// Files changed relative to `base` (merge-base when available), including untracked files.
/// Paths are read NUL-separated so names with spaces, quotes or non-ASCII characters survive.
pub fn git_changes(root: &Path, base: &str) -> Result<Baseline<'static>> {
    let git = |args: &[&str]| -> Result<Vec<u8>> {
        let o = Proc::new("git").args(args).current_dir(root).output()?;
        if !o.status.success() {
            bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
        }
        Ok(o.stdout)
    };
    let text = |b: Vec<u8>| String::from_utf8_lossy(&b).to_string();
    if git(&["rev-parse", "--is-shallow-repository"]).map(|b| text(b).trim() == "true").unwrap_or(false) {
        eprintln!("trimtest: warning: shallow clone; the merge-base with `{base}` may be missing, so the diff can include more files than the branch changed (use fetch-depth: 0)");
    }
    // Paths are repo-relative (the diff is not `--relative`, which would hide a lockfile or CI file above `root`).
    // Changes inside `root` are made root-relative below; changes outside it are sources of nothing here, except
    // the few that can trigger a full run (see `ancestor_anchor`).
    let prefix = text(git(&["rev-parse", "--show-prefix"])?).trim_end_matches('\n').to_string();
    let contains = |rev: &str| git(&["merge-base", "--is-ancestor", rev, base]).is_ok();
    // A CI checkout of `refs/pull/N/merge` (parents: base, PR head) whose PR was merged before the job ran:
    // `base` has both parents, and the merge-base can be the PR head itself, hiding the whole change.
    // Merging `base` into a branch does not match: the branch parent is not in `base`.
    let merged = contains("HEAD^1") && contains("HEAD^2") && !contains("HEAD");
    let from = if merged {
        eprintln!("trimtest: warning: `{base}` already contains both parents of this merge commit (merged since the run started?); comparing with HEAD^1");
        text(git(&["rev-parse", "HEAD^1"])?).trim().to_string()
    } else {
        git(&["merge-base", base, "HEAD"]).map(|b| text(b).trim().to_string()).unwrap_or_else(|_| base.to_string())
    };
    let mut changed = BTreeSet::new();
    let mut deleted = BTreeSet::new();
    let mut ancestors = BTreeSet::new();
    let diff = text(git(&["diff", "--name-status", "-z", "--no-renames", &from])?);
    let mut toks = diff.split('\0').filter(|t| !t.is_empty());
    while let (Some(status), Some(path)) = (toks.next(), toks.next()) {
        match path.strip_prefix(prefix.as_str()) {
            Some(rel) if status.starts_with('D') => {
                deleted.insert(rel.to_string());
            }
            Some(rel) => {
                changed.insert(rel.to_string());
            }
            None => {
                if let Some(anchor) = ancestor_anchor(&prefix, path) {
                    ancestors.insert(anchor);
                } else {
                    // Any other outside file, relative to the project (`../shared/lib/x.dart`): only a directory an
                    // adapter names in `external_roots` (a path dependency) makes it matter.
                    ancestors.insert(relative_from(&prefix, path));
                }
            }
        }
    }
    for p in text(git(&["ls-files", "-z", "--others", "--exclude-standard"])?).split('\0').filter(|t| !t.is_empty()) {
        changed.insert(p.to_string());
    }
    // Nothing differs and HEAD is behind `base`: a new branch, or a checkout of a PR head that has been merged.
    // History cannot tell the two apart, so say why the selection is empty.
    let rev = |r: &str| git(&["rev-parse", &format!("{r}^{{commit}}")]).ok();
    if changed.iter().all(|c| c.starts_with(".trimtest/")) && deleted.is_empty() && contains("HEAD") && rev("HEAD") != rev(base) {
        eprintln!("trimtest: warning: `{base}` already contains HEAD, so there is nothing to compare; in a pull request job pass the base commit the run started from");
    }
    Ok(Baseline::Git {
        changed: changed.into_iter().collect(),
        deleted: deleted.into_iter().collect(),
        ancestors: ancestors.into_iter().collect(),
        label: format!("git {}", short(&from)),
        merge_base: from,
    })
}

/// `path` (repo-relative) as seen from the directory `prefix` (repo-relative, trailing slash): `../shared/x`.
fn relative_from(prefix: &str, path: &str) -> String {
    let dirs: Vec<&str> = prefix.split('/').filter(|d| !d.is_empty()).collect();
    let parts: Vec<&str> = path.split('/').collect();
    let common = dirs.iter().zip(&parts).take_while(|(a, b)| a == b).count();
    let mut out = "../".repeat(dirs.len() - common);
    out.push_str(&parts[common..].join("/"));
    out
}

/// A changed file outside the project at `prefix` (its directory, with a trailing slash; empty at the repo top)
/// that governs it, as a path relative to the file's anchor directory: a CI folder whose parent holds the project
/// (`.github/workflows/ci.yml`), or a file in a directory that holds it (`Cargo.lock`). `None` for the rest: a
/// sibling's file, or a README beside the project's parent. Over-matching a trigger name only widens the run.
fn ancestor_anchor(prefix: &str, path: &str) -> Option<String> {
    if let Some(dir) = ci_scope(path) {
        let governs = dir.is_empty() || prefix.starts_with(&format!("{dir}/"));
        return governs.then(|| path[dir.len()..].trim_start_matches('/').to_string());
    }
    let dir = parent_dir(path).unwrap_or_default();
    let governs = dir.is_empty() || prefix.starts_with(&format!("{dir}/"));
    governs.then(|| path.rsplit('/').next().unwrap_or(path).to_string())
}

/// Selection that runs every test (no baseline available, or user asked for `--full`).
pub fn full_selection(scan: &Scan, adapters: &[Box<dyn Adapter>], reason: &str) -> Selection {
    let out = adapters
        .iter()
        .zip(&scan.graphs)
        .map(|(a, g)| {
            let selected: Vec<SelectedTest> = g.iter().filter(|(_, e)| e.ex.is_test).map(|(p, _)| SelectedTest::full(p, reason)).collect();
            AdapterSelection { adapter: a.name(), full: Some(reason.to_string()), total_tests: selected.len(), selected, reached: Vec::new() }
        })
        .collect();
    Selection { baseline: "none".into(), changed: vec![], unobserved: vec![], partly_reached: vec![], adapters: out }
}

/// A type check reads code that never runs. Can it notice, in another file or in code that did not change, that unit `k`
/// (binding `names`, which only this file can read) was added or removed? Not when only functions that changed too
/// mention a name, in a body whose return type is written out: then nothing of it shows in their types. Such a
/// function is judged by its own change.
fn unseen_by_type_check(k: &str, names: &BTreeSet<&str>, old: &[Unit], new: &[Unit]) -> bool {
    let mentions = |v: &Unit| v.refs.iter().any(|r| names.contains(r.as_str()));
    let shows = |v: &Unit| !v.refs.iter().any(|r| r == "->") || v.refs.iter().any(|r| r.strip_prefix("->").is_some_and(|r| names.contains(r)));
    let one_side = |has: &[Unit], without: &[Unit]| {
        // Something must use it: `noUnusedLocals` reports a name that nothing does.
        let users: Vec<&Unit> = has.iter().filter(|v| v.key != k && mentions(v)).collect();
        !without.iter().any(|v| v.key == k || mentions(v)) && !users.is_empty() && users.iter().all(|v| v.kind == UnitKind::Func && !shows(v))
    };
    one_side(new, old) || one_side(old, new)
}

/// Function-level decision for one test and one changed file it executed.
/// `exec` = function keys the test ran in `file` (from the recording, i.e. the old version).
#[allow(clippy::too_many_arguments)]
fn unit_decision(
    file: &str,
    old: &[Unit],
    new: &[Unit],
    exec: &[String],
    rec: &RecEntry,
    importers: &[&str],
    old_cache: Option<&BTreeMap<String, CacheEntry>>,
    types_matter: bool,
) -> Option<(String, String)> {
    let om: HashMap<&str, &Unit> = old.iter().map(|u| (u.key.as_str(), u)).collect();
    let nm: HashMap<&str, &Unit> = new.iter().map(|u| (u.key.as_str(), u)).collect();
    let keys: BTreeSet<&str> = om.keys().chain(nm.keys()).copied().collect();
    for k in keys {
        let (o, n) = (om.get(k), nm.get(k));
        if let (Some(o), Some(n)) = (o, n) {
            if o.hash == n.hash {
                continue;
            }
        }
        let u = o.or(n).copied().unwrap();
        match u.kind {
            UnitKind::Func => {
                // A function that is new in this version cannot have run before.
                if o.is_some() && exec.iter().any(|x| x == k) {
                    return Some((format!("executes {file}::{k} (function-level)"), k.to_string()));
                }
                // ...but a new method can still take over a call the test made: an override of a method the
                // test ran (here or in another file) redirects dynamic dispatch.
                if o.is_none() {
                    let method = |key: &str| key.rsplit_once('.').map(|(_, m)| m.to_string());
                    if let Some(m) = method(k) {
                        if rec.exec.values().flatten().any(|x| x != k && method(x).as_deref() == Some(m.as_str())) {
                            return Some((format!("{file}::{k} is new and a method named {m} ran (possible override)"), k.to_string()));
                        }
                    }
                }
            }
            UnitKind::Type if !types_matter => {}
            UnitKind::Class | UnitKind::Stmt | UnitKind::Type => {
                let names: BTreeSet<&str> = o.iter().chain(n.iter()).flat_map(|u| u.names.iter().map(String::as_str)).collect();
                if names.is_empty() {
                    return Some((format!("module-level code in {file} changed ({k})"), k.to_string()));
                }
                if u.kind == UnitKind::Class {
                    let prefix = format!("{}.", k.trim_start_matches("class:"));
                    if exec.iter().any(|x| x.starts_with(&prefix)) {
                        return Some((format!("executes a method of {} (class header changed)", k.trim_start_matches("class:")), k.to_string()));
                    }
                }
                // `export *` passes on names we cannot see, but never one the file keeps to itself.
                let hidden = o.iter().chain(n.iter()).all(|u| u.private) && (!types_matter || unseen_by_type_check(k, &names, old, new));
                // Name-based propagation: executed code (here and in importers) that mentions a
                // changed name. Statements and class headers run on import, so they always count.
                let mentions = |units: &[Unit], ran: Option<&Vec<String>>, skip_key: Option<&str>| -> Option<String> {
                    for v in units {
                        if Some(v.key.as_str()) == skip_key {
                            continue;
                        }
                        if v.kind == UnitKind::Func && ran.map(|r| !r.contains(&v.key)).unwrap_or(false) {
                            continue;
                        }
                        if !hidden && v.refs.iter().any(|r| r == "*") {
                            return Some("*".to_string());
                        }
                        if let Some(nm) = names.iter().find(|nm| v.refs.iter().any(|r| r == **nm)) {
                            return Some(nm.to_string());
                        }
                    }
                    None
                };
                if let Some(name) = mentions(old, Some(&exec.to_vec()), Some(k)) {
                    return Some((format!("reads {name} from {file} ({k} changed)"), k.to_string()));
                }
                for g in importers {
                    let Some(gu) = old_cache.and_then(|c| c.get(*g)).and_then(|c| c.units.as_ref()) else {
                        return Some((format!("imports {file}, whose {k} changed (no unit data for {g})"), k.to_string()));
                    };
                    if let Some(name) = mentions(gu, rec.exec.get(*g), None) {
                        return Some((format!("{g} reads {name} from {file} ({k} changed)"), k.to_string()));
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod any_source_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::UnitKind;
    use crate::mock::Mock;
    use crate::{Command, Extracted};

    fn mentions_dir(s: &str, d: &str) -> bool {
        dir_mention(s, d).is_some()
    }

    fn func(key: &str, hash: &str) -> Unit {
        Unit { key: key.into(), kind: UnitKind::Func, hash: hash.into(), names: vec![], refs: vec![], lines: (1, 2), private: false }
    }

    fn rec(exec: &[&str]) -> RecEntry {
        RecEntry {
            stop_at: Vec::new(),
            by_function: Vec::new(),
            whole: Vec::new(),
            unrun: Vec::new(),
            checked: Vec::new(),
            spawn_checked: false,
            bundles_checked: false,
            every_file: None,
            unbuilt: false,
            fp: "x".into(),
            files: vec!["m.py".into()],
            exec: BTreeMap::from([("m.py".to_string(), exec.iter().map(|s| s.to_string()).collect())]),
            tool: String::new(),
            partial: false,
            traced: None,
            dur: None,
        }
    }

    #[test]
    fn unit_decision_only_fires_for_executed_changed_functions() {
        let old = vec![func("f", "1"), func("g", "1")];
        let new = vec![func("f", "1"), func("g", "2")];
        let ran_g = vec!["g".to_string()];
        let ran_f = vec!["f".to_string()];
        assert!(unit_decision("m.py", &old, &new, &ran_g, &rec(&["g"]), &[], None, true).is_some());
        assert!(unit_decision("m.py", &old, &new, &ran_f, &rec(&["f"]), &[], None, true).is_none(), "g changed but only f ran");
        assert!(unit_decision("m.py", &old, &old, &ran_g, &rec(&["g"]), &[], None, true).is_none(), "nothing changed");
        // A brand-new function cannot have run before.
        let added = vec![func("f", "1"), func("g", "1"), func("h", "1")];
        assert!(unit_decision("m.py", &old, &added, &["h".to_string()], &rec(&["h"]), &[], None, true).is_none());
    }

    #[test]
    fn a_changed_type_counts_only_where_types_matter() {
        let ty = |hash: &str| Unit { key: "type:T".into(), kind: UnitKind::Type, hash: hash.into(), names: vec!["T".into()], refs: vec![], lines: (0, 0), private: false };
        let uses = Unit { refs: vec!["T".into()], ..func("f", "1") };
        let (old, new) = (vec![ty("1"), uses.clone()], vec![ty("2"), uses]);
        let decide = |types_matter| unit_decision("m.ts", &old, &new, &["f".to_string()], &rec(&["f"]), &[], None, types_matter);
        assert!(decide(true).is_some());
        assert!(decide(false).is_none());
    }

    #[test]
    fn a_type_check_sees_a_private_name_unless_only_changed_bodies_use_it() {
        let unit = |key: &str, kind: UnitKind, hash: &str, refs: &[&str]| Unit {
            key: key.into(),
            kind,
            hash: hash.into(),
            names: vec![],
            refs: refs.iter().map(|r| r.to_string()).collect(),
            lines: (0, 0),
            private: false,
        };
        let star = CacheEntry { fp: String::new(), ex: Default::default(), edges: vec![], units: Some(vec![unit("x:#1", UnitKind::Stmt, "1", &["*"])]) };
        let cache: BTreeMap<String, CacheEntry> = [("barrel.ts".to_string(), star)].into();
        let decide = |old: &[Unit], new: &[Unit]| unit_decision("m.ts", old, new, &[], &rec(&[]), &["barrel.ts"], Some(&cache), true).is_some();
        let wide = |old: &[Unit], new: &[Unit]| {
            assert_eq!(decide(old, new), decide(new, old), "adding and removing are the same");
            decide(old, new)
        };
        let f = |hash: &str, refs: &[&str]| unit("f", UnitKind::Func, hash, refs);
        for (key, kind) in [("n:A", UnitKind::Stmt), ("type:A", UnitKind::Type)] {
            let a = |hash: &str| Unit { names: vec!["A".into()], private: true, ..unit(key, kind, hash, &["A"]) };
            let plain = f("1", &["->", "->x", "x"]);
            let before = [plain.clone()];
            assert!(!wide(&before, &[a("1"), f("2", &["->", "->x", "x", "A"])]), "only a body that changed too");
            assert!(wide(&before, &[a("1"), f("2", &["->", "->A", "A"])]), "in the signature");
            assert!(wide(&before, &[a("1"), f("2", &["A"])]), "the return type is inferred");
            assert!(wide(&before, &[a("1"), plain]), "nothing uses it");
            let user = f("1", &["->", "A"]);
            assert!(wide(std::slice::from_ref(&user), &[a("1"), user.clone()]), "code that did not change mentioned it: it hides something");
            assert!(wide(&[a("1"), user.clone()], &[a("2"), user]), "changed: a body that did not may no longer fit");
        }
    }

    #[test]
    fn a_new_override_of_an_executed_method_is_a_change_for_tests_that_ran_the_base_method() {
        // The test ran `Base.run` through a `Child` instance. Adding `Child.run` redirects that call, although no
        // function the test executed changed.
        let old = vec![func("Base.run", "1"), func("Child.other", "1")];
        let new = vec![func("Base.run", "1"), func("Child.other", "1"), func("Child.run", "1")];
        let r = rec(&["Base.run"]);
        assert!(unit_decision("m.py", &old, &new, &["Base.run".to_string()], &r, &[], None, true).is_some(), "override added");
        // An unrelated new method, or a new free function, still cannot have run.
        let added = vec![func("Base.run", "1"), func("Child.other", "1"), func("Child.fresh", "1"), func("helper", "1")];
        assert!(unit_decision("m.py", &old, &added, &["Base.run".to_string()], &r, &[], None, true).is_none());
    }

    fn git(d: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git").arg("-C").arg(d).args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"]).args(args).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn a_tracked_file_is_scanned_although_gitignore_matches_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        git(p, &["init", "-q"]);
        for f in ["env/a_test.py", "env/untracked.py", "node_modules/x.py"] {
            std::fs::create_dir_all(p.join(f).parent().unwrap()).unwrap();
            std::fs::write(p.join(f), "1").unwrap();
        }
        std::fs::write(p.join(".gitignore"), "env/\nnode_modules/\n").unwrap();
        git(p, &["add", "-f", "env/a_test.py", "node_modules/x.py"]);
        let seen = |cfg: &Config| scan(p, &[], cfg, None).unwrap().snap.into_keys().filter(|f| f.ends_with(".py")).collect::<Vec<_>>();
        assert_eq!(seen(&Config::default()), ["env/a_test.py"]);
        assert!(scan(p, &[], &Config { ignore: vec!["env/**".into()], ..Default::default() }, None).unwrap().ignored.contains_key("env/a_test.py"), "`ignore` still wins");
    }

    #[test]
    fn a_build_directory_that_is_a_package_is_source() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("build")).unwrap();
        std::fs::write(d.path().join("package.json"), "{}").unwrap();
        assert!(is_skipped_dir(&d.path().join("build")));
        std::fs::write(d.path().join("build/package.json"), "{}").unwrap();
        assert!(!is_skipped_dir(&d.path().join("build")));
    }

    #[test]
    fn git_changes_sees_edits_untracked_deletions_renames_and_odd_names() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        git(p, &["init", "-q"]);
        for (f, c) in [("a.py", "1"), ("b.py", "1"), ("c.py", "1"), ("sp ace/ü.py", "1")] {
            let path = p.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, c).unwrap();
        }
        git(p, &["add", "-A"]);
        git(p, &["commit", "-qm", "base"]);
        std::fs::write(p.join("a.py"), "2").unwrap();
        std::fs::remove_file(p.join("b.py")).unwrap();
        std::fs::rename(p.join("c.py"), p.join("c2.py")).unwrap();
        std::fs::write(p.join("sp ace/ü.py"), "2").unwrap();
        std::fs::write(p.join("new.py"), "1").unwrap();
        let Baseline::Git { changed, deleted, .. } = git_changes(p, "HEAD").unwrap() else { panic!("git baseline") };
        for want in ["a.py", "sp ace/ü.py", "new.py", "c2.py"] {
            assert!(changed.iter().any(|c| c == want), "{want} in {changed:?}");
        }
        for want in ["b.py", "c.py"] {
            assert!(deleted.iter().any(|c| c == want), "{want} deleted in {deleted:?}");
        }
    }

    #[test]
    fn git_changes_with_root_below_the_repo_top_uses_root_relative_paths() {
        let d = tempfile::tempdir().unwrap();
        let top = d.path();
        git(top, &["init", "-q"]);
        for f in ["sub/a.txt", "sub/b.py", "sub/dir/c.py", "outside.py"] {
            let path = top.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "1").unwrap();
        }
        git(top, &["add", "-A"]);
        git(top, &["commit", "-qm", "base"]);
        std::fs::write(top.join("sub/a.txt"), "2").unwrap();
        std::fs::remove_file(top.join("sub/b.py")).unwrap();
        std::fs::write(top.join("sub/dir/new.py"), "1").unwrap();
        std::fs::write(top.join("outside.py"), "2").unwrap();
        let Baseline::Git { changed, deleted, .. } = git_changes(&top.join("sub"), "HEAD").unwrap() else { panic!("git baseline") };
        assert_eq!(changed, vec!["a.txt".to_string(), "dir/new.py".to_string()]);
        assert_eq!(deleted, vec!["b.py".to_string()]);
    }

    fn cfg_default() -> Config {
        Config::default()
    }

    /// A lockfile or CI file above `root` (a monorepo whose project sits below the repo top) used to be
    /// dropped by `--relative`, so the project kept its stale selection.
    #[test]
    fn a_trigger_above_root_forces_a_full_run() {
        let d = tempfile::tempdir().unwrap();
        let top = d.path();
        git(top, &["init", "-q"]);
        for f in ["Cargo.lock", "sibling/x.py", "sub/test_a.py", "sub/m.py", ".github/workflows/ci.yml", "README.md"] {
            let path = top.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "1\n").unwrap();
        }
        git(top, &["add", "-A"]);
        git(top, &["commit", "-qm", "base"]);
        let root = top.join("sub");
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader)];
        let run = |touch: &str| {
            std::fs::write(top.join(touch), "2\n").unwrap();
            let sc = scan(&root, &adapters, &cfg_default(), None).unwrap();
            let b = git_changes(&root, "HEAD").unwrap();
            let sel = select(&sc, &adapters, &cfg_default(), &b, &[], None, Tier::Static).unwrap();
            git(top, &["checkout", "-q", "--", touch]);
            sel
        };
        for trigger in ["Cargo.lock", ".github/workflows/ci.yml"] {
            let sel = run(trigger);
            assert!(sel.adapters[0].full.is_some(), "{trigger} above root must force a full run: {:?}", sel.adapters[0]);
        }
        for quiet in ["sibling/x.py", "README.md"] {
            let sel = run(quiet);
            assert!(sel.adapters[0].full.is_none(), "{quiet} cannot reach this project: {:?}", sel.adapters[0]);
            assert!(!sel.unobserved.iter().any(|u| u == quiet), "{quiet} above root is not unobserved: {:?}", sel.unobserved);
        }
        // Deleting the lockfile above the project is a change to it too.
        let deleted = {
            std::fs::remove_file(top.join("Cargo.lock")).unwrap();
            let sc = scan(&root, &adapters, &cfg_default(), None).unwrap();
            let b = git_changes(&root, "HEAD").unwrap();
            let sel = select(&sc, &adapters, &cfg_default(), &b, &[], None, Tier::Static).unwrap();
            git(top, &["checkout", "-q", "--", "Cargo.lock"]);
            sel
        };
        assert!(deleted.adapters[0].full.is_some(), "a deleted Cargo.lock above root must force a full run: {:?}", deleted.adapters[0]);
    }

    /// A repo-root `.cargo/config.toml` or `rust-toolchain.toml` changes how a project below it builds; so does a
    /// path dependency outside the project that the adapter names (`external_roots`).
    #[test]
    fn toolchain_files_and_declared_external_dirs_above_root_force_a_full_run() {
        struct Dep;
        impl Adapter for Dep {
            fn name(&self) -> String {
                "dep".into()
            }
            fn root(&self) -> &str {
                Reader.root()
            }
            fn owns(&self, rel: &str) -> bool {
                Reader.owns(rel)
            }
            fn fingerprint(&self, rel: &str, src: &str) -> String {
                Reader.fingerprint(rel, src)
            }
            fn extract(&self, rel: &str, src: &str) -> Extracted {
                Reader.extract(rel, src)
            }
            fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
                Reader.resolve(from, spec, idx)
            }
            fn full_run_triggers(&self) -> Vec<String> {
                vec![]
            }
            fn external_roots(&self) -> Vec<String> {
                vec!["../shared".to_string()]
            }
            fn run_commands(&self, _tests: &[String], _all: bool) -> Vec<Command> {
                vec![]
            }
        }
        let d = tempfile::tempdir().unwrap();
        let top = d.path();
        git(top, &["init", "-q"]);
        for f in [".cargo/config.toml", "rust-toolchain.toml", "shared/lib/x.dart", "unrelated/y.dart", "app/test_a.py", "app/m.py"] {
            let path = top.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "1\n").unwrap();
        }
        git(top, &["add", "-A"]);
        git(top, &["commit", "-qm", "base"]);
        let root = top.join("app");
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Dep)];
        let run = |touch: &str| {
            std::fs::write(top.join(touch), "2\n").unwrap();
            let sc = scan(&root, &adapters, &cfg_default(), None).unwrap();
            let b = git_changes(&root, "HEAD").unwrap();
            let sel = select(&sc, &adapters, &cfg_default(), &b, &[], None, Tier::Static).unwrap();
            git(top, &["checkout", "-q", "--", touch]);
            sel
        };
        for trigger in [".cargo/config.toml", "rust-toolchain.toml", "shared/lib/x.dart"] {
            let sel = run(trigger);
            assert!(sel.adapters[0].full.is_some(), "{trigger} must force a full run: {:?}", sel.adapters[0]);
        }
        let sel = run("unrelated/y.dart");
        assert!(sel.adapters[0].full.is_none(), "an undeclared sibling directory does not: {:?}", sel.adapters[0]);
    }

    /// A monorepo `mono/pkg` with its own tests: the lockfile and CI folder that govern it are in `mono/`,
    /// and the same names under a sibling project `other/` must not.
    #[test]
    fn a_nested_ancestor_trigger_forces_a_run_and_a_sibling_project_does_not() {
        let d = tempfile::tempdir().unwrap();
        let top = d.path();
        git(top, &["init", "-q"]);
        for f in ["mono/Cargo.lock", "mono/.github/workflows/ci.yml", "mono/pkg/test_a.py", "mono/pkg/m.py", "other/Cargo.lock", "other/.github/workflows/ci.yml"] {
            let path = top.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "1\n").unwrap();
        }
        git(top, &["add", "-A"]);
        git(top, &["commit", "-qm", "base"]);
        let root = top.join("mono/pkg");
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader)];
        let run = |touch: &str| {
            std::fs::write(top.join(touch), "2\n").unwrap();
            let sc = scan(&root, &adapters, &cfg_default(), None).unwrap();
            let b = git_changes(&root, "HEAD").unwrap();
            let sel = select(&sc, &adapters, &cfg_default(), &b, &[], None, Tier::Static).unwrap();
            git(top, &["checkout", "-q", "--", touch]);
            sel
        };
        for trigger in ["mono/Cargo.lock", "mono/.github/workflows/ci.yml"] {
            let sel = run(trigger);
            assert!(sel.adapters[0].full.is_some(), "{trigger} governs this project: {:?}", sel.adapters[0]);
        }
        for quiet in ["other/Cargo.lock", "other/.github/workflows/ci.yml"] {
            let sel = run(quiet);
            assert!(sel.adapters[0].full.is_none(), "{quiet} belongs to a sibling project: {:?}", sel.adapters[0]);
        }
    }

    #[test]
    fn changes_under_ignored_or_skipped_paths_are_unobserved() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(p.join("gen")).unwrap();
        std::fs::write(p.join("node_modules/x/i.js"), "1").unwrap();
        std::fs::write(p.join("gen/g.py"), "1").unwrap();
        let mut cfg = cfg_default();
        cfg.ignore = vec!["gen/".to_string()];
        let sc = Scan {
            root: p.to_path_buf(),
            snap: BTreeMap::new(),
            text: BTreeMap::new(),
            graphs: vec![],
            sources: BTreeMap::new(),
            commit: String::new(),
            ignored: BTreeMap::new(),
            ignored_truncated: false,
        };
        let base = Baseline::Git {
            changed: vec!["node_modules/x/i.js".into(), "gen/g.py".into(), ".trimtest/map.json".into()],
            deleted: vec![],
            ancestors: vec![],
            label: "git x".into(),
            merge_base: "x".into(),
        };
        let sel = select(&sc, &[], &cfg, &base, &[], None, Tier::Auto).unwrap();
        assert_eq!(sel.unobserved, vec!["gen/g.py".to_string(), "node_modules/x/i.js".to_string()]);
    }

    #[test]
    fn excluded_ignored_paths_are_not_unobserved() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(p.join("gen")).unwrap();
        std::fs::write(p.join("node_modules/x/i.js"), "1").unwrap();
        std::fs::write(p.join("gen/g.py"), "1").unwrap();
        let mut cfg = cfg_default();
        cfg.ignore = vec!["gen/".to_string()];
        cfg.unobserved_exclude = vec!["gen/**".to_string()];
        let sc = Scan {
            root: p.to_path_buf(),
            snap: BTreeMap::new(),
            text: BTreeMap::new(),
            graphs: vec![],
            sources: BTreeMap::new(),
            commit: String::new(),
            ignored: BTreeMap::new(),
            ignored_truncated: false,
        };
        let base = Baseline::Git {
            changed: vec!["node_modules/x/i.js".into(), "gen/g.py".into(), ".trimtest/map.json".into()],
            deleted: vec![],
            ancestors: vec![],
            label: "git x".into(),
            merge_base: "x".into(),
        };
        let sel = select(&sc, &[], &cfg, &base, &[], None, Tier::Auto).unwrap();
        assert_eq!(sel.unobserved, vec!["node_modules/x/i.js".to_string()], "acknowledged paths are dropped, others still reported");
        assert!(sel.changed.contains(&"gen/g.py".to_string()), "acknowledged paths stay listed as changed: {:?}", sel.changed);
    }

    #[test]
    fn excluded_untracked_paths_do_not_force_full() {
        // Git reports a path the walker never tracked (not in the snapshot, not `ignore`d):
        // normally that forces a full run. Acknowledged paths instead take the untraced route:
        // listed in `changed`, absent from `unobserved`, no force-full.
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let mut cfg = cfg_default();
        cfg.unobserved_exclude = vec!["skills/**".to_string()];
        let sc = Scan {
            root: p.to_path_buf(),
            snap: BTreeMap::new(),
            text: BTreeMap::new(),
            graphs: vec![],
            sources: BTreeMap::new(),
            commit: String::new(),
            ignored: BTreeMap::new(),
            ignored_truncated: false,
        };
        let base = Baseline::Git { changed: vec!["skills/SKILL.md".into(), "notes/x.txt".into()], deleted: vec![], ancestors: vec![], label: "git x".into(), merge_base: "x".into() };
        let sel = select(&sc, &[], &cfg, &base, &[], None, Tier::Auto).unwrap();
        assert!(sel.unobserved.is_empty(), "{:?}", sel.unobserved);
        assert!(sel.changed.contains(&"skills/SKILL.md".to_string()), "excluded path is untraced, not force-full: {:?}", sel.changed);
        assert!(!sel.changed.contains(&"notes/x.txt".to_string()), "control path still takes the force-full route: {:?}", sel.changed);
    }

    fn ignoring_cfg() -> Config {
        let mut cfg = cfg_default();
        cfg.ignore = vec!["gen/**".to_string()];
        cfg
    }

    fn ignored_fixture() -> (tempfile::TempDir, Config, Map) {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("gen")).unwrap();
        std::fs::write(d.path().join("gen/a.txt"), "one\n").unwrap();
        std::fs::write(d.path().join("gen/b.txt"), "two\n").unwrap();
        let cfg = ignoring_cfg();
        let map = scan(d.path(), &[], &cfg, None).unwrap().to_map(&[]);
        (d, cfg, map)
    }

    fn map_unobserved(d: &Path, cfg: &Config, map: &Map) -> Vec<String> {
        let sc = scan(d, &[], cfg, Some(map)).unwrap();
        select(&sc, &[], cfg, &Baseline::Map(map), &[], None, Tier::Auto).unwrap().unobserved
    }

    #[test]
    fn map_baseline_reports_edited_ignored_file() {
        let (d, cfg, map) = ignored_fixture();
        assert!(map_unobserved(d.path(), &cfg, &map).is_empty(), "unchanged ignored files are silent");
        std::fs::write(d.path().join("gen/a.txt"), "changed\n").unwrap();
        assert_eq!(map_unobserved(d.path(), &cfg, &map), vec!["gen/a.txt".to_string()]);
    }

    #[test]
    fn map_baseline_excluded_ignored_file_is_silent() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("skills")).unwrap();
        std::fs::write(d.path().join("skills/SKILL.md"), "one\n").unwrap();
        let mut cfg = cfg_default();
        cfg.ignore = vec!["skills/**".to_string()];
        cfg.unobserved_exclude = vec!["skills/**".to_string()];
        let map = scan(d.path(), &[], &cfg, None).unwrap().to_map(&[]);
        std::fs::write(d.path().join("skills/SKILL.md"), "two\n").unwrap();
        assert!(map_unobserved(d.path(), &cfg, &map).is_empty(), "acknowledged paths never reach `unobserved`");
    }

    #[test]
    fn map_baseline_ignored_fingerprint_normalises_crlf() {
        let (d, cfg, map) = ignored_fixture();
        std::fs::write(d.path().join("gen/a.txt"), "one\r\n").unwrap();
        assert!(map_unobserved(d.path(), &cfg, &map).is_empty());
    }

    #[test]
    fn map_baseline_reports_deleted_and_new_ignored_files() {
        let (d, cfg, map) = ignored_fixture();
        std::fs::remove_file(d.path().join("gen/b.txt")).unwrap();
        std::fs::write(d.path().join("gen/c.txt"), "new").unwrap();
        assert_eq!(map_unobserved(d.path(), &cfg, &map), vec!["gen/b.txt".to_string(), "gen/c.txt".to_string()]);
    }

    #[test]
    fn ignored_files_stay_out_of_the_snapshot() {
        let (_d, _cfg, map) = ignored_fixture();
        assert!(map.snap.keys().all(|k| !k.starts_with("gen/")));
        assert_eq!(map.ignored.len(), 2);
    }

    #[test]
    fn too_many_ignored_files_are_marked_truncated_and_reported() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("gen")).unwrap();
        for i in 0..crate::map::MAX_IGNORED_TRACKED + 1 {
            std::fs::write(d.path().join(format!("gen/f{i}.txt")), "x").unwrap();
        }
        let cfg = ignoring_cfg();
        let map = scan(d.path(), &[], &cfg, None).unwrap().to_map(&[]);
        assert!(map.ignored_truncated && map.ignored.is_empty());
        assert_eq!(map_unobserved(d.path(), &cfg, &map), vec!["(ignored paths too many to track)".to_string()]);
    }

    #[test]
    fn gitignored_file_edits_are_not_reported_documented_limit() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(".gitignore"), "secret.txt\n").unwrap();
        std::fs::write(d.path().join("secret.txt"), "1").unwrap();
        let cfg = cfg_default();
        let map = scan(d.path(), &[], &cfg, None).unwrap().to_map(&[]);
        std::fs::write(d.path().join("secret.txt"), "2").unwrap();
        assert!(map_unobserved(d.path(), &cfg, &map).is_empty());
    }

    #[test]
    fn older_version_map_loads_as_no_map() {
        let (d, _cfg, mut map) = ignored_fixture();
        map.version = crate::map::OLDEST_READABLE_MAP_VERSION - 1;
        map.save(d.path()).unwrap();
        assert!(Map::load(d.path()).unwrap().is_none());
        // A newer format than this trimtest knows is not trusted either.
        map.version = crate::map::MAP_VERSION + 1;
        map.save(d.path()).unwrap();
        assert!(Map::load(d.path()).unwrap().is_none());
        // Version 4 named every file a computed load reaches; those edges are still followed.
        map.version = 4;
        map.save(d.path()).unwrap();
        assert!(Map::load(d.path()).unwrap().is_some());
        map.version = crate::map::MAP_VERSION;
        map.save(d.path()).unwrap();
        assert!(Map::load(d.path()).unwrap().is_some());
    }

    #[test]
    fn inert_files_are_unobserved_unless_plainly_documentation() {
        assert!(is_doc_noise("README.md"));
        assert!(is_doc_noise("docs/guide.md"));
        assert!(is_doc_noise("pkg/CHANGELOG.md"));
        assert!(!is_doc_noise("src/assets/logo.png"), "media next to code can be loaded by a test");
        assert!(!is_doc_noise("src/notes.txt"));
        assert!(!is_doc_noise("docs/rates.txt"), "a data file under docs/ can be read by a test");
        assert!(!is_doc_noise("docs/data/vat.json"), "a data file under docs/ can be read by a test");
        assert!(is_doc_noise("doc/intro.rst"));
        // Extensionless top-level documents, and uppercase extensions, are documentation too.
        assert!(is_doc_noise("README"), "an extensionless README is documentation");
        assert!(is_doc_noise("LICENSE"));
        assert!(is_doc_noise("CHANGELOG"));
        assert!(is_doc_noise("pkg/README"));
        assert!(is_doc_noise("README.MD"), "a markup extension in any case is documentation");
        assert!(is_doc_noise("docs/GUIDE.MD"));
        assert!(!is_doc_noise("CONTRIBUTING.py"), "a documentation name with a code extension is not documentation");
        let sc = Scan {
            text: BTreeMap::new(),
            root: std::path::PathBuf::from("."),
            snap: BTreeMap::from([("src/logo.png".into(), "1".into()), ("README.md".into(), "1".into())]),
            graphs: vec![],
            sources: BTreeMap::new(),
            commit: String::new(),
            ignored: BTreeMap::new(),
            ignored_truncated: false,
        };
        let base = Baseline::Git { changed: vec!["src/logo.png".into(), "README.md".into()], deleted: vec![], ancestors: vec![], label: "git x".into(), merge_base: "x".into() };
        let sel = select(&sc, &[], &cfg_default(), &base, &[], None, Tier::Auto).unwrap();
        assert_eq!(sel.unobserved, vec!["src/logo.png".to_string()]);
    }

    #[test]
    fn inert_and_skipped_paths() {
        assert!(!is_inert("tests/data/golden.md"), "docs under test dirs are test data");
        assert!(is_inert("docs/guide.md"));
        // Issue #106: `record --coverage` can leave `default.profraw` behind; deleting it must not force a full run.
        assert!(is_inert("default.profraw") && is_inert("merged.profdata"));
        assert!(!is_inert("src/lib.rs"));
    }

    #[test]
    fn dir_prefixes_lists_only_directory_prefixes() {
        assert_eq!(dir_prefixes("a/b/c.json"), vec!["a".to_string(), "a/b".to_string()]);
        assert!(dir_prefixes("c.json").is_empty());
        assert_eq!(dir_prefixes("a/b"), vec!["a".to_string()]);
        assert!(dir_prefixes("a").is_empty());
    }

    #[test]
    fn parent_dir_returns_the_directory_part() {
        assert_eq!(parent_dir("a/b/c.py"), Some("a/b".to_string()));
        assert_eq!(parent_dir("a/b"), Some("a".to_string()));
        assert_eq!(parent_dir("c.py"), None);
        assert_eq!(parent_dir("c"), None);
    }

    #[test]
    fn shared_dir_returns_the_common_directory() {
        assert_eq!(shared_dir("a/b/test.py", "a/b/c.json"), Some("a/b".to_string()));
        assert_eq!(shared_dir("a/test.py", "a/b/c.json"), Some("a".to_string()));
        assert_eq!(shared_dir("a/b/test.py", "a/c.json"), Some("a".to_string()));
        assert_eq!(shared_dir("x/test.py", "a/b/c.json"), None);
        assert_eq!(shared_dir("test.py", "a/b/c.json"), None);
    }

    #[test]
    fn mentions_dir_requires_a_standalone_directory_path() {
        // The source must name the directory with its trailing slash on its own.
        assert!(mentions_dir("open('transcripts/')", "transcripts"));
        assert!(mentions_dir("the transcripts/ dir", "transcripts"));
        assert!(mentions_dir("see 'transcripts/' now", "transcripts"));
        assert!(mentions_dir("transcripts/", "transcripts"));
        // A longer path inside the directory is not a mention of the directory.
        assert!(!mentions_dir("transcripts/a.json", "transcripts"), "a path mention is not a directory mention");
        assert!(!mentions_dir("open('transcripts/a.json')", "transcripts"));
        assert!(!mentions_dir("see transcripts/a.json", "transcripts"));
        assert!(!mentions_dir("x/transcripts/a.json", "transcripts"));
        assert!(!mentions_dir("transcripts", "transcripts"));
        assert!(!mentions_dir("", "transcripts"));
    }

    #[test]
    fn glob_patterns_in_collects_quoted_and_bare_glob_tokens() {
        assert_eq!(glob_patterns_in("glob.glob('transcripts/*.json')"), vec!["transcripts/*.json".to_string()]);
        assert_eq!(glob_patterns_in("read transcripts/*.json"), vec!["transcripts/*.json".to_string()]);
        assert_eq!(glob_patterns_in("open('a.json')"), Vec::<String>::new());
        assert_eq!(glob_patterns_in("plain words here"), Vec::<String>::new());
        assert_eq!(glob_patterns_in("*.json"), vec!["*.json".to_string()]);
        assert_eq!(glob_patterns_in("g('a/*.json') and h('b/*.txt')"), vec!["a/*.json".to_string(), "b/*.txt".to_string()]);
    }

    #[test]
    fn glob_patterns_in_ignores_patterns_without_a_literal() {
        for src in ["assert 2 * 3", "/* x */", "'*'", "\"**\"", "**", "[0-9]*", "def f(**kwargs)", "(char*) p"] {
            assert_eq!(glob_patterns_in(src), Vec::<String>::new(), "{src}");
        }
        assert_eq!(glob_patterns_in("'dir/*'"), vec!["dir/*".to_string()]);
    }

    #[test]
    fn glob_patterns_in_is_not_derailed_by_an_unpaired_apostrophe() {
        let has = |src: &str, want: &str| assert!(glob_patterns_in(src).iter().any(|g| g == want), "{src}: {:?}", glob_patterns_in(src));
        has("# Don't\nglob.glob(\"t/run-*.json\")", "t/run-*.json");
        has("fn f<'a>() {}\nglob(\"t/run-*.json\")", "t/run-*.json");
        has("x  # Don't: glob.glob(\"t/run-*.json\")", "t/run-*.json");
        has("# Don't\nglob.glob(\"t/{a,b}.json\")", "t/{a,b}.json");
        has("x  # Don't: glob.glob(\"t/{a,b}.json\")", "t/{a,b}.json");
        has("# it's \"t/{a,b}.json\", isn't it", "t/{a,b}.json");
        has("glob(\"my dir/*.json\")", "my dir/*.json");
    }

    #[test]
    fn mentions_dir_rejects_longer_paths_and_names() {
        for src in ["t/*.json", "t/?.json", "t/_one.json", "t/-x", "t/.env", "t/a", "data/t/", "xt/", "my-t/", "a_t/", ".t/", "../data/t/"] {
            assert!(!mentions_dir(src, "t"), "{src}");
        }
        for src in ["t/", "'t/'", "t/ here", "see t/.", "f\"t/{n}\"", "`t/${n}`", "'t/%s'", "./t/", "../t/", "'/t/'", "$ROOT/t/", "${ROOT}/t/", "{root}/t/"] {
            assert!(mentions_dir(src, "t"), "{src}");
        }
    }

    #[test]
    fn glob_patterns_in_keeps_a_grouped_pattern_whole() {
        for pattern in ["t/{a,b}*.json", "t/[ab]*.json", "t/{*.json,*.yml}"] {
            for src in [format!("glob(\"{pattern}\")"), format!("ls {pattern}")] {
                assert_eq!(glob_patterns_in(&src), vec![pattern.to_string()], "{src}");
            }
        }
        // A bracketed list of patterns is not a character class.
        assert_eq!(glob_patterns_in("x [a/*.py, b/*.py]"), vec!["a/*.py".to_string(), "b/*.py".to_string()]);
    }

    #[test]
    fn glob_patterns_in_reads_a_long_run_of_escaped_quotes_in_linear_time() {
        let src = format!("x = \"{}t/*.json\"", "\\\"".repeat(20_000));
        let start = std::time::Instant::now();
        let found = glob_patterns_in(&src);
        assert!(start.elapsed() < std::time::Duration::from_secs(10), "{:?}", start.elapsed());
        assert!(found.iter().any(|g| g == "t/*.json"), "{} patterns", found.len());
    }

    #[test]
    fn glob_patterns_in_reads_a_long_run_of_open_brackets_in_linear_time() {
        for open in ["[", "{"] {
            let src = format!("# {}*.json", open.repeat(1_000_000));
            let start = std::time::Instant::now();
            glob_patterns_in(&src);
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "{open}: {:?}", start.elapsed());
        }
    }

    #[test]
    fn dotnet_and_elixir_build_output_is_skipped_only_next_to_its_project_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        for dir in ["net/bin", "net/obj", "ex/_build", "ex/deps", "plain/bin", "plain/obj", "plain/deps"] {
            std::fs::create_dir_all(p.join(dir)).unwrap();
        }
        std::fs::write(p.join("net/App.csproj"), "<Project/>").unwrap();
        std::fs::write(p.join("ex/mix.exs"), "").unwrap();
        assert!(is_skipped_dir(&p.join("net/bin")) && is_skipped_dir(&p.join("net/obj")));
        assert!(is_skipped_dir(&p.join("ex/_build")) && is_skipped_dir(&p.join("ex/deps")));
        // a real source package may be called `bin` or `deps`: only a marker makes it build output
        assert!(!is_skipped_dir(&p.join("plain/bin")) && !is_skipped_dir(&p.join("plain/obj")) && !is_skipped_dir(&p.join("plain/deps")));
    }

    /// A reader adapter: `read <glob>` lines are file reads, `import <m>` lines are imports, `test_*` files are tests.
    struct Reader;

    impl Adapter for Reader {
        fn name(&self) -> String {
            "reader".into()
        }
        fn root(&self) -> &str {
            ""
        }
        fn owns(&self, rel: &str) -> bool {
            rel.ends_with(".py")
        }
        fn fingerprint(&self, _rel: &str, src: &str) -> String {
            hash_bytes(src.as_bytes()).to_string()
        }
        fn extract(&self, rel: &str, src: &str) -> Extracted {
            let imports = src.lines().filter_map(|l| l.strip_prefix("import ")).map(|s| s.trim().to_string()).collect();
            let reads = src.lines().filter_map(|l| l.strip_prefix("read ")).map(|s| s.trim().to_string()).collect();
            Extracted { imports, provides: vec![], is_test: rel.starts_with("test_"), reads }
        }
        fn resolve(&self, _from: &str, spec: &str, idx: &Index) -> Vec<String> {
            let f = format!("{spec}.py");
            if idx.has(&f) {
                vec![f]
            } else {
                vec![]
            }
        }
        fn full_run_triggers(&self) -> Vec<String> {
            vec![]
        }
        fn run_commands(&self, _tests: &[String], _all: bool) -> Vec<Command> {
            vec![]
        }
    }

    /// A fixture that an unimported helper reads by pattern must not hide the filename fallback: the test that
    /// mentions `user.json` is still selected (CodeRabbit 4827873919).
    #[test]
    fn an_unimported_reader_does_not_hide_the_filename_fallback() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("fixtures")).unwrap();
        std::fs::write(p.join("fixtures/user.json"), "{}\n").unwrap();
        std::fs::write(p.join("helper.py"), "read fixtures/*.json\nX = 1\n").unwrap();
        std::fs::write(p.join("test_a.py"), "open('fixtures/' + 'user.json')\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader)];
        let sc = scan(p, &adapters, &cfg_default(), None).unwrap();
        let b = Baseline::Git { changed: vec!["fixtures/user.json".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = select(&sc, &adapters, &cfg_default(), &b, &[], None, Tier::Static).unwrap();
        let picked: Vec<&str> = sel.adapters[0].selected.iter().map(|t| t.test.as_str()).collect();
        assert_eq!(picked, vec!["test_a.py"], "{:?}", sel.adapters[0].selected);
    }

    /// A changed fixture that only an unimported helper reads, and that no test reaches, must stay unobserved (strict
    /// then runs everything). It must not count as handled just because a reader glob matched it (CodeRabbit 4828918202).
    #[test]
    fn a_read_that_reaches_no_test_leaves_the_fixture_unobserved() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("fixtures")).unwrap();
        std::fs::write(p.join("fixtures/user.json"), "{}\n").unwrap();
        std::fs::write(p.join("helper.py"), "read fixtures/*.json\nX = 1\n").unwrap();
        std::fs::write(p.join("test_a.py"), "X = 2\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader)];
        let sc = scan(p, &adapters, &cfg_default(), None).unwrap();
        let b = Baseline::Git { changed: vec!["fixtures/user.json".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = select(&sc, &adapters, &cfg_default(), &b, &[], None, Tier::Static).unwrap();
        assert!(sel.adapters[0].selected.is_empty(), "{:?}", sel.adapters[0].selected);
        assert_eq!(sel.unobserved, vec!["fixtures/user.json".to_string()]);
    }

    /// Same as `Reader`, named like an end-to-end runner whose tests are `e2e_*.py`.
    struct E2eReader;

    impl Adapter for E2eReader {
        fn name(&self) -> String {
            "playwright".into()
        }
        fn root(&self) -> &str {
            Reader.root()
        }
        fn owns(&self, rel: &str) -> bool {
            Reader.owns(rel)
        }
        fn fingerprint(&self, rel: &str, src: &str) -> String {
            Reader.fingerprint(rel, src)
        }
        fn extract(&self, rel: &str, src: &str) -> Extracted {
            let mut e = Reader.extract(rel, src);
            e.is_test = rel.rsplit('/').next().unwrap().starts_with("e2e_");
            e
        }
        fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
            Reader.resolve(from, spec, idx)
        }
        fn full_run_triggers(&self) -> Vec<String> {
            vec![]
        }
        fn run_commands(&self, _tests: &[String], _all: bool) -> Vec<Command> {
            vec![]
        }
    }

    /// A unit-test adapter reaching a changed file must not hide that the browser tests reached nothing: the file
    /// stays unobserved for the end-to-end adapter, so strict mode runs the E2E suite.
    #[test]
    fn a_unit_test_reaching_a_file_does_not_hide_an_e2e_miss() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::write(p.join("lib.py"), "X = 1\n").unwrap();
        std::fs::write(p.join("test_a.py"), "import lib\n").unwrap();
        std::fs::write(p.join("e2e_a.py"), "X = 2\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader), Box::new(E2eReader)];
        let sc = scan(p, &adapters, &cfg_default(), None).unwrap();
        let b = Baseline::Git { changed: vec!["lib.py".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = select(&sc, &adapters, &cfg_default(), &b, &[], None, Tier::Static).unwrap();
        assert_eq!(sel.adapters[0].selected.len(), 1, "the unit test is still selected");
        assert_eq!(sel.unobserved, vec!["lib.py".to_string()], "{:?}", sel.unobserved);
    }

    /// One spec importing a file says nothing about a spec that opens the app, unless a recording of that spec says
    /// what it used. Test folders are told by name, so app code beside a spec still counts as app code.
    #[test]
    fn a_spec_that_reaches_a_file_speaks_only_for_itself() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("web-e2e")).unwrap();
        std::fs::write(p.join("lib.py"), "X = 1\n").unwrap();
        std::fs::write(p.join("web-e2e/page.py"), "X = 1\n").unwrap();
        std::fs::write(p.join("e2e_a.py"), "import lib\nimport web-e2e/page\n").unwrap();
        std::fs::write(p.join("e2e_b.py"), "X = 2\n").unwrap();
        std::fs::write(p.join("web-e2e/e2e_c.py"), "import lib\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(E2eReader)];
        let mut map = scan(p, &adapters, &cfg_default(), None).unwrap().to_map(&adapters);
        std::fs::write(p.join("lib.py"), "X = 2\n").unwrap();
        std::fs::write(p.join("web-e2e/page.py"), "X = 2\n").unwrap();
        let run = |map: &Map| {
            let sc = scan(p, &adapters, &cfg_default(), Some(map)).unwrap();
            select(&sc, &adapters, &cfg_default(), &Baseline::Map(map), &[], Some(map), Tier::Auto).unwrap()
        };
        let sel = run(&map);
        let picked: Vec<&str> = sel.adapters[0].selected.iter().map(|t| t.test.as_str()).collect();
        assert_eq!(picked, ["e2e_a.py", "web-e2e/e2e_c.py"]);
        assert_eq!((sel.unobserved, sel.partly_reached), (vec!["lib.py".to_string()], vec!["lib.py".to_string()]));

        let entry = RecEntry { fp: map.cache["playwright"]["e2e_b.py"].fp.clone(), files: vec!["e2e_b.py".into()], ..rec(&[]) };
        let partial = RecEntry { partial: true, ..entry.clone() };
        map.rec.entry("playwright".into()).or_default().insert("e2e_b.py".into(), partial);
        assert_eq!(run(&map).unobserved, ["lib.py"], "a recording without the WebKit pages does not show that");
        map.rec.get_mut("playwright").unwrap().insert("e2e_b.py".into(), entry);
        assert!(run(&map).unobserved.is_empty(), "the recording of e2e_b shows that it does not use lib.py");
    }

    /// A `[map]` rule whose target globs match no test selected nothing, so the file is not handled.
    #[test]
    fn a_map_rule_that_matches_no_test_leaves_the_file_unobserved() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("docs")).unwrap();
        std::fs::write(p.join("docs/x.txt"), "1\n").unwrap();
        std::fs::write(p.join("test_a.py"), "X = 2\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader)];
        let mut cfg = cfg_default();
        cfg.map.insert("docs/**".to_string(), vec!["test_typo*.py".to_string()]);
        let sc = scan(p, &adapters, &cfg, None).unwrap();
        let b = Baseline::Git { changed: vec!["docs/x.txt".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = select(&sc, &adapters, &cfg, &b, &[], None, Tier::Static).unwrap();
        assert!(sel.adapters[0].selected.is_empty());
        assert_eq!(sel.unobserved, vec!["docs/x.txt".to_string()]);
    }

    /// `reached` lists, per adapter, the changed files its tests reach (a `[map]` hit included) and omits the rest.
    #[test]
    fn reached_is_filled_per_adapter_including_a_map_hit() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("docs")).unwrap();
        std::fs::write(p.join("docs/x.txt"), "1\n").unwrap();
        std::fs::write(p.join("docs/y.txt"), "1\n").unwrap();
        std::fs::write(p.join("test_a.py"), "X = 2\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader)];
        let mut cfg = cfg_default();
        cfg.map.insert("docs/x.txt".to_string(), vec!["test_a.py".to_string()]);
        let sc = scan(p, &adapters, &cfg, None).unwrap();
        let b = Baseline::Git { changed: vec!["docs/x.txt".into(), "docs/y.txt".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = select(&sc, &adapters, &cfg, &b, &[], None, Tier::Static).unwrap();
        assert_eq!(sel.adapters[0].reached, vec!["docs/x.txt".to_string()]);
        assert_eq!(sel.unobserved, vec!["docs/y.txt".to_string()]);
    }

    /// `Reader` whose `conftest.py` applies to every test below it, like pytest's.
    struct Scoped;

    impl Adapter for Scoped {
        fn name(&self) -> String {
            "scoped".into()
        }
        fn root(&self) -> &str {
            Reader.root()
        }
        fn owns(&self, rel: &str) -> bool {
            Reader.owns(rel)
        }
        fn fingerprint(&self, rel: &str, src: &str) -> String {
            Reader.fingerprint(rel, src)
        }
        fn extract(&self, rel: &str, src: &str) -> Extracted {
            Reader.extract(rel, src)
        }
        fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
            Reader.resolve(from, spec, idx)
        }
        fn full_run_triggers(&self) -> Vec<String> {
            vec![]
        }
        fn scope_dir(&self, rel: &str) -> Option<String> {
            (rel == "conftest.py").then(String::new)
        }
        fn run_commands(&self, _tests: &[String], _all: bool) -> Vec<Command> {
            vec![]
        }
    }

    /// A recording describes the files that existed when it was made. A scope file added or deleted since changes
    /// what the recorded test loads, so the recording cannot narrow it; an edit to a scope file the recording
    /// already knew still can.
    #[test]
    fn an_added_or_deleted_scope_file_widens_a_test_with_a_valid_recording() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::write(p.join("m.py"), "X = 1\n").unwrap();
        std::fs::write(p.join("old_conftest_user.py"), "X = 1\n").unwrap();
        std::fs::write(p.join("test_a.py"), "import m\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Scoped)];
        let sc = scan(p, &adapters, &cfg_default(), None).unwrap();
        let mut map = sc.to_map(&adapters);
        let fp = sc.graphs[0]["test_a.py"].fp.clone();
        map.rec.entry("scoped".into()).or_default().insert(
            "test_a.py".into(),
            RecEntry {
                fp,
                files: vec!["test_a.py".into(), "m.py".into()],
                exec: BTreeMap::new(),
                spawn_checked: true,
                bundles_checked: true,
                every_file: None,
                unbuilt: false,
                tool: String::new(),
                stop_at: Vec::new(),
                by_function: Vec::new(),
                whole: Vec::new(),
                unrun: Vec::new(),
                checked: Vec::new(),
                partial: false,
                traced: None,
                dur: None,
            },
        );
        let pick = |changed: &[&str], deleted: &[&str]| {
            let sc = scan(p, &adapters, &cfg_default(), None).unwrap();
            let b = Baseline::Git {
                changed: changed.iter().map(|s| s.to_string()).collect(),
                deleted: deleted.iter().map(|s| s.to_string()).collect(),
                ancestors: vec![],
                label: "t".into(),
                merge_base: "HEAD".into(),
            };
            let sel = select(&sc, &adapters, &cfg_default(), &b, &[], Some(&map), Tier::Auto).unwrap();
            sel.adapters[0].selected.iter().map(|t| t.test.clone()).collect::<Vec<_>>()
        };
        std::fs::write(p.join("conftest.py"), "import m\n").unwrap();
        assert_eq!(pick(&["conftest.py"], &[]), vec!["test_a.py".to_string()], "a new conftest.py was never seen by the recording");
        // The same file, deleted: it existed at recording time in this scenario.
        std::fs::remove_file(p.join("conftest.py")).unwrap();
        assert_eq!(pick(&[], &["conftest.py"]), vec!["test_a.py".to_string()], "a deleted scope file changes what loads");
    }

    /// A recording lists the files a test executed. A scope file that existed when the map was made but that the
    /// recording never listed for this test is still an input it did not measure, so a change to it widens.
    #[test]
    fn a_changed_scope_file_the_recording_never_listed_widens_the_test() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::write(p.join("m.py"), "X = 1\n").unwrap();
        std::fs::write(p.join("conftest.py"), "import m\n").unwrap();
        std::fs::write(p.join("test_a.py"), "import m\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Scoped)];
        let sc = scan(p, &adapters, &cfg_default(), None).unwrap();
        let mut map = sc.to_map(&adapters);
        let fp = sc.graphs[0]["test_a.py"].fp.clone();
        assert!(map.snap.contains_key("conftest.py"), "the scope file existed when the map was made");
        map.rec.entry("scoped".into()).or_default().insert(
            "test_a.py".into(),
            RecEntry {
                fp,
                files: vec!["test_a.py".into(), "m.py".into()],
                exec: BTreeMap::new(),
                spawn_checked: true,
                bundles_checked: true,
                every_file: None,
                unbuilt: false,
                tool: String::new(),
                stop_at: Vec::new(),
                by_function: Vec::new(),
                whole: Vec::new(),
                unrun: Vec::new(),
                checked: Vec::new(),
                partial: false,
                traced: None,
                dur: None,
            },
        );
        std::fs::write(p.join("conftest.py"), "import m\nY = 2\n").unwrap();
        let sc = scan(p, &adapters, &cfg_default(), None).unwrap();
        let b = Baseline::Git { changed: vec!["conftest.py".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = select(&sc, &adapters, &cfg_default(), &b, &[], Some(&map), Tier::Auto).unwrap();
        let got: Vec<String> = sel.adapters[0].selected.iter().map(|t| t.test.clone()).collect();
        assert_eq!(got, vec!["test_a.py".to_string()], "the recording did not measure the scope file");
    }

    /// A source that names a path inside a directory (`transcripts/a.json`) does not mention the
    /// directory `transcripts/`: a changed file under that directory is not linked by that source.
    #[test]
    fn a_source_path_mention_does_not_link_other_files_under_that_directory() {
        // The source of a test names a path inside the directory, not the directory itself.
        let test_entry = CacheEntry { fp: "test_a.py".to_string(), ex: Extracted { imports: vec![], provides: vec![], is_test: true, reads: vec![] }, edges: vec![], units: None };
        let sc = Scan {
            text: BTreeMap::new(),
            root: std::path::PathBuf::from("."),
            snap: BTreeMap::from([("transcripts/a.json".to_string(), "{}".to_string()), ("transcripts/b.json".to_string(), "{}".to_string())]),
            graphs: vec![BTreeMap::from([("test_a.py".to_string(), test_entry)])],
            sources: BTreeMap::from([("test_a.py".to_string(), "open('transcripts/a.json')\n".to_string())]),
            commit: String::new(),
            ignored: BTreeMap::new(),
            ignored_truncated: false,
        };
        let b = Baseline::Git { changed: vec!["transcripts/a.json".into(), "transcripts/b.json".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = select(&sc, &[Box::new(Mock)], &cfg_default(), &b, &[], None, Tier::Static).unwrap();
        assert!(sel.unobserved.iter().any(|c| c == "transcripts/b.json"), "b.json must stay unobserved: {:?}", sel.unobserved);
        assert!(!sel.unobserved.iter().any(|c| c == "transcripts/a.json"), "a.json must be linked by the source path mention: {:?}", sel.unobserved);
        assert!(sel.adapters.iter().flat_map(|a| a.selected.iter()).any(|t| t.test == "test_a.py"), "the test naming a.json must be selected: {:?}", sel.adapters);
    }

    fn one_test_graph() -> BTreeMap<String, CacheEntry> {
        let mut graph = BTreeMap::new();
        graph.insert("t".to_string(), CacheEntry { fp: String::new(), ex: Extracted { imports: vec![], provides: vec![], is_test: true, reads: vec![] }, edges: vec![], units: None });
        graph
    }

    /// Issue 109: a test reached by thousands of chains keeps a bounded list of reasons, so the stored selection stays small.
    #[test]
    fn reasons_per_test_are_bounded() {
        let graph = one_test_graph();
        let mut chosen = Chosen { graph: &graph, picked: BTreeMap::new(), dropped: BTreeMap::new() };
        for i in 0..1000 {
            chosen.add("t", format!("f{i} -> t"), 2, "static");
        }
        let s = &chosen.picked["t"];
        assert_eq!(s.reasons.len(), MAX_REASONS, "{:?}", s.reasons);
        assert_eq!(s.more_reasons, 1000 - MAX_REASONS);
    }

    #[test]
    fn a_repeated_overflow_reason_counts_once() {
        let graph = one_test_graph();
        let mut chosen = Chosen { graph: &graph, picked: BTreeMap::new(), dropped: BTreeMap::new() };
        for i in 0..MAX_REASONS {
            chosen.add("t", format!("f{i} -> t"), 2, "static");
        }
        chosen.add("t", "extra -> t".to_string(), 2, "static");
        chosen.add("t", "extra -> t".to_string(), 2, "static");
        assert_eq!(chosen.picked["t"].more_reasons, 1);
    }

    #[test]
    fn marker_reasons_survive_the_cap() {
        let graph = one_test_graph();
        let mut chosen = Chosen { graph: &graph, picked: BTreeMap::new(), dropped: BTreeMap::new() };
        for i in 0..25 {
            chosen.add("t", format!("f{i} -> t"), 2, "static");
        }
        chosen.add("t", "new test".to_string(), 1, "rule");
        chosen.add("t", "failed last run".to_string(), 0, "rule");
        chosen.add("t", UNSKIPPABLE_REASON.to_string(), 0, "rule");
        let s = &chosen.picked["t"];
        for m in ["new test", "failed last run", UNSKIPPABLE_REASON] {
            assert!(s.reasons.iter().any(|r| r == m), "{m} lost: {:?}", s.reasons);
        }
        assert_eq!(s.more_reasons, 5);
    }

    /// `unskippable` tests run even when nothing they reach changed, and say why.
    #[test]
    fn an_unskippable_test_is_selected_even_when_no_change_reaches_it() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::write(p.join("helper.py"), "X = 1\n").unwrap();
        std::fs::write(p.join("test_a.py"), "X = 2\n").unwrap();
        std::fs::write(p.join("test_b.py"), "X = 3\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader)];
        let mut cfg = cfg_default();
        cfg.unskippable = vec!["test_a.py".into()];
        let sc = scan(p, &adapters, &cfg, None).unwrap();
        let b = Baseline::Git { changed: vec!["helper.py".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = select(&sc, &adapters, &cfg, &b, &[], None, Tier::Static).unwrap();
        let picked: Vec<&SelectedTest> = sel.adapters[0].selected.iter().collect();
        assert_eq!(picked.len(), 1, "only the unskippable test: {picked:?}");
        assert_eq!(picked[0].test, "test_a.py");
        assert!(picked[0].reasons.iter().any(|r| r == "unskippable"), "the reason names the rule: {:?}", picked[0].reasons);
        // Without the glob the same change selects nothing.
        let sel = select(&sc, &adapters, &cfg_default(), &b, &[], None, Tier::Static).unwrap();
        assert!(sel.adapters[0].selected.is_empty(), "{:?}", sel.adapters[0].selected);
    }

    /// A git repository whose current branch is `branch`, with `main` as its first branch.
    fn repo_on_branch(branch: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let ok = Proc::new("git").args(["-c", "commit.gpgsign=false", "-c", "user.name=t", "-c", "user.email=t@example.invalid"]).args(args).current_dir(d.path()).status().unwrap().success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "init"]);
        if branch != "main" {
            git(&["checkout", "-q", "-b", branch]);
        }
        d
    }

    /// On the default branch, `run_full_on_default_branch` runs the whole suite, with a reason.
    #[test]
    fn the_default_branch_runs_everything_only_when_the_option_is_on() {
        let d = repo_on_branch("main");
        let p = d.path();
        std::fs::write(p.join("helper.py"), "X = 1\n").unwrap();
        std::fs::write(p.join("test_a.py"), "X = 2\n").unwrap();
        std::fs::write(p.join("test_b.py"), "X = 3\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader)];
        let b = Baseline::Git { changed: vec!["helper.py".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };

        let mut on = cfg_default();
        on.run_full_on_default_branch = true;
        let sc = scan(p, &adapters, &on, None).unwrap();
        let sel = select(&sc, &adapters, &on, &b, &[], None, Tier::Static).unwrap();
        let names: Vec<&str> = sel.adapters[0].selected.iter().map(|t| t.test.as_str()).collect();
        assert_eq!(names, ["test_a.py", "test_b.py"], "{:?}", sel.adapters[0].selected);
        assert!(sel.adapters[0].full.as_deref().is_some_and(|r| r.contains("default branch")), "{:?}", sel.adapters[0].full);
        assert!(sel.adapters[0].selected.iter().all(|t| t.tier == "full" && t.reasons.iter().any(|r| r.contains("default branch"))));

        // Option off (the default): the same change on the same branch selects nothing.
        let sel = select(&sc, &adapters, &cfg_default(), &b, &[], None, Tier::Static).unwrap();
        assert!(sel.adapters[0].full.is_none() && sel.adapters[0].selected.is_empty(), "{:?}", sel.adapters[0]);
    }

    /// Off the default branch, the option does nothing: selection is the normal one.
    #[test]
    fn a_feature_branch_is_not_the_default_branch() {
        let d = repo_on_branch("feature/x");
        let p = d.path();
        std::fs::write(p.join("helper.py"), "X = 1\n").unwrap();
        std::fs::write(p.join("test_a.py"), "X = 2\n").unwrap();
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Reader)];
        let mut cfg = cfg_default();
        cfg.run_full_on_default_branch = true;
        let sc = scan(p, &adapters, &cfg, None).unwrap();
        let b = Baseline::Git { changed: vec!["helper.py".into()], deleted: vec![], ancestors: vec![], label: "t".into(), merge_base: "HEAD".into() };
        let sel = select(&sc, &adapters, &cfg, &b, &[], None, Tier::Static).unwrap();
        assert!(sel.adapters[0].full.is_none() && sel.adapters[0].selected.is_empty(), "{:?}", sel.adapters[0]);
    }
}

#[cfg(test)]
mod parallel_tests {
    use super::in_parallel;

    #[test]
    fn in_parallel_keeps_the_order_and_passes_a_panic_on() {
        let items: Vec<usize> = (0..1000).collect();
        assert_eq!(in_parallel(&items, |i| i * 2), items.iter().map(|i| i * 2).collect::<Vec<_>>());
        assert!(in_parallel(&[] as &[usize], |i| *i).is_empty());
        assert!(std::panic::catch_unwind(|| in_parallel(&items, |i| assert!(*i != 700))).is_err());
    }
}
