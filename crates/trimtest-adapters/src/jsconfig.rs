//! JS/TS project configuration that decides what imports resolve to: tsconfig/jsconfig (JSONC,
//! `extends`, `baseUrl`, `paths`), package.json `imports`, workspace packages, and the parts of
//! Jest/Vitest config that name test files and setup files.
use std::collections::BTreeMap;
use std::path::Path;
use trimtest_core::adapter::{join, normalize, parent};

#[derive(Default, Clone, Debug)]
pub struct TsConfig {
    /// (prefix without the trailing `*`, replacement directories), repo-relative.
    pub aliases: Vec<(String, Vec<String>)>,
    /// `baseUrl` as a repo-relative directory: bare specifiers are tried against it.
    pub base_url: Option<String>,
}

/// JSONC -> JSON: drop `//` and `/* */` comments without touching strings, then trailing commas.
pub fn strip_jsonc(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c as char);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
        } else if c == b'"' {
            in_str = true;
            out.push('"');
            i += 1;
        } else if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
        } else {
            // multi-byte UTF-8 passes through unchanged because every marker above is ASCII
            let ch_len = text[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            out.push_str(&text[i..i + ch_len]);
            i += ch_len;
        }
    }
    let re = regex::Regex::new(r",(\s*[}\]])").unwrap();
    re.replace_all(&out, "$1").to_string()
}

struct Loaded {
    base_url: Option<String>,
    paths: BTreeMap<String, Vec<String>>,
}

fn load_file(root: &Path, rel: &str, depth: u32) -> Option<Loaded> {
    if depth > 8 {
        return None;
    }
    let text = std::fs::read_to_string(root.join(rel)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&strip_jsonc(&text)).ok()?;
    let cfg_dir = parent(rel).to_string();
    let mut cur = Loaded { base_url: None, paths: BTreeMap::new() };
    // `extends`: relative files only (package presets live in node_modules).
    let ext: Vec<String> = match &v["extends"] {
        serde_json::Value::String(s) => vec![s.clone()],
        serde_json::Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => vec![],
    };
    for e in ext {
        if !e.starts_with('.') {
            continue;
        }
        let mut p = normalize(&join(&cfg_dir, &e)).unwrap_or_default();
        if !p.ends_with(".json") {
            p.push_str(".json");
        }
        if let Some(parent_cfg) = load_file(root, &p, depth + 1) {
            if parent_cfg.base_url.is_some() {
                cur.base_url = parent_cfg.base_url;
            }
            if !parent_cfg.paths.is_empty() {
                cur.paths = parent_cfg.paths;
            }
        }
    }
    let opts = &v["compilerOptions"];
    if let Some(b) = opts["baseUrl"].as_str() {
        cur.base_url = normalize(&join(&cfg_dir, b));
    }
    if let Some(paths) = opts["paths"].as_object() {
        // `paths` in a child replaces the parent's wholesale; it is relative to baseUrl when one is
        // set anywhere in the chain, else to this config file.
        let base = cur.base_url.clone().unwrap_or(cfg_dir.clone());
        cur.paths.clear();
        for (k, targets) in paths {
            let dirs: Vec<String> = targets.as_array().into_iter().flatten().filter_map(|t| t.as_str()).filter_map(|t| normalize(&join(&base, t.trim_end_matches('*')))).collect();
            cur.paths.insert(k.trim_end_matches('*').to_string(), dirs);
        }
    }
    Some(cur)
}

/// `tsconfig.json` (or `jsconfig.json`) of a project directory.
pub fn load_tsconfig(root: &Path, dir: &str) -> TsConfig {
    for name in ["tsconfig.json", "jsconfig.json"] {
        if let Some(l) = load_file(root, &join(dir, name), 0) {
            return TsConfig { aliases: l.paths.into_iter().collect(), base_url: l.base_url };
        }
    }
    TsConfig::default()
}

