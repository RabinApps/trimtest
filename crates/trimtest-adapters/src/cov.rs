//! Parsers for the coverage formats each ecosystem emits. Every parser reduces its format to
//! "which source files did this process execute", which is all the recorded tier needs.
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Directories that are never source, wherever they are.
const EXCLUDED: &[&str] = &["node_modules", ".trimtest", ".build", ".git", ".dart_tool", ".venv", "site-packages", "__pycache__", "Pods", "DerivedData"];

/// `target` and `venv` are build output only when a marker says so; a real package may carry
/// those names (`com/acme/target/Foo.java`, `app/venv/__init__.py`).
fn is_build_output(abs_root: &Path, rel_dir: &Path, name: &str) -> bool {
    let dir = abs_root.join(rel_dir);
    match name {
        "target" => ["Cargo.toml", "pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle"].iter().any(|m| dir.join(m).exists()),
        "venv" => dir.join(name).join("pyvenv.cfg").exists(),
        _ => false,
    }
}

/// Convert a path from a coverage report to a repo-relative path. Relative inputs are
/// resolved against `base`. Returns `None` for files outside the repo or in vendored dirs.
pub fn to_repo_rel(abs_root: &Path, base: &Path, raw: &str) -> Option<String> {
    let windows = cfg!(windows);
    let (root_s, base_s) = (abs_root.to_string_lossy(), base.to_string_lossy());
    let s = locate_in_root(&root_s, &base_s, raw, windows)
        // A symlink or an 8.3 short name (`RUNNER~1`) spells the same file differently: let the OS resolve it.
        .or_else(|| {
            let full = absolute_form(&base_s, raw, windows);
            let c = dunce::canonicalize(&full).ok()?;
            strip_root(&normalize_path(&root_s, windows), &normalize_path(&c.to_string_lossy(), windows), windows)
        })?;
    if s.is_empty() || s.split('/').any(|c| EXCLUDED.contains(&c)) {
        return None;
    }
    let comps: Vec<&str> = s.split('/').collect();
    for (i, c) in comps.iter().enumerate() {
        if matches!(*c, "target" | "venv") && is_build_output(abs_root, Path::new(&comps[..i].join("/")), c) {
            return None;
        }
    }
    Some(s)
}

/// The repo-relative form of a reported path, from strings alone (no file system), under the path rules
/// of the given platform. `None` when it is not under `root`. Exposed so Windows inputs are testable on
/// every host.
pub fn locate_in_root(root: &str, base: &str, raw: &str, windows: bool) -> Option<String> {
    strip_root(&normalize_path(root, windows), &absolute_form(base, raw, windows), windows)
}

/// `file://` URLs, percent escapes, drive letters, UNC and verbatim (`\\?\`) prefixes reduced to one
/// absolute, `/`-separated path. Relative inputs are joined onto `base`.
fn absolute_form(base: &str, raw: &str, windows: bool) -> String {
    let had_scheme = raw.starts_with("file://");
    let rest = raw.strip_prefix("file://").unwrap_or(raw);
    let mut p = percent_decode(rest);
    if windows {
        // file:///C:/x -> /C:/x -> C:/x ; file://server/share/x -> //server/share/x
        if had_scheme {
            let b = p.as_bytes();
            if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
                p.remove(0);
            } else if !p.starts_with('/') {
                p = format!("//{p}");
            }
        }
    }
    let p = normalize_path(&p, windows);
    if is_absolute(&p, windows) {
        lexical(&p)
    } else {
        lexical(&format!("{}/{}", normalize_path(base, windows).trim_end_matches('/'), p))
    }
}

/// Where the source map named by `smu` sits for a script loaded from a `file://` URL: next to the script.
/// Goes through `absolute_form` so `file:///C:/x/app.js` becomes `C:/x/app.js` on Windows, not `/C:/x/app.js`.
fn sibling_map_path(script_url: &str, smu: &str, windows: bool) -> Option<String> {
    if !script_url.starts_with("file://") {
        return None;
    }
    let path = absolute_form("", script_url.split('?').next().unwrap_or(""), windows);
    let dir = path.rsplit_once('/')?.0;
    Some(format!("{}/{}", dir, percent_decode(smu.split('?').next().unwrap_or(""))))
}

/// Separators to `/` and verbatim prefixes removed (Windows only; on Unix a backslash is a filename character).
fn normalize_path(s: &str, windows: bool) -> String {
    if !windows {
        return s.to_string();
    }
    let s = s.replace('\\', "/");
    if let Some(unc) = s.strip_prefix("//?/UNC/") {
        format!("//{unc}")
    } else if let Some(rest) = s.strip_prefix("//?/") {
        rest.to_string()
    } else {
        s
    }
}

fn has_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
}

fn is_absolute(s: &str, windows: bool) -> bool {
    s.starts_with('/') || (windows && has_drive(s))
}

/// Resolve `.` and `..` without touching the file system, keeping the drive or UNC prefix.
fn lexical(s: &str) -> String {
    let (prefix, rest) = if let Some(r) = s.strip_prefix("//") {
        ("//", r)
    } else if has_drive(s) {
        (&s[..3], &s[3..])
    } else if let Some(r) = s.strip_prefix('/') {
        ("/", r)
    } else {
        ("", s)
    };
    let mut parts: Vec<&str> = Vec::new();
    for c in rest.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("{prefix}{}", parts.join("/"))
}

/// The part of `full` below `root` (both normalised). Windows paths compare case-insensitively, because
/// drive letters and directory names often differ in case between a tool's report and the real path.
fn strip_root(root: &str, full: &str, windows: bool) -> Option<String> {
    let root = root.trim_end_matches('/');
    let (r, f) = if windows { (root.to_ascii_lowercase(), full.to_ascii_lowercase()) } else { (root.to_string(), full.to_string()) };
    if f == r {
        return Some(String::new());
    }
    if f.starts_with(&r) && f.as_bytes().get(r.len()) == Some(&b'/') {
        return Some(full[r.len() + 1..].to_string());
    }
    None
}

/// A V8 script URL or report path that names a file on disk (not `node:internal/...`).
fn names_a_file(url: &str) -> bool {
    url.starts_with("file://") || url.starts_with('/') || (url.len() >= 3 && url.as_bytes()[0].is_ascii_alphabetic() && url.as_bytes()[1] == b':' && matches!(url.as_bytes()[2], b'/' | b'\\'))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        // `get`, not an index: the two bytes after `%` can end inside a character.
        if let Some(v) = s.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// A coverage file that stops short (empty or truncated): the process writing it died first. What it would have
/// reported is unknown, so the measurement as a whole cannot be used.
#[derive(Debug)]
pub struct IncompleteCoverage(pub std::path::PathBuf);

impl std::fmt::Display for IncompleteCoverage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is incomplete", self.0.display())
    }
}

impl std::error::Error for IncompleteCoverage {}

/// The test ran, but the measurement does not show all it did. Measuring again would not help.
#[derive(Debug)]
pub struct NotMeasured(pub String);

impl std::fmt::Display for NotMeasured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotMeasured {}

/// Raw V8 coverage (`NODE_V8_COVERAGE` directory of `coverage-*.json`): for every script that ran,
/// the names of its functions (called or not). Several processes may report the same script, so
/// names that ran in any of them count as ran.
pub fn v8_scripts(dir: &Path) -> Result<BTreeMap<String, trimtest_core::FuncNames>> {
    let mut out: BTreeMap<String, trimtest_core::FuncNames> = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return Ok(out) };
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let v: serde_json::Value = match serde_json::from_str(&std::fs::read_to_string(&path)?) {
            Ok(v) => v,
            Err(e) if e.is_eof() => return Err(IncompleteCoverage(path).into()),
            Err(e) => return Err(e).with_context(|| format!("parsing {}", path.display())),
        };
        for script in v["result"].as_array().into_iter().flatten() {
            let Some(url) = script["url"].as_str() else { continue };
            if !names_a_file(url) {
                continue;
            }
            let funcs = script["functions"].as_array().cloned().unwrap_or_default();
            let ran = funcs.iter().any(|f| f["ranges"].as_array().into_iter().flatten().any(|r| r["count"].as_u64().unwrap_or(0) > 0));
            if !ran {
                continue;
            }
            let entry = out.entry(url.split('?').next().unwrap_or(url).to_string()).or_default();
            entry.outer.push(outer_functions(&funcs));
            for f in &funcs {
                let name = f["functionName"].as_str().unwrap_or("");
                if name.is_empty() {
                    continue;
                }
                entry.all.insert(name.to_string());
                if f["ranges"][0]["count"].as_u64().unwrap_or(0) > 0 {
                    entry.ran.insert(name.to_string());
                }
            }
        }
    }
    Ok(out)
}

