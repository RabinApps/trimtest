//! Parsers for the coverage formats each ecosystem emits. Every parser reduces its format to
//! "which source files did this process execute", which is all the recorded tier needs.
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const EXCLUDED: &[&str] = &["node_modules", ".trimtest", ".build", "target", ".git", ".dart_tool", ".venv", "venv", "site-packages", "__pycache__", "Pods", "DerivedData"];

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

/// Raw V8 coverage (`NODE_V8_COVERAGE` directory of `coverage-*.json`): scripts that ran.
pub fn v8_files(dir: &Path) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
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
            let ran = script["functions"].as_array().into_iter().flatten().any(|f| f["ranges"].as_array().into_iter().flatten().any(|r| r["count"].as_u64().unwrap_or(0) > 0));
            if ran {
                out.insert(url.split('?').next().unwrap_or(url).to_string());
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
    fn v8_scripts_that_ran() {
        let d = std::env::temp_dir().join(format!("trimtest-v8-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let j = r#"{"result":[{"url":"file:///r/a.js","functions":[{"ranges":[{"count":1}]}]},{"url":"file:///r/b.js","functions":[{"ranges":[{"count":0}]}]},{"url":"node:fs","functions":[]}]}"#;
        std::fs::write(d.join("coverage-1.json"), j).unwrap();
        let got = v8_files(&d).unwrap();
        std::fs::remove_dir_all(&d).ok();
        assert_eq!(got.into_iter().collect::<Vec<_>>(), vec!["file:///r/a.js".to_string()]);
    }
}