/// package.json `imports` (`"#utils/*": "./src/utils/*"`) as aliases.
pub fn package_imports(root: &Path, dir: &str) -> Vec<(String, Vec<String>)> {
    let Ok(text) = std::fs::read_to_string(root.join(join(dir, "package.json"))) else { return vec![] };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return vec![] };
    let mut out = Vec::new();
    for (k, val) in v["imports"].as_object().into_iter().flatten() {
        let target = match val {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Object(o) => o.values().find_map(|x| x.as_str().map(String::from)),
            _ => None,
        };
        if let Some(t) = target.and_then(|t| normalize(&join(dir, t.trim_end_matches('*')))) {
            out.push((k.trim_end_matches('*').to_string(), vec![t]));
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct WsPkg {
    pub name: String,
    pub dir: String,
    /// Candidate entry files (repo-relative, extension may be missing or point at build output).
    pub entries: Vec<String>,
    /// `exports` subpath keys without the leading `./` (`util`, `features/*`) -> candidate files.
    pub subpaths: Vec<(String, Vec<String>)>,
}

fn collect_strings(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Object(o) => o.values().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

/// Workspace member packages (npm/yarn `workspaces`, pnpm-workspace.yaml) of the nearest enclosing
/// workspace root of `dir`.
pub fn workspace_packages(root: &Path, dir: &str) -> Vec<WsPkg> {
    let mut d = dir.to_string();
    let (ws_root, patterns) = loop {
        let mut pats: Vec<String> = Vec::new();
        if let Ok(text) = std::fs::read_to_string(root.join(join(&d, "package.json"))) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                let ws = if v["workspaces"].is_array() { &v["workspaces"] } else { &v["workspaces"]["packages"] };
                pats.extend(ws.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)));
            }
        }
        if let Ok(text) = std::fs::read_to_string(root.join(join(&d, "pnpm-workspace.yaml"))) {
            for l in text.lines() {
                if let Some(item) = l.trim().strip_prefix("- ") {
                    pats.push(item.trim().trim_matches(|c| c == '\'' || c == '"').to_string());
                }
            }
        }
        if !pats.is_empty() {
            break (d, pats);
        }
        if d.is_empty() {
            return vec![];
        }
        d = parent(&d).to_string();
    };
    let mut members: Vec<String> = Vec::new();
    for p in patterns.iter().filter(|p| !p.starts_with('!')) {
        let p = p.trim_start_matches("./").trim_end_matches('/');
        if let Some(base) = p.strip_suffix("/*").or_else(|| p.strip_suffix("/**")) {
            if let Ok(rd) = std::fs::read_dir(root.join(join(&ws_root, base))) {
                for e in rd.flatten() {
                    if e.path().is_dir() {
                        members.push(join(&join(&ws_root, base), &e.file_name().to_string_lossy()));
                    }
                }
            }
        } else if !p.contains('*') {
            members.push(join(&ws_root, p));
        }
    }
    let mut out = Vec::new();
    for m in members {
        let Ok(text) = std::fs::read_to_string(root.join(join(&m, "package.json"))) else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        let Some(name) = v["name"].as_str() else { continue };
        let mut raw: Vec<String> = Vec::new();
        for k in ["main", "module", "types", "source", "browser"] {
            if let Some(s) = v[k].as_str() {
                raw.push(s.to_string());
            }
        }
        // `exports` is either a subpath map (`"."`, `"./util"`) or just conditions for the root.
        let mut subpaths: Vec<(String, Vec<String>)> = Vec::new();
        match v["exports"].as_object() {
            Some(o) if o.keys().any(|k| k.starts_with('.')) => {
                for (k, val) in o {
                    let mut strings = Vec::new();
                    collect_strings(val, &mut strings);
                    if k == "." {
                        raw.extend(strings);
                    } else if let Some(key) = k.strip_prefix("./") {
                        subpaths.push((key.to_string(), strings));
                    }
                }
            }
            _ => collect_strings(&v["exports"], &mut raw),
        }
        let expand = |e: &str| -> Vec<String> {
            let mut res = Vec::new();
            let Some(p) = normalize(&join(&m, e)) else { return res };
            // Build output (`dist/index.js`) stands in for its source (`src/index.ts`).
            for build in ["dist/", "lib/", "build/", "out/"] {
                if let Some(rest) = p.strip_prefix(&format!("{}/", m)).and_then(|r| r.strip_prefix(build)) {
                    res.push(join(&join(&m, "src"), rest));
                }
            }
            res.push(p);
            res
        };
        let entries: Vec<String> = raw.iter().flat_map(|e| expand(e)).collect();
        let subpaths = subpaths.into_iter().map(|(k, vs)| (k, vs.iter().flat_map(|e| expand(e)).collect())).collect();
        out.push(WsPkg { name: name.to_string(), dir: m, entries, subpaths });
    }
    out
}

#[derive(Default, Clone, Debug)]
pub struct RunnerConfig {
    /// Extra globs naming test files (`testMatch`, Vitest `include`), anchored under the project.
    pub test_globs: Vec<String>,
    /// Files every test loads first (`setupFiles`, `setupFilesAfterEnv`, `globalSetup`), repo-relative.
    pub setup_files: Vec<String>,
}