/// The functions at depth 1 and 2 of a script (depth 0 is the script itself), in source order: (depth, name, called).
fn outer_functions(funcs: &[serde_json::Value]) -> Vec<(u8, String, bool)> {
    let mut spans: Vec<(u64, u64, &str, bool)> = funcs
        .iter()
        .filter_map(|f| {
            let r = &f["ranges"][0];
            Some((r["startOffset"].as_u64()?, r["endOffset"].as_u64()?, f["functionName"].as_str().unwrap_or(""), r["count"].as_u64().unwrap_or(0) > 0))
        })
        .collect();
    spans.sort_by_key(|&(start, end, ..)| (start, std::cmp::Reverse(end)));
    let mut open: Vec<u64> = Vec::new();
    let mut out = Vec::new();
    for (start, end, name, called) in spans {
        while open.last().is_some_and(|&e| e <= start) {
            open.pop();
        }
        if let depth @ 1..=2 = open.len() {
            out.push((depth as u8, name.to_string(), called));
        }
        open.push(end);
    }
    out
}

/// coverage.py `json` report: measured files and their executed lines.
pub fn coveragepy_lines(text: &str) -> Result<BTreeMap<String, BTreeSet<u32>>> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    let mut out = BTreeMap::new();
    for (file, data) in v["files"].as_object().into_iter().flatten() {
        let lines: BTreeSet<u32> = data["executed_lines"].as_array().into_iter().flatten().filter_map(|l| l.as_u64()).map(|l| l as u32).collect();
        out.insert(file.clone(), lines);
    }
    Ok(out)
}

/// llvm-cov export JSON (`cargo llvm-cov --json`): (filename, covered lines, instrumentable lines).
pub fn llvm_cov_files(text: &str) -> Result<Vec<(String, u64, u64)>> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    let mut out = Vec::new();
    for d in v["data"].as_array().into_iter().flatten() {
        for f in d["files"].as_array().into_iter().flatten() {
            if let Some(name) = f["filename"].as_str() {
                let lines = &f["summary"]["lines"];
                out.push((name.to_string(), lines["covered"].as_u64().unwrap_or(0), lines["count"].as_u64().unwrap_or(0)));
            }
        }
    }
    Ok(out)
}

/// `(filename, executed lines, covered, instrumentable)`.
pub type LineCoverage = (String, BTreeSet<u32>, u64, u64);

/// llvm-cov export JSON with line detail: `(filename, executed lines, covered, instrumentable)`. A segment
/// `[line, col, count, hasCount, isRegionEntry, isGapRegion]` holds from its line to the next segment's line;
/// that next line is counted too, because the next region may start mid-line. Over-counting executed lines only
/// ever selects more tests.
pub fn llvm_cov_segments(text: &str) -> Result<Vec<LineCoverage>> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    let mut out = Vec::new();
    for d in v["data"].as_array().into_iter().flatten() {
        for f in d["files"].as_array().into_iter().flatten() {
            let Some(name) = f["filename"].as_str() else { continue };
            let lines = &f["summary"]["lines"];
            let segs: Vec<&Vec<serde_json::Value>> = f["segments"].as_array().into_iter().flatten().filter_map(|s| s.as_array()).collect();
            let mut executed = BTreeSet::new();
            for (i, s) in segs.iter().enumerate() {
                let line = s.first().and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                let count = s.get(2).and_then(|x| x.as_u64()).unwrap_or(0);
                let has_count = s.get(3).and_then(|x| x.as_bool()).unwrap_or(false);
                let gap = s.get(5).and_then(|x| x.as_bool()).unwrap_or(false);
                if line == 0 || count == 0 || !has_count || gap {
                    continue;
                }
                let end = segs.get(i + 1).and_then(|n| n.first()).and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(line).max(line);
                executed.extend(line..=end);
            }
            out.push((name.to_string(), executed, lines["covered"].as_u64().unwrap_or(0), lines["count"].as_u64().unwrap_or(0)));
        }
    }
    Ok(out)
}

/// lcov (`flutter test --coverage`): `(file, executed lines, instrumented lines)` per `SF:` record.
pub fn lcov_files(text: &str) -> Vec<(String, BTreeSet<u32>, usize)> {
    let mut out = Vec::new();
    let mut cur: Option<(String, BTreeSet<u32>, usize)> = None;
    for line in text.lines() {
        if let Some(f) = line.strip_prefix("SF:") {
            cur = Some((f.trim().to_string(), BTreeSet::new(), 0));
        } else if let Some(da) = line.strip_prefix("DA:") {
            if let (Some(c), Some((nr, hits))) = (cur.as_mut(), da.split_once(',')) {
                if let Ok(nr) = nr.trim().parse::<u32>() {
                    c.2 += 1;
                    // `DA:line,hits[,checksum]`
                    if hits.split(',').next().and_then(|h| h.trim().parse::<u64>().ok()).unwrap_or(0) > 0 {
                        c.1.insert(nr);
                    }
                }
            }
        } else if line.trim() == "end_of_record" {
            out.extend(cur.take());
        }
    }
    out
}

/// Dart VM coverage JSON (`dart test --coverage=DIR`): `(source URI, executed lines, instrumented lines)`.
/// `hits` is a flat list of `line, count` pairs.
pub fn dart_vm_coverage(text: &str) -> Result<Vec<(String, BTreeSet<u32>, usize)>> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    let mut out = Vec::new();
    for e in v["coverage"].as_array().into_iter().flatten() {
        let Some(source) = e["source"].as_str() else { continue };
        let hits: Vec<u64> = e["hits"].as_array().into_iter().flatten().filter_map(|h| h.as_u64()).collect();
        let mut covered = BTreeSet::new();
        // `hits` is a flat `[line, count, line, count, ...]` list.
        for (line, count) in hits.iter().step_by(2).zip(hits.iter().skip(1).step_by(2)) {
            if *count > 0 {
                covered.insert(*line as u32);
            }
        }
        out.push((source.to_string(), covered, hits.len() / 2));
    }
    Ok(out)
}

/// Blocks of a Go cover profile per file: `(start line, end line, count)` from `name.go:L1.C1,L2.C2 numStmt count`.
pub fn go_cover_blocks(text: &str) -> BTreeMap<String, Vec<(u32, u32, u64)>> {
    let mut files: BTreeMap<String, Vec<(u32, u32, u64)>> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.starts_with("mode:")) {
        let mut parts = line.rsplitn(3, ' ');
        let (Some(count), Some(_stmts), Some(loc)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let Some((name, range)) = loc.rsplit_once(':') else { continue };
        let Some((from, to)) = range.split_once(',') else { continue };
        let row = |p: &str| p.split('.').next().and_then(|r| r.parse::<u32>().ok());
        let (Some(l1), Some(l2), Ok(count)) = (row(from), row(to), count.trim().parse::<u64>()) else { continue };
        files.entry(name.to_string()).or_default().push((l1, l2.max(l1), count));
    }
    files
}

/// One `<sourcefile>` of a JaCoCo XML report.
#[derive(Debug, PartialEq)]
pub struct JacocoFile {
    /// Package path with `/` separators (`app/model`).
    pub package: String,
    pub name: String,
    pub covered: BTreeSet<u32>,
    /// Number of instrumentable lines.
    pub total: usize,
}

