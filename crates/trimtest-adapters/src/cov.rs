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
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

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
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?).with_context(|| format!("parsing {}", path.display()))?;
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
        for pair in hits.chunks_exact(2) {
            if pair[1] > 0 {
                covered.insert(pair[0] as u32);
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
    let attr = |e: &quick_xml::events::BytesStart, key: &[u8]| -> Option<String> {
        e.attributes().flatten().find(|a| a.key.as_ref() == key).and_then(|a| a.unescape_value().ok().map(|v| v.to_string()))
    };
    loop {
        match reader.read_event().context("parsing JaCoCo XML")? {
            Event::Start(e) | Event::Empty(e) => match e.name().as_ref() {
                b"package" => package = attr(&e, b"name").unwrap_or_default(),
                b"sourcefile" => cur = Some(JacocoFile { package: package.clone(), name: attr(&e, b"name").unwrap_or_default(), covered: BTreeSet::new(), total: 0 }),
                b"line" => {
                    if let Some(f) = cur.as_mut() {
                        f.total += 1;
                        let nr = attr(&e, b"nr").and_then(|v| v.parse::<u32>().ok());
                        let ci = attr(&e, b"ci").and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
                        if let (Some(nr), true) = (nr, ci > 0) {
                            f.covered.insert(nr);
                        }
                    }
                }
                _ => {}
            },
            Event::End(e) if e.name().as_ref() == b"sourcefile" => {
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
}