fn quoted(s: &str) -> Vec<String> {
    let re = regex::Regex::new(r#"['"`]([^'"`]+)['"`]"#).unwrap();
    re.captures_iter(s).map(|c| c[1].to_string()).collect()
}

/// Read the literal parts of jest/vitest/vite config files and the `jest` key of package.json.
pub fn runner_config(root: &Path, dir: &str, names: &[String]) -> RunnerConfig {
    let mut text = String::new();
    for n in names {
        if n.starts_with("jest.config.") || n.starts_with("vitest.config.") || n.starts_with("vite.config.") || n.starts_with("vitest.workspace.") {
            text.push_str(&std::fs::read_to_string(root.join(join(dir, n))).unwrap_or_default());
            text.push('\n');
        }
    }
    if let Ok(p) = std::fs::read_to_string(root.join(join(dir, "package.json"))) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&p) {
            if v["jest"].is_object() {
                text.push_str(&v["jest"].to_string());
            }
        }
    }
    let array_or_str = |key: &str| -> Vec<String> {
        let re = regex::Regex::new(&format!(r#"["']?{key}["']?\s*:\s*(\[[^\]]*\]|['"`][^'"`]+['"`])"#)).unwrap();
        re.captures_iter(&text).flat_map(|c| quoted(&c[1])).collect()
    };
    let clean = |p: &str| p.replace("<rootDir>/", "").trim_start_matches("./").to_string();
    let mut cfg = RunnerConfig::default();
    // `include` also names source globs in `optimizeDeps`, `coverage` and friends: only the one that belongs
    // to the `test` block (or to no block) lists test files.
    let test_include = || -> Vec<String> {
        let re = regex::Regex::new(r#"["']?include["']?\s*:\s*(\[[^\]]*\]|['"`][^'"`]+['"`])"#).unwrap();
        let opener = regex::Regex::new(r#"\b(\w+)\s*:\s*[\{\[]"#).unwrap();
        const OTHER: &[&str] = &["optimizeDeps", "coverage", "ssr", "deps", "server", "build", "css", "worker", "resolve", "plugins", "preview", "esbuild", "json", "benchmark", "typecheck", "watch"];
        re.captures_iter(&text)
            .filter(|c| {
                let at = c.get(0).map(|m| m.start()).unwrap_or(0);
                let owner = opener.captures_iter(&text[..at]).last().map(|o| o[1].to_string());
                !owner.map(|o| OTHER.contains(&o.as_str())).unwrap_or(false)
            })
            .flat_map(|c| quoted(&c[1]))
            .collect()
    };
    for key in ["testMatch", "include"] {
        for g in if key == "include" { test_include() } else { array_or_str(key) } {
            let g = clean(&g);
            if g.starts_with('!') {
                continue;
            }
            cfg.test_globs.push(if g.contains('/') && !dir.is_empty() { join(dir, &g) } else { g });
        }
    }
    for key in ["setupFiles", "setupFilesAfterEnv", "globalSetup"] {
        for f in array_or_str(key) {
            if let Some(p) = normalize(&join(dir, &clean(&f))) {
                cfg.setup_files.push(p);
            }
        }
    }
    cfg.setup_files.sort();
    cfg.setup_files.dedup();
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc_comments_and_trailing_commas() {
        let t = "{\n  // line\n  \"a\": \"http://x/*not a comment*/\", /* block */\n  \"b\": [1, 2,],\n}\n";
        let v: serde_json::Value = serde_json::from_str(&strip_jsonc(t)).unwrap();
        assert_eq!(v["a"], "http://x/*not a comment*/");
        assert_eq!(v["b"][1], 2);
    }

    #[test]
    fn runner_config_literals() {
        let d = std::env::temp_dir().join(format!("trimtest-jsconfig-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("jest.config.js"), "module.exports = { testMatch: ['<rootDir>/src/**/*.e2e-spec.ts'], setupFilesAfterEnv: ['./test/setup.ts'], globalSetup: './test/global.ts' };")
            .unwrap();
        let c = runner_config(&d, "", &["jest.config.js".to_string()]);
        std::fs::remove_dir_all(&d).ok();
        assert_eq!(c.test_globs, vec!["src/**/*.e2e-spec.ts"]);
        assert_eq!(c.setup_files, vec!["test/global.ts", "test/setup.ts"]);
    }

    #[test]
    fn only_the_vitest_include_names_test_files() {
        // `optimizeDeps.include` and `coverage.include` are source globs: reading them as test files made
        // every source file a "test" (Justified-Gallery's vite.config.ts) and every run of one failed.
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("vite.config.ts"),
            "export default defineConfig({\n  optimizeDeps: {\n    include: ['src/**/*'],\n  },\n  test: { include: ['test/unit/**/*.test.ts'] },\n  coverage: { include: ['lib/**'] },\n});\n",
        )
        .unwrap();
        let c = runner_config(d.path(), "", &["vite.config.ts".to_string()]);
        assert_eq!(c.test_globs, vec!["test/unit/**/*.test.ts"]);
        std::fs::write(d.path().join("vitest.config.ts"), "export default { test: { coverage: { include: ['src/**'] }, include: ['spec/**/*.ts'] } };").unwrap();
        let c = runner_config(d.path(), "", &["vitest.config.ts".to_string()]);
        assert_eq!(c.test_globs, vec!["spec/**/*.ts"]);
    }
}