/// Parse a JaCoCo XML report (`<package name=..><sourcefile name=..><line nr ci/>`).
pub fn jacoco_xml(text: &str) -> Result<Vec<JacocoFile>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(text);
    let mut out: Vec<JacocoFile> = Vec::new();
    let mut package = String::new();
    let mut cur: Option<JacocoFile> = None;
    let attr = |e: &quick_xml::events::BytesStart, key: &str| -> Option<String> {
        e.attributes().flatten().find(|a| a.key.as_ref() == key).and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.to_string()))
    };
    loop {
        match reader.read_event().context("parsing JaCoCo XML")? {
            Event::Start(e) | Event::Empty(e) => match e.name().as_ref() {
                "package" => package = attr(&e, "name").unwrap_or_default(),
                "sourcefile" => cur = Some(JacocoFile { package: package.clone(), name: attr(&e, "name").unwrap_or_default(), covered: BTreeSet::new(), total: 0 }),
                "line" => {
                    if let Some(f) = cur.as_mut() {
                        f.total += 1;
                        let nr = attr(&e, "nr").and_then(|v| v.parse::<u32>().ok());
                        let ci = attr(&e, "ci").and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
                        if let (Some(nr), true) = (nr, ci > 0) {
                            f.covered.insert(nr);
                        }
                    }
                }
                _ => {}
            },
            Event::End(e) if e.name().as_ref() == "sourcefile" => {
                if let Some(f) = cur.take() {
                    out.push(f);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

// ---- Browser (Playwright) coverage -------------------------------------------------------------

/// One executed script as the Playwright hook reports it.
#[derive(Debug, Default, Clone)]
pub struct PwScript {
    pub url: String,
    pub source_mapping_url: Option<String>,
    /// The source map's text, when the hook could fetch it from a dev server.
    pub source_map_text: Option<String>,
    /// The script's functions by name, unless they are not the source's names (minified).
    pub funcs: Option<trimtest_core::FuncNames>,
}

/// What one page executed.
#[derive(Debug, Default, Clone)]
pub struct PwPage {
    pub page_urls: Vec<String>,
    pub scripts: Vec<PwScript>,
}

/// Everything the hook wrote for one spec file.
#[derive(Debug, Default)]
pub struct PwOutput {
    pub pages: Vec<PwPage>,
    /// A page could not be measured (not Chromium, coverage already in use, hook not installed).
    pub unsupported: bool,
    /// A page was still being measured when the worker went away.
    pub incomplete: bool,
    /// The app started a web or service worker, whose scripts the page measurement does not see.
    pub worker: bool,
    /// What the test worker itself executed: script URL to its functions. `None` when a worker went away unread.
    pub node: Option<BTreeMap<String, trimtest_core::FuncNames>>,
}

/// `[[name, called], ...]` as the hook writes a script's functions.
fn hook_functions(v: &serde_json::Value) -> Option<trimtest_core::FuncNames> {
    let mut out = trimtest_core::FuncNames::default();
    for f in v.as_array()? {
        let name = f[0].as_str().unwrap_or("");
        if name.is_empty() {
            continue;
        }
        out.all.insert(name.to_string());
        if f[1].as_bool() != Some(false) {
            out.ran.insert(name.to_string());
        }
    }
    Some(out)
}

pub fn playwright_output(dir: &Path) -> Result<PwOutput> {
    let mut out = PwOutput::default();
    let Ok(rd) = std::fs::read_dir(dir) else { return Ok(out) };
    let mut paths: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|x| x.to_str()) == Some("json")).collect();
    paths.sort();
    let (mut started, mut read) = (0usize, 0usize);
    let mut node: BTreeMap<String, trimtest_core::FuncNames> = BTreeMap::new();
    for path in paths {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?).with_context(|| format!("parsing {}", path.display()))?;
        let text = |x: &serde_json::Value| x.as_str().map(String::from);
        if name.starts_with("mark-") {
            match v["mark"].as_str() {
                Some("unsupported") => out.unsupported = true,
                Some("incomplete") => out.incomplete = true,
                Some("worker") => out.worker = true,
                Some("node") => started += 1,
                _ => {}
            }
        } else if name.starts_with("node-") {
            read += 1;
            for s in v["scripts"].as_array().into_iter().flatten() {
                if let (Some(url), Some(names)) = (s["url"].as_str(), hook_functions(&s["functions"])) {
                    let e = node.entry(url.to_string()).or_default();
                    e.ran.extend(names.ran);
                    e.all.extend(names.all);
                }
            }
        } else if name.starts_with("page-") {
            out.pages.push(PwPage {
                page_urls: v["pageUrls"].as_array().into_iter().flatten().filter_map(text).collect(),
                scripts: v["scripts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| {
                        Some(PwScript { url: text(&s["url"])?, source_mapping_url: text(&s["sourceMappingURL"]), source_map_text: text(&s["sourceMapText"]), funcs: hook_functions(&s["functions"]) })
                    })
                    .collect(),
            });
        }
    }
    out.node = (started > 0 && started == read).then_some(node);
    Ok(out)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct BrowserFiles {
    pub files: BTreeSet<String>,
    /// First-party scripts ran that cannot be traced to repository files: the result is incomplete.
    pub unmapped: bool,
    /// The URLs that made it so (for the log).
    pub untraced: Vec<String>,
    /// The functions of the scripts each file is part of.
    pub funcs: BTreeMap<String, trimtest_core::FuncNames>,
    /// Files that are part of a script whose function names are not known.
    pub unnamed: BTreeSet<String>,
}

/// Where a script URL or source-map `sources` entry points.
enum Source {
    File(String),
    /// A relative path that several repository files end with: all of them count.
    Many(Vec<String>),
    /// A dependency or a file outside the repository.
    Vendor,
    /// Bundler runtime, dev-server client, virtual module.
    Virtual,
    Missing,
}

/// Output directories: a script found only there says nothing about the sources it was built from.
const BUILD_DIRS: &[&str] = &["dist", "build", "out", ".next", ".output", ".nuxt", ".svelte-kit", "coverage", "storybook-static"];
/// Folders a static server commonly serves from.
const STATIC_DIRS: &[&str] = &["public", "static", "assets", "www", "src"];

fn has_scheme(s: &str) -> bool {
    s.find("://").map(|i| i > 0 && s[..i].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))).unwrap_or(false)
}

/// `/a/./b/../c` to `/a/c`, keeping a leading `/`.
fn norm_url_path(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    let j = parts.join("/");
    if p.starts_with('/') {
        format!("/{j}")
    } else {
        j
    }
}

/// Resolve one script URL or source-map source to a repository file. `base` is the URL of the script the
/// source belongs to (relative sources resolve against it). `probe_static` also tries the folders a
/// static server serves from (for the script URL itself).
fn resolve_source(abs_root: &Path, project: &Path, finder: &Finder, base: &str, src: &str, probe_static: bool) -> Source {
    let mut s = src.to_string();
    if let Some(i) = s.rfind('!') {
        s = s[i + 1..].to_string();
    }
    if let Some(i) = s.find('?') {
        s.truncate(i);
    }
    if has_scheme(&s) {
        let i = s.find("://").unwrap_or(0);
        let (scheme, rest) = (s[..i].to_ascii_lowercase(), s[i + 3..].to_string());
        s = match scheme.as_str() {
            "file" => rest,
            "http" | "https" => rest.find('/').map(|j| rest[j..].to_string()).unwrap_or_default(),
            "chrome-extension" | "chrome" | "devtools" | "about" | "extensions" | "node" => return Source::Virtual,
            // webpack://namespace/./src/a.ts, webpack:///./src/a.ts, turbopack:///[project]/src/a.ts
            _ => match rest.strip_prefix('/') {
                Some(r) => r.to_string(),
                None => rest.find('/').map(|j| rest[j + 1..].to_string()).unwrap_or_default(),
            },
        };
    }
    s = percent_decode(&s);
    if let Some(r) = s.strip_prefix("/@fs/") {
        s = format!("/{r}");
    }
    if s.starts_with("/@") || s.starts_with("@vite/") || s.starts_with("/__vite") || s.starts_with("/__webpack") {
        return Source::Virtual;
    }
    while s.starts_with('(') {
        match s.find(")/") {
            Some(i) => s = s[i + 2..].to_string(),
            None => break,
        }
    }
    if let Some(r) = s.strip_prefix("[project]/") {
        s = r.to_string();
    }
    if s.is_empty()
        || s.contains('\0')
        || s.contains("<anonymous>")
        || s.starts_with("webpack/")
        || s.contains("/webpack/runtime")
        || s.contains("webpack/bootstrap")
        || s.contains("(webpack)")
        || s.starts_with("external ")
        || s.starts_with("virtual:")
        || s.starts_with("vite/")
        || s.contains("browser-external")
    {
        return Source::Virtual;
    }
    let windows_abs = s.len() >= 3 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' && matches!(s.as_bytes()[2], b'/' | b'\\');
    let stripped = {
        let mut t = s.trim_start_matches('/');
        loop {
            if let Some(r) = t.strip_prefix("./") {
                t = r;
            } else if let Some(r) = t.strip_prefix("../") {
                t = r;
            } else {
                break;
            }
        }
        t.to_string()
    };
    let mut cands: Vec<std::path::PathBuf> = Vec::new();
    // A path relative to a server root the repository layout does not reveal (Vite's `root: 'test/browser'`).
    let mut suffix = stripped.clone();
    if s.starts_with('/') || windows_abs {
        cands.push(std::path::PathBuf::from(&s));
    } else if let Some(bi) = base.find("://") {
        // Relative to the script that carries the map.
        let (scheme, rest) = (&base[..bi], &base[bi + 3..]);
        let bpath = if scheme == "file" { rest.split('?').next().unwrap_or("").to_string() } else { rest.find('/').map(|j| rest[j..].split('?').next().unwrap_or("").to_string()).unwrap_or_default() };
        let dir = bpath.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default();
        let joined = norm_url_path(&format!("{}/{}", percent_decode(&dir), s));
        if scheme == "file" {
            cands.push(std::path::PathBuf::from(&joined));
        } else if let Some(r) = joined.strip_prefix("/@fs/") {
            cands.push(std::path::PathBuf::from(if r.as_bytes().get(1) == Some(&b':') { r.to_string() } else { format!("/{r}") }));
        } else {
            cands.push(project.join(joined.trim_start_matches('/')));
            cands.push(abs_root.join(joined.trim_start_matches('/')));
            suffix = joined.trim_start_matches('/').to_string();
        }
    }
    if !stripped.is_empty() {
        cands.push(project.join(&stripped));
        cands.push(abs_root.join(&stripped));
        if probe_static {
            for d in STATIC_DIRS {
                cands.push(project.join(d).join(&stripped));
            }
        }
    }
    for c in cands {
        let c = std::path::PathBuf::from(lexical(&c.to_string_lossy().replace('\\', "/")));
        if !c.is_file() {
            continue;
        }
        let rel = match to_repo_rel(abs_root, abs_root, &c.to_string_lossy()) {
            Some(r) => Some(r),
            // A workspace package is linked into node_modules: follow the link to the real file.
            // The repository root itself may be reached through a symlink (`/var` -> `/private/var`), so the real
            // file is compared with the real root as well.
            None => dunce::canonicalize(&c).ok().and_then(|real| {
                let real_root = dunce::canonicalize(abs_root).unwrap_or_else(|_| abs_root.to_path_buf());
                to_repo_rel(&real_root, &real_root, &real.to_string_lossy()).or_else(|| to_repo_rel(abs_root, abs_root, &real.to_string_lossy()))
            }),
        };
        match rel {
            Some(r) if probe_static && BUILD_DIRS.contains(&r.split('/').next().unwrap_or("")) => continue,
            Some(r) => return Source::File(r),
            None => return Source::Vendor,
        }
    }
    if s.contains("node_modules/") {
        return Source::Vendor;
    }
    // Only a path that names a file (has an extension) is searched for. Matching too many files only
    // selects more tests.
    let named = suffix.rsplit('/').next().map(|n| n.contains('.')).unwrap_or(false);
    if named {
        let hits = finder.ending_with(&suffix);
        if hits.len() == 1 {
            return Source::File(hits[0].clone());
        } else if !hits.is_empty() {
            return Source::Many(hits);
        }
    }
    Source::Missing
}

