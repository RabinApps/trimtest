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
    let raw = raw.strip_prefix("file://").unwrap_or(raw);
    let raw = percent_decode(raw);
    let p = Path::new(&raw);
    let full = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
    let rel = full
        .strip_prefix(abs_root)
        .map(|r| r.to_path_buf())
        .ok()
        .or_else(|| full.canonicalize().ok().and_then(|c| c.strip_prefix(abs_root).ok().map(|r| r.to_path_buf())))?;
    let s = rel.to_string_lossy().replace('\\', "/");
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
            if !url.starts_with("file://") && !url.starts_with('/') {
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
}