/// Lazily lists the repository's files, for suffix lookups.
struct Finder<'a> {
    root: &'a Path,
    files: std::cell::OnceCell<Vec<String>>,
}

impl<'a> Finder<'a> {
    fn new(root: &'a Path) -> Self {
        Finder { root, files: std::cell::OnceCell::new() }
    }

    fn ending_with(&self, suffix: &str) -> Vec<String> {
        let files = self.files.get_or_init(|| {
            let mut out = Vec::new();
            let walk = ignore::WalkBuilder::new(self.root).hidden(false).filter_entry(|e| !EXCLUDED.contains(&e.file_name().to_string_lossy().as_ref())).build();
            for e in walk.flatten().filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false)) {
                if let Ok(rel) = e.path().strip_prefix(self.root) {
                    let rel = rel.to_string_lossy().replace('\\', "/");
                    if !BUILD_DIRS.contains(&rel.split('/').next().unwrap_or("")) {
                        out.push(rel);
                    }
                }
                if out.len() >= 200_000 {
                    break;
                }
            }
            out
        });
        let tail = format!("/{suffix}");
        files.iter().filter(|f| f.as_str() == suffix || f.ends_with(&tail)).cloned().collect()
    }
}

fn url_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("blob:").unwrap_or(url);
    let rest = rest.strip_prefix("http://").or_else(|| rest.strip_prefix("https://"))?;
    let auth = rest.split(['/', '?', '#']).next()?;
    let host = auth.rsplit('@').next()?;
    let host = if let Some(v6) = host.strip_prefix('[') { v6.split(']').next()?.to_string() } else { host.split(':').next()?.to_string() };
    Some(host.to_ascii_lowercase())
}

fn flag(out: &mut BrowserFiles, url: &str) {
    out.unmapped = true;
    if out.untraced.len() < 5 {
        out.untraced.push(url.chars().take(160).collect());
    }
}

fn first_party(host: &str, page_hosts: &BTreeSet<String>) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0") || page_hosts.contains(host)
}

/// Repository files behind the scripts the browser executed. Scripts that are not ours (CDN libraries,
/// browser internals, `node_modules`) are ignored. A first-party script that cannot be traced sets
/// `unmapped` instead of vanishing: the caller then treats the test as depending on everything.
pub fn browser_files(abs_root: &Path, project: &Path, pages: &[PwPage]) -> BrowserFiles {
    let mut out = BrowserFiles::default();
    let hosts: BTreeSet<String> = pages.iter().flat_map(|p| p.page_urls.iter()).filter_map(|u| url_host(u)).collect();
    let finder = Finder::new(abs_root);
    for page in pages {
        // A document loaded from disk is a repo file too (inline scripts, markup).
        for u in page.page_urls.iter().filter(|u| u.starts_with("file://")) {
            if let Some(rel) = to_repo_rel(abs_root, abs_root, u) {
                if abs_root.join(&rel).is_file() {
                    out.files.insert(rel);
                }
            }
        }
        // A document served over http is a repository file too, when it can be found (inline scripts, markup).
        for u in page.page_urls.iter().filter(|u| url_host(u).is_some() && !u.starts_with("blob:")) {
            let path = u.split(['?', '#']).next().unwrap_or(u);
            if !path.ends_with('/') && path.rsplit('/').next().map(|n| n.contains('.')).unwrap_or(false) {
                match resolve_source(abs_root, project, &finder, u, u, true) {
                    Source::File(f) => {
                        out.files.insert(f);
                    }
                    Source::Many(fs) => out.files.extend(fs),
                    _ => {}
                }
            }
        }
        for sc in &page.scripts {
            let lower = sc.url.to_ascii_lowercase();
            let scheme = lower.split(':').next().unwrap_or("");
            match scheme {
                "chrome-extension" | "chrome" | "devtools" | "about" | "extensions" | "moz-extension" | "chrome-untrusted" => continue,
                "http" | "https" => {
                    if !url_host(&sc.url).map(|h| first_party(&h, &hosts)).unwrap_or(false) {
                        continue;
                    }
                }
                "blob" => {
                    if url_host(&sc.url).map(|h| first_party(&h, &hosts)).unwrap_or(true) {
                        flag(&mut out, &sc.url);
                    }
                    continue;
                }
                "data" => {
                    flag(&mut out, &sc.url);
                    continue;
                }
                _ => {}
            }
            match trace_script(abs_root, project, &finder, sc) {
                Some(files) => {
                    for f in files {
                        match &sc.funcs {
                            Some(names) => {
                                let e = out.funcs.entry(f.clone()).or_default();
                                e.ran.extend(names.ran.iter().cloned());
                                e.all.extend(names.all.iter().cloned());
                            }
                            None => {
                                out.unnamed.insert(f.clone());
                            }
                        }
                        out.files.insert(f);
                    }
                }
                // An inline script of a document: the document's markup is not code we could trace anyway
                // (a server rendered it), and its own files were added above.
                None if page.page_urls.iter().any(|u| u.split(['?', '#']).next() == sc.url.split(['?', '#']).next()) => {}
                None => flag(&mut out, &sc.url),
            }
        }
    }
    out
}

/// The repository files one script was built from, or `None` when that cannot be told.
fn trace_script(abs_root: &Path, project: &Path, finder: &Finder, sc: &PwScript) -> Option<Vec<String>> {
    // A dev server's own scripts (`/@vite/client`, `/@react-refresh`) say nothing about the project, and
    // their maps list bare names that point nowhere.
    if matches!(resolve_source(abs_root, project, finder, "", &sc.url, true), Source::Virtual) {
        return Some(vec![]);
    }
    let map_text = sc.source_map_text.clone().or_else(|| {
        let smu = sc.source_mapping_url.as_deref()?;
        if smu.starts_with("data:") {
            return decode_data_uri(smu);
        }
        std::fs::read_to_string(sibling_map_path(&sc.url, smu, cfg!(windows))?).ok()
    });
    if let Some(sources) = map_text.as_deref().and_then(source_map_sources) {
        let mut files = Vec::new();
        for src in &sources {
            match resolve_source(abs_root, project, finder, &sc.url, src, false) {
                Source::File(f) => files.push(f),
                Source::Many(fs) => files.extend(fs),
                Source::Vendor | Source::Virtual => {}
                Source::Missing => return None,
            }
        }
        return Some(files);
    }
    match resolve_source(abs_root, project, finder, &sc.url, &sc.url, true) {
        Source::File(f) => Some(vec![f]),
        Source::Many(fs) => Some(fs),
        Source::Vendor | Source::Virtual => Some(vec![]),
        Source::Missing => None,
    }
}

/// The `sources` of a source map (index maps included), with `sourceRoot` applied.
pub fn source_map_sources(text: &str) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) -> bool {
        if let Some(sections) = v["sections"].as_array() {
            return sections.iter().fold(false, |any, s| walk(&s["map"], out) | any);
        }
        let Some(sources) = v["sources"].as_array() else { return false };
        let root = v["sourceRoot"].as_str().unwrap_or("");
        for s in sources.iter().filter_map(|s| s.as_str()) {
            let rooted = !root.is_empty() && !s.starts_with('/') && !s.contains("://");
            out.push(if rooted { format!("{}/{}", root.trim_end_matches('/'), s) } else { s.to_string() });
        }
        true
    }
    let mut out = Vec::new();
    walk(&v, &mut out).then_some(out)
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in s.bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'=') {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The payload of a `data:` URI (base64 or percent-encoded).
pub fn decode_data_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("data:")?;
    let (head, body) = rest.split_once(',')?;
    if head.split(';').any(|p| p.eq_ignore_ascii_case("base64")) {
        String::from_utf8(base64_decode(body)?).ok()
    } else {
        Some(percent_decode(body))
    }
}

// ---- Ruby, PHP, .NET, Bun, Deno ------------------------------------------------------------------

/// Every file of the project (repo-relative, `/`-separated), cached per root: the recorded tiers that
/// cannot see data files or statement-less sources enumerate them once per `record` run, not once per test.
pub fn project_files(abs_root: &Path) -> std::sync::Arc<Vec<String>> {
    use std::sync::{Arc, Mutex, OnceLock};
    type Cache = Mutex<BTreeMap<std::path::PathBuf, Arc<Vec<String>>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().ok().and_then(|c| c.get(abs_root).cloned()) {
        return v;
    }
    let mut out: Vec<String> = Vec::new();
    let mut stack = vec![abs_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().to_string();
            if ft.is_dir() {
                if !EXCLUDED.contains(&name.as_str()) {
                    stack.push(e.path());
                }
            } else if ft.is_file() {
                if let Some(k) = trimtest_core::adapter::to_key(abs_root, &e.path()) {
                    out.push(k);
                }
            }
            if out.len() > 500_000 {
                break;
            }
        }
    }
    out.sort();
    let v = Arc::new(out);
    if let Ok(mut c) = cache.lock() {
        c.insert(abs_root.to_path_buf(), v.clone());
    }
    v
}

/// Files a measurement tool cannot attribute: every project file whose extension is not in `code`, plus the
/// code files for which `inert(rel, source)` says a load leaves no trace in the report. Only the opaque
/// files a test statically depends on are kept, so listing too many costs precision, never soundness.
/// Cached per `(root, kind)`: the answer is the same for every test of one `record` run.
pub fn untraceable_files(abs_root: &Path, kind: &'static str, code: &[&str], inert: &dyn Fn(&str, &str) -> bool) -> std::sync::Arc<BTreeSet<String>> {
    use std::sync::{Arc, Mutex, OnceLock};
    type Cache = Mutex<BTreeMap<(std::path::PathBuf, &'static str), Arc<BTreeSet<String>>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key = (abs_root.to_path_buf(), kind);
    if let Some(v) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return v;
    }
    let mut out = BTreeSet::new();
    for f in project_files(abs_root).iter() {
        let x = f.rsplit_once('.').map(|(_, x)| x).unwrap_or("");
        if !code.contains(&x) || std::fs::read_to_string(abs_root.join(f)).map(|s| inert(f, &s)).unwrap_or(true) {
            out.insert(f.clone());
        }
    }
    let v = Arc::new(out);
    if let Ok(mut c) = cache.lock() {
        c.insert(key, v.clone());
    }
    v
}

/// The per-process files a Ruby/PHP hook wrote into `dir` (`<prefix><pid><suffix>`), contents in name order.
pub fn hook_outputs(dir: &Path, prefix: &str, suffix: &str) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            let pid = n.strip_prefix(prefix)?.strip_suffix(suffix)?.to_string();
            Some((pid, std::fs::read_to_string(e.path()).unwrap_or_default()))
        })
        .collect();
    v.sort();
    v
}

/// What the Ruby hook dumps at exit: one `path<TAB>1,5,9` line per loaded file (the lines that ran).
/// A file that was loaded but ran nothing has an empty list and still counts as loaded.
pub fn ruby_coverage_tsv(text: &str) -> BTreeMap<String, BTreeSet<u32>> {
    let mut out: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    for line in text.lines() {
        let Some((path, lines)) = line.split_once('\t') else { continue };
        if path.is_empty() {
            continue;
        }
        out.entry(path.to_string()).or_default().extend(lines.split(',').filter_map(|n| n.trim().parse::<u32>().ok()));
    }
    out
}

/// `<source>` directories and `(file, executed lines, instrumented lines)` of a Cobertura report.
pub type Cobertura = (Vec<String>, Vec<(String, BTreeSet<u32>, usize)>);

/// Cobertura XML (coverlet): `(file, executed lines, instrumented lines)` per `<class filename>`, merged per
/// file. A relative `filename` is joined to each `<source>` in turn by the caller (`sources` is returned too).
pub fn cobertura_files(text: &str) -> Result<Cobertura> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(text);
    let mut sources: Vec<String> = Vec::new();
    let mut files: BTreeMap<String, (BTreeSet<u32>, usize)> = BTreeMap::new();
    let mut cur: Option<String> = None;
    let mut in_source = false;
    let attr = |e: &quick_xml::events::BytesStart, key: &str| -> Option<String> {
        e.attributes().flatten().find(|a| a.key.as_ref() == key).and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.to_string()))
    };
    loop {
        match reader.read_event().context("parsing Cobertura XML")? {
            Event::Start(e) | Event::Empty(e) => match e.name().as_ref() {
                "source" => in_source = true,
                "class" => {
                    cur = attr(&e, "filename");
                    // A class without lines (an interface, a constants holder) still names its file.
                    if let Some(f) = &cur {
                        files.entry(f.clone()).or_default();
                    }
                }
                "line" => {
                    // Method-level `<line>` entries repeat the class-level ones: a set per file absorbs that.
                    if let Some(f) = &cur {
                        let nr = attr(&e, "number").and_then(|v| v.parse::<u32>().ok());
                        let hits = attr(&e, "hits").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                        if let Some(nr) = nr {
                            let ent = files.entry(f.clone()).or_default();
                            ent.1 += 1;
                            if hits > 0 {
                                ent.0.insert(nr);
                            }
                        }
                    }
                }
                _ => {}
            },
            Event::Text(t) if in_source => {
                let s = t.trim().to_string();
                if !s.is_empty() {
                    sources.push(s);
                }
            }
            Event::End(e) => match e.name().as_ref() {
                "source" => in_source = false,
                "class" => cur = None,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok((sources, files.into_iter().map(|(f, (l, n))| (f, l, n)).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_rel() {
        let root = Path::new("/r");
        assert_eq!(to_repo_rel(root, root, "file:///r/src/a%20b.ts").as_deref(), Some("src/a b.ts"));
        assert_eq!(to_repo_rel(root, Path::new("/r/pkg"), "m.py").as_deref(), Some("pkg/m.py"));
        assert_eq!(to_repo_rel(root, root, "/r/node_modules/x/i.js"), None);
        assert_eq!(to_repo_rel(root, root, "/elsewhere/a.js"), None);
    }

    #[test]
    fn coveragepy() {
        let m = coveragepy_lines(r#"{"files":{"a.py":{"executed_lines":[1,3]},"b/c.py":{"executed_lines":[]}}}"#).unwrap();
        assert_eq!(m["a.py"].iter().copied().collect::<Vec<_>>(), vec![1, 3]);
        assert!(m["b/c.py"].is_empty() && m.contains_key("b/c.py"));
    }

    #[test]
    fn go_cover_blocks_give_line_ranges_and_counts() {
        let p = "mode: set\nex.com/m/a/a.go:5.20,7.2 1 1\nex.com/m/a/a.go:9.2,9.15 1 0\nex.com/m/h/h.go:3.1,4.2 2 0\nbad line\n";
        let b = go_cover_blocks(p);
        assert_eq!(b["ex.com/m/a/a.go"], vec![(5, 7, 1), (9, 9, 0)]);
        assert_eq!(b["ex.com/m/h/h.go"], vec![(3, 4, 0)]);
        assert_eq!(b.len(), 2);
        assert!(go_cover_blocks("mode: set\n").is_empty());
        assert_eq!(go_cover_blocks("mode: count\nC:/x/a.go:1.1,2.2 1 3\n")["C:/x/a.go"], vec![(1, 2, 3)]);
    }

    #[test]
    fn llvm_cov_segments_give_executed_lines() {
        // segments: [line, col, count, hasCount, isRegionEntry, isGapRegion]
        let j = r#"{"data":[{"files":[{"filename":"/r/a.swift","segments":[[2,1,3,true,true,false],[4,2,0,true,true,false],[6,1,0,false,false,false],[8,1,5,true,true,true],[9,1,1,true,true,false],[10,1,0,false,false,false]],"summary":{"lines":{"count":6,"covered":3}}}]}]}"#;
        let got = llvm_cov_segments(j).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "/r/a.swift");
        // The run from line 2 reaches the next segment's line (4) and is counted there too (sound over-approximation);
        // line 4's region is never hit; a gap region counts for nothing; line 9 runs up to 10.
        assert_eq!(got[0].1.iter().copied().collect::<Vec<_>>(), vec![2, 3, 4, 9, 10]);
        assert_eq!((got[0].2, got[0].3), (3, 6));
    }

    #[test]
    fn llvm_cov() {
        let j = r#"{"data":[{"files":[{"filename":"/r/src/a.rs","summary":{"lines":{"count":4,"covered":3}}},{"filename":"/r/src/k.rs","summary":{"lines":{"count":0,"covered":0}}}]}]}"#;
        assert_eq!(llvm_cov_files(j).unwrap(), vec![("/r/src/a.rs".to_string(), 3, 4), ("/r/src/k.rs".to_string(), 0, 0)]);
    }

    #[test]
    fn jacoco() {
        let x = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd">
<report name="t"><package name="app/model"><class name="app/model/Repo" sourcefilename="Repo.kt"><method name="load" desc="()I" line="2"><counter type="LINE" missed="0" covered="1"/></method></class>
<sourcefile name="Repo.kt"><line nr="2" mi="0" ci="3" mb="0" cb="0"/><line nr="3" mi="2" ci="0" mb="0" cb="0"/></sourcefile>
<sourcefile name="Consts.java"></sourcefile></package></report>"#;
        let got = jacoco_xml(x).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].package.as_str(), got[0].name.as_str(), got[0].total), ("app/model", "Repo.kt", 2));
        assert_eq!(got[0].covered.iter().copied().collect::<Vec<_>>(), vec![2]);
        assert_eq!(got[1].total, 0);
    }

    #[test]
    fn v8_scripts_that_ran() {
        let d = std::env::temp_dir().join(format!("trimtest-v8-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let j = r#"{"result":[{"url":"file:///r/a.js","functions":[{"functionName":"","ranges":[{"count":1}]},{"functionName":"used","ranges":[{"count":2}]},{"functionName":"idle","ranges":[{"count":0}]}]},{"url":"file:///r/b.js","functions":[{"functionName":"x","ranges":[{"count":0}]}]},{"url":"node:fs","functions":[]}]}"#;
        std::fs::write(d.join("coverage-1.json"), j).unwrap();
        let got = v8_scripts(&d).unwrap();
        std::fs::remove_dir_all(&d).ok();
        assert_eq!(got.keys().collect::<Vec<_>>(), vec!["file:///r/a.js"]);
        let a = &got["file:///r/a.js"];
        assert_eq!(a.ran.iter().collect::<Vec<_>>(), vec!["used"]);
        assert_eq!(a.all.iter().collect::<Vec<_>>(), vec!["idle", "used"]);
    }

    #[test]
    fn target_and_venv_are_excluded_only_as_build_output() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let touch = |rel: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        };
        // A real package named `target` and `venv` (no build markers) stays in.
        touch("src/main/java/com/acme/target/Foo.java");
        touch("app/venv/__init__.py");
        assert_eq!(to_repo_rel(root, root, &format!("{}/src/main/java/com/acme/target/Foo.java", root.display())).as_deref(), Some("src/main/java/com/acme/target/Foo.java"));
        assert_eq!(to_repo_rel(root, root, &format!("{}/app/venv/__init__.py", root.display())).as_deref(), Some("app/venv/__init__.py"));
        // Real build output is out.
        touch("Cargo.toml");
        touch("target/debug/x.rs");
        assert_eq!(to_repo_rel(root, root, &format!("{}/target/debug/x.rs", root.display())), None);
        touch("env/venv/pyvenv.cfg");
        assert_eq!(to_repo_rel(root, root, &format!("{}/env/venv/lib/a.py", root.display())), None);
    }

    #[test]
    fn lcov_reports_executed_lines_per_file() {
        let l = "SF:lib/a.dart\nDA:3,1\nDA:4,2\nDA:7,0\nLF:3\nLH:2\nend_of_record\nSF:lib/b.dart\nDA:1,0\nend_of_record\n";
        let got = lcov_files(l);
        assert_eq!(got, vec![("lib/a.dart".to_string(), [3, 4].into_iter().collect(), 3), ("lib/b.dart".to_string(), BTreeSet::new(), 1)]);
        assert!(lcov_files("").is_empty());
    }

    #[test]
    fn dart_vm_coverage_reports_executed_lines_per_source() {
        let j = r#"{"type":"CodeCoverage","coverage":[{"source":"package:dpk/a.dart","script":{},"hits":[3,1,4,1,7,0,8,0]},{"source":"file:///r/test/a_test.dart","hits":[3,5]}]}"#;
        let got = dart_vm_coverage(j).unwrap();
        assert_eq!(got, vec![("package:dpk/a.dart".to_string(), [3, 4].into_iter().collect(), 4), ("file:///r/test/a_test.dart".to_string(), [3].into_iter().collect(), 1)]);
        assert!(dart_vm_coverage("not json").is_err());
    }

    #[test]
    fn windows_paths_from_every_tool_map_to_the_same_repo_relative_key() {
        let root = "C:/Repo";
        // V8: file URLs with a drive letter, percent escapes and differing case.
        assert_eq!(locate_in_root(root, root, "file:///C:/Repo/src/a%20b.ts", true).as_deref(), Some("src/a b.ts"));
        assert_eq!(locate_in_root(root, root, "file:///c:/repo/SRC/a.ts", true).as_deref(), Some("SRC/a.ts"), "drive and directory case differ");
        // coverage.py / llvm-cov: backslashes, either slash style.
        assert_eq!(locate_in_root(root, root, r"C:\Repo\pkg\m.py", true).as_deref(), Some("pkg/m.py"));
        assert_eq!(locate_in_root(root, root, "C:/Repo/src/lib.rs", true).as_deref(), Some("src/lib.rs"));
        // A verbatim root (what canonicalize returns) still matches plain tool paths.
        assert_eq!(locate_in_root(r"\\?\C:\Repo", root, r"C:\Repo\a.js", true).as_deref(), Some("a.js"));
        assert_eq!(locate_in_root(root, root, r"\\?\C:\Repo\a.js", true).as_deref(), Some("a.js"));
        // UNC.
        assert_eq!(locate_in_root("//server/share/repo", "//server/share/repo", "file://server/share/repo/a.js", true).as_deref(), Some("a.js"));
        assert_eq!(locate_in_root(r"\\?\UNC\server\share\repo", "x", r"\\server\share\repo\b.js", true).as_deref(), Some("b.js"));
        // Relative to a base directory, with `..`.
        assert_eq!(locate_in_root(root, r"C:\Repo\pkg", "m.py", true).as_deref(), Some("pkg/m.py"));
        assert_eq!(locate_in_root(root, r"C:\Repo\pkg", r"..\lib\x.py", true).as_deref(), Some("lib/x.py"));
        // Outside the repo, another drive, or a sibling that merely shares a prefix.
        assert_eq!(locate_in_root(root, root, "D:/Repo/a.js", true), None);
        assert_eq!(locate_in_root(root, root, "C:/Repo2/a.js", true), None);
        assert_eq!(locate_in_root(root, root, "file:///C:/other/a.js", true), None);
    }

    #[test]
    fn unix_paths_are_untouched_by_the_windows_rules() {
        // A backslash is a legal filename character on Unix and must not become a separator.
        assert_eq!(locate_in_root("/r", "/r", r"/r/a\b.py", false).as_deref(), Some(r"a\b.py"));
        assert_eq!(locate_in_root("/r", "/r", "file:///r/src/a%20b.ts", false).as_deref(), Some("src/a b.ts"));
        assert_eq!(locate_in_root("/r", "/r", "/R/a.py", false), None, "Unix paths are case-sensitive");
        assert_eq!(locate_in_root("/r", "/r/pkg", "../lib/x.py", false).as_deref(), Some("lib/x.py"));
    }

    #[test]
    fn script_urls_that_name_files_include_windows_drive_paths() {
        assert!(names_a_file("file:///C:/x/a.js"));
        assert!(names_a_file(r"C:\x\a.js"));
        assert!(names_a_file("C:/x/a.js"));
        assert!(names_a_file("/x/a.js"));
        assert!(!names_a_file("node:internal/modules/cjs/loader"));
        assert!(!names_a_file("evalmachine.<anonymous>"));
    }

    // ---- browser coverage ----

    /// The path part of a `file://` URL (and of Vite's `/@fs` URLs) for an absolute directory: `/tmp/x` on Unix,
    /// `/C:/Users/x` on Windows, which is what Chromium reports. `root.display()` would give `C:\Users\x`.
    fn url_path(root: &Path) -> String {
        let s = root.to_string_lossy().replace('\\', "/");
        if s.starts_with('/') {
            s
        } else {
            format!("/{s}")
        }
    }

    fn repo_with(files: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for f in files {
            let p = d.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        d
    }

    fn page(urls: &[&str], scripts: Vec<PwScript>) -> PwPage {
        PwPage { page_urls: urls.iter().map(|s| s.to_string()).collect(), scripts }
    }

    fn script(url: &str) -> PwScript {
        PwScript { url: url.to_string(), ..Default::default() }
    }

    fn with_map(url: &str, map: &str) -> PwScript {
        // The hook reports an inline map as a data URI.
        let uri = format!("data:application/json;charset=utf-8,{}", map.replace('%', "%25").replace('#', "%23"));
        PwScript { url: url.to_string(), source_mapping_url: Some(uri), source_map_text: None, funcs: None }
    }

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_percent_sign_before_any_character_is_kept() {
        assert_eq!(percent_decode("a%20b%C3%A9"), "a b\u{e9}");
        for raw in ["100%\u{e9}", "%a\u{e9}", "%\u{2028}", "%1\u{1f600}", "%", "%4", "50%zz"] {
            assert_eq!(percent_decode(raw), raw);
        }
        assert_eq!(percent_decode("%41"), "A", "an escape at the very end");
        assert_eq!(decode_data_uri("data:application/json,%7B%7D").as_deref(), Some("{}"));
    }

    #[test]
    fn data_uris_decode_base64_and_percent_encoding() {
        assert_eq!(decode_data_uri("data:application/json;base64,eyJhIjoxfQ==").as_deref(), Some("{\"a\":1}"));
        assert_eq!(decode_data_uri("data:application/json;charset=utf-8;base64,eyJhIjoxfQ").as_deref(), Some("{\"a\":1}"));
        assert_eq!(decode_data_uri("data:application/json,%7B%22a%22%3A1%7D").as_deref(), Some("{\"a\":1}"));
        assert_eq!(decode_data_uri("app.js.map"), None);
        assert_eq!(decode_data_uri("data:application/json;base64,@@@"), None);
    }

    #[test]
    fn source_maps_list_their_sources_with_source_root_and_sections() {
        let plain = r#"{"version":3,"sourceRoot":"webpack://app/","sources":["./src/a.ts","./src/b.ts"],"mappings":""}"#;
        assert_eq!(source_map_sources(plain).unwrap(), ["webpack://app/./src/a.ts", "webpack://app/./src/b.ts"]);
        let index = r#"{"version":3,"sections":[{"offset":{"line":0,"column":0},"map":{"version":3,"sources":["x.ts"],"mappings":""}},{"offset":{"line":9,"column":0},"map":{"version":3,"sources":["y.ts"],"mappings":""}}]}"#;
        assert_eq!(source_map_sources(index).unwrap(), ["x.ts", "y.ts"]);
        assert_eq!(source_map_sources("not json"), None);
        assert_eq!(source_map_sources(r#"{"version":3}"#), None, "a map without sources says nothing");
    }

    #[test]
    fn a_script_loaded_from_a_file_url_is_that_file() {
        let d = repo_with(&["public/used.js", "public/unused.js", "public/index.html"]);
        let root = d.path();
        let url = format!("file://{}/public/used.js", url_path(root));
        let doc = format!("file://{}/public/index.html", url_path(root));
        let got = browser_files(root, root, &[page(&[&doc], vec![script(&url)])]);
        assert_eq!(got, BrowserFiles { files: set(&["public/used.js", "public/index.html"]), unnamed: set(&["public/used.js"]), ..Default::default() });
    }

    #[test]
    fn dev_server_urls_map_to_repo_files() {
        let d = repo_with(&["web/src/main.ts", "web/src/App.tsx", "web/node_modules/.vite/deps/react.js", "web/public/legacy.js"]);
        let root = d.path();
        let project = root.join("web");
        let page = page(
            &["http://localhost:5173/"],
            vec![
                script("http://localhost:5173/src/main.ts?t=1712345"),
                script("http://localhost:5173/src/App.tsx"),
                script("http://localhost:5173/node_modules/.vite/deps/react.js?v=abc"),
                script("http://localhost:5173/@vite/client"),
                script("http://localhost:5173/legacy.js"),
            ],
        );
        let got = browser_files(root, &project, &[page]);
        assert_eq!(got.files, set(&["web/src/main.ts", "web/src/App.tsx", "web/public/legacy.js"]));
        assert!(!got.unmapped, "dependencies and the dev client are not first-party code");
    }

    #[test]
    fn inline_source_maps_rewrite_bundler_urls_to_repo_paths() {
        let d = repo_with(&["src/a.ts", "src/b.ts", "src/c.ts", "src/d.ts", "packages/shared/src/s.ts", "node_modules/@acme/shared"]);
        // A workspace package is symlinked into node_modules.
        let _ = std::fs::remove_file(d.path().join("node_modules/@acme/shared"));
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.path().join("packages/shared"), d.path().join("node_modules/@acme/shared")).unwrap();
        let root = d.path();
        let map = format!(
            r#"{{"version":3,"sources":["webpack://app/./src/a.ts","webpack-internal:///(app-pages-browser)/./src/b.ts","/@fs{}/src/c.ts","turbopack:///[project]/src/d.ts","webpack://app/./node_modules/react/index.js","webpack://app/webpack/runtime/hot","webpack://app/../../node_modules/@acme/shared/src/s.ts"],"mappings":""}}"#,
            url_path(root)
        );
        let got = browser_files(root, root, &[page(&["http://localhost:3000/"], vec![with_map("http://localhost:3000/static/js/bundle.js", &map)])]);
        let mut want = vec!["src/a.ts", "src/b.ts", "src/c.ts", "src/d.ts"];
        if cfg!(unix) {
            want.push("packages/shared/src/s.ts");
        }
        assert_eq!(got.files, set(&want));
        assert!(!got.unmapped, "{got:?}");
    }

    #[test]
    fn vite_serving_from_a_subfolder_is_traced_by_path_suffix_and_fs_urls() {
        // Vite's root is `test/browser`, not the project: pages are served as `/html/x.html`, library code as
        // `/@fs/<abs>/src/x.ts` whose inline map lists just `x.ts`.
        let d = repo_with(&["src/events.ts", "src/style/lib.scss", "test/browser/html/margins.html", "test/browser/html/other.html"]);
        let root = d.path();
        let fs_url = |p: &str| format!("http://localhost:3000/@fs{}/{p}", url_path(root));
        let page = page(
            &["http://localhost:3000/html/margins.html"],
            vec![
                script("http://localhost:3000/html/margins.html"),
                with_map("http://localhost:3000/html/margins.html?html-proxy&index=0.js", r#"{"version":3,"sources":["margins.html"],"mappings":""}"#),
                with_map(&fs_url("src/events.ts"), r#"{"version":3,"sources":["events.ts"],"mappings":""}"#),
                script(&fs_url("src/style/lib.scss")),
                script(&fs_url("node_modules/vite/dist/client/env.mjs")),
                // The dev client and the refresh runtime carry maps too, whose sources are bare names.
                with_map("http://localhost:3000/@vite/client", r#"{"version":3,"sources":["client"],"mappings":""}"#),
                with_map("http://localhost:3000/@react-refresh", r#"{"version":3,"sources":["@react-refresh"],"mappings":""}"#),
            ],
        );
        let got = browser_files(root, root, &[page]);
        assert_eq!(got.files, set(&["src/events.ts", "src/style/lib.scss", "test/browser/html/margins.html"]));
        assert!(!got.unmapped, "{got:?}");
    }

    #[test]
    fn a_sibling_map_path_drops_the_slash_before_a_windows_drive_letter() {
        assert_eq!(sibling_map_path("file:///C:/Repo/dist/app.js?t=1", "app.js.map", true).as_deref(), Some("C:/Repo/dist/app.js.map"));
        assert_eq!(sibling_map_path("file:///tmp/r/dist/a%20b.js", "a%20b.js.map", false).as_deref(), Some("/tmp/r/dist/a b.js.map"));
        assert_eq!(sibling_map_path("http://localhost/x.js", "x.js.map", false), None);
    }

    #[test]
    fn a_sibling_map_file_next_to_a_file_script_is_read() {
        let d = repo_with(&["src/x.ts", "dist/app.js"]);
        std::fs::write(d.path().join("dist/app.js.map"), r#"{"version":3,"sources":["../src/x.ts"],"mappings":""}"#).unwrap();
        let root = d.path();
        let s = PwScript { url: format!("file://{}/dist/app.js", url_path(root)), source_mapping_url: Some("app.js.map".into()), source_map_text: None, funcs: None };
        let got = browser_files(root, root, &[page(&[], vec![s])]);
        assert_eq!(got, BrowserFiles { files: set(&["src/x.ts"]), unnamed: set(&["src/x.ts"]), ..Default::default() });
    }

    #[test]
    fn a_map_the_hook_fetched_over_http_is_used() {
        let d = repo_with(&["src/x.ts"]);
        let s = PwScript {
            url: "http://localhost:4000/assets/index-abc123.js".into(),
            source_mapping_url: Some("index-abc123.js.map".into()),
            source_map_text: Some(r#"{"version":3,"sources":["../../src/x.ts"],"mappings":""}"#.into()),
            funcs: None,
        };
        let got = browser_files(d.path(), d.path(), &[page(&["http://localhost:4000/"], vec![s])]);
        assert_eq!(got, BrowserFiles { files: set(&["src/x.ts"]), unnamed: set(&["src/x.ts"]), ..Default::default() });
    }

    #[test]
    fn scripts_that_cannot_be_traced_are_never_dropped() {
        let d = repo_with(&["src/x.ts", "dist/index-abc.js"]);
        let root = d.path();
        // A first-party bundle without a source map: only the bundle itself is known, so the result is "unknown".
        let got = browser_files(root, root, &[page(&["http://localhost:4000/"], vec![script("http://localhost:4000/assets/index-abc.js")])]);
        assert!(got.unmapped, "{got:?}");
        // A source the map names that is not in the repo: unknown as well.
        let got =
            browser_files(root, root, &[page(&["http://localhost:4000/"], vec![with_map("http://localhost:4000/a.js", r#"{"version":3,"sources":["webpack://app/./src/gone.ts"],"mappings":""}"#)])]);
        assert!(got.unmapped, "{got:?}");
        // blob: and data: scripts are generated at run time.
        let got = browser_files(root, root, &[page(&["http://localhost:4000/"], vec![script("blob:http://localhost:4000/9f1c")])]);
        assert!(got.unmapped);
        // Third-party and browser-internal scripts are not ours: ignored.
        let got = browser_files(root, root, &[page(&["http://localhost:4000/"], vec![script("https://cdn.example.com/lib.js"), script("chrome-extension://abc/x.js")])]);
        assert_eq!(got, BrowserFiles::default());
    }

    #[test]
    fn the_hooks_output_files_are_parsed_and_markers_set_flags() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("page-1-0.json"),
            r#"{"pageUrls":["http://localhost:3000/"],"scripts":[{"url":"http://localhost:3000/src/a.ts"},{"url":"http://localhost:3000/b.js","sourceMappingURL":"b.js.map","sourceMapText":"{}"}]}"#,
        )
        .unwrap();
        let out = playwright_output(d.path()).unwrap();
        assert_eq!((out.pages.len(), out.unsupported, out.incomplete, out.worker), (1, false, false, false));
        assert_eq!(out.pages[0].page_urls, ["http://localhost:3000/"]);
        assert_eq!(out.pages[0].scripts[1].source_mapping_url.as_deref(), Some("b.js.map"));
        assert_eq!(out.pages[0].scripts[1].source_map_text.as_deref(), Some("{}"));
        std::fs::write(d.path().join("mark-1-1.json"), r#"{"mark":"unsupported","detail":"Coverage is only supported for Chromium"}"#).unwrap();
        std::fs::write(d.path().join("mark-1-2.json"), r#"{"mark":"worker"}"#).unwrap();
        std::fs::write(d.path().join("mark-1-3.json"), r#"{"mark":"incomplete"}"#).unwrap();
        let out = playwright_output(d.path()).unwrap();
        assert_eq!((out.unsupported, out.incomplete, out.worker), (true, true, true));
        // No directory at all: nothing was measured.
        let none = playwright_output(&d.path().join("missing")).unwrap();
        assert!(none.pages.is_empty() && !none.unsupported);
        // Unreadable output is an error, never a silent "nothing ran".
        std::fs::write(d.path().join("page-1-9.json"), "{ nope").unwrap();
        assert!(playwright_output(d.path()).is_err());
    }
}

#[cfg(test)]
mod recorded_tier_tests {
    use super::*;

    #[test]
    fn ruby_dump_lists_loaded_files_with_their_executed_lines() {
        let got = ruby_coverage_tsv("/r/lib/a.rb\t1,2,4\n/r/lib/empty.rb\t\nnot a row\n/r/lib/a.rb\t9\n");
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got["/r/lib/a.rb"], [1, 2, 4, 9].into_iter().collect::<BTreeSet<u32>>());
        assert!(got["/r/lib/empty.rb"].is_empty(), "a loaded file that ran nothing is still listed");
    }

    const COBERTURA: &str = r#"<?xml version="1.0"?>
<coverage line-rate="0.5">
  <sources><source>/repo/src/Lib/</source></sources>
  <packages><package name="Lib"><classes>
    <class name="Lib.Calc" filename="/repo/src/Lib/Calc.cs"><methods><method name="Add"><lines><line number="3" hits="2"/></lines></method></methods>
      <lines><line number="3" hits="2"/><line number="4" hits="0"/></lines></class>
    <class name="Lib.Calc/Inner" filename="/repo/src/Lib/Calc.cs"><lines><line number="9" hits="1"/></lines></class>
    <class name="Lib.Strings" filename="Strings.cs"><lines><line number="3" hits="0"/></lines></class>
    <class name="Lib.IShape" filename="/repo/src/Lib/IShape.cs"></class>
  </classes></package></packages>
</coverage>"#;

    #[test]
    fn cobertura_merges_classes_per_file_and_keeps_line_free_classes() {
        let (sources, files) = cobertura_files(COBERTURA).unwrap();
        assert_eq!(sources, vec!["/repo/src/Lib/"]);
        let by: BTreeMap<&str, (&BTreeSet<u32>, usize)> = files.iter().map(|(f, l, n)| (f.as_str(), (l, *n))).collect();
        assert_eq!(by["/repo/src/Lib/Calc.cs"].0, &[3, 9].into_iter().collect::<BTreeSet<u32>>());
        assert!(by["Strings.cs"].0.is_empty() && by["Strings.cs"].1 == 1, "instrumented but never executed");
        assert!(by.contains_key("/repo/src/Lib/IShape.cs") && by["/repo/src/Lib/IShape.cs"].1 == 0);
    }

    #[test]
    fn lcov_from_bun_and_deno_reports_executed_lines() {
        // Bun: paths relative to the working directory, test files and inlined constants absent.
        let bun = "TN:\nSF:src/a.ts\nFNF:2\nFNH:1\nDA:1,25\nDA:5,0\nLF:2\nLH:1\nend_of_record\n";
        assert_eq!(lcov_files(bun), vec![("src/a.ts".to_string(), [1].into_iter().collect(), 2)]);
        // Deno: absolute paths, function and branch records around the same DA rows.
        let deno = "SF:/p/src/a.ts\nFN:1,f\nFNDA:1,f\nFNF:1\nFNH:1\nBRDA:2,1,0,0\nBRF:1\nBRH:0\nDA:1,1\nDA:3,0\nLH:1\nLF:2\nend_of_record\n";
        assert_eq!(lcov_files(deno), vec![("/p/src/a.ts".to_string(), [1].into_iter().collect(), 2)]);
    }

    #[test]
    fn untraceable_files_are_non_code_files_and_inert_code_and_are_cached_per_kind() {
        let d = tempfile::tempdir().unwrap();
        for (p, c) in [("src/a.ts", "export const f = () => 1;\n"), ("src/k.ts", "export const K = 'v';\n"), ("src/data.json", "{}"), ("node_modules/x/y.json", "{}")] {
            std::fs::create_dir_all(d.path().join(p).parent().unwrap()).unwrap();
            std::fs::write(d.path().join(p), c).unwrap();
        }
        let got = untraceable_files(d.path(), "t1", &["ts"], &|_, src| !src.contains("=>"));
        assert_eq!(got.iter().cloned().collect::<Vec<_>>(), vec!["src/data.json", "src/k.ts"], "{got:?}");
        // The same root and kind answers from the cache; another kind recomputes.
        std::fs::write(d.path().join("src/a.ts"), "x").unwrap();
        assert_eq!(untraceable_files(d.path(), "t1", &["ts"], &|_, _| true).len(), 2);
        assert_eq!(untraceable_files(d.path(), "t2", &["ts"], &|_, _| true).len(), 3);
    }

    #[test]
    fn hook_outputs_are_read_per_process_in_name_order() {
        let d = tempfile::tempdir().unwrap();
        for (n, c) in [("inc-20.txt", "b"), ("inc-3.txt", "a"), ("other", "x"), ("child-7", "")] {
            std::fs::write(d.path().join(n), c).unwrap();
        }
        assert_eq!(hook_outputs(d.path(), "inc-", ".txt"), vec![("20".to_string(), "b".to_string()), ("3".to_string(), "a".to_string())]);
        assert_eq!(hook_outputs(d.path(), "child-", ""), vec![("7".to_string(), String::new())]);
        assert!(hook_outputs(&d.path().join("missing"), "inc-", ".txt").is_empty());
    }
}
