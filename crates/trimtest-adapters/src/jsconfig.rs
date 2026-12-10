//! JS/TS project configuration that decides what imports resolve to: tsconfig/jsconfig (JSONC,
//! `extends`, `baseUrl`, `paths`), package.json `imports`, workspace packages, and the parts of
//! Jest/Vitest config that name test files and setup files.
use std::collections::BTreeMap;
use std::path::Path;
use trimtest_core::adapter::{join, normalize, parent};

/// Alias / test-glob prefix: the rest is a regular expression (JS syntax, matched with the Rust engine).
pub const RE_PREFIX: &str = "re:";
/// Marks an alias target that cannot be read: a bare specifier it might cover may resolve to anything.
pub const UNREADABLE: &str = "trimtest:unreadable";
/// A `test_globs` entry that stands for a `testMatch`/`testRegex` this reader cannot read.
pub const UNREADABLE_TESTS: &str = "trimtest:unreadable-tests";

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

/// `tsconfig.json` (or `jsconfig.json`) of a project directory, with the aliases of its Vite/Vitest and
/// Jest configs added: they decide what a bare specifier resolves to just as `paths` does.
pub fn load_tsconfig(root: &Path, dir: &str) -> TsConfig {
    let mut cfg = TsConfig::default();
    for name in ["tsconfig.json", "jsconfig.json"] {
        if let Some(l) = load_file(root, &join(dir, name), 0) {
            cfg = TsConfig { aliases: l.paths.into_iter().collect(), base_url: l.base_url };
            break;
        }
    }
    cfg.aliases.extend(bundler_aliases(root, dir));
    cfg
}

/// Aliases declared by the project's Vite/Vitest `resolve.alias` and Jest `moduleNameMapper`,
/// `modulePaths` and `moduleDirectories`. Whatever cannot be read is marked [`UNREADABLE`] under the
/// prefix it might cover, so the importing files depend on everything (never fewer tests).
pub fn bundler_aliases(root: &Path, dir: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let abs = root.join(dir);
    let Ok(rd) = std::fs::read_dir(&abs) else { return out };
    let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    for n in names {
        // Only config files are opened: a named pipe or a large archive in the project must never be read.
        let vite = n.starts_with("vite.config.") || n.starts_with("vitest.config.");
        if !vite && !n.starts_with("jest.config.") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(abs.join(&n)) else { continue };
        if vite {
            out.extend(config_delegates(&text).then(unreadable_any));
            out.extend(vite_aliases(&text, root, dir));
        } else {
            // A delegated Jest config may supply `moduleNameMapper` entries this reader cannot see.
            out.extend(config_delegates(&text).then(unreadable_any));
            out.extend(jest_aliases(&text, dir));
        }
    }
    if let Ok(p) = std::fs::read_to_string(abs.join("package.json")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&p) {
            if v["jest"].is_object() {
                out.extend(jest_aliases(&v["jest"].to_string(), dir));
            }
        }
    }
    out
}

/// Something that decides where bare specifiers are looked up cannot be read.
fn unreadable_bare() -> (String, Vec<String>) {
    (String::new(), vec![UNREADABLE.to_string()])
}

/// An unreadable alias map (Vite `resolve.alias`, Jest `moduleNameMapper`): it may map any module name,
/// relative ones included (a plain empty prefix would cover bare specifiers only).
fn unreadable_any() -> (String, Vec<String>) {
    (format!("{RE_PREFIX}.*"), vec![UNREADABLE.to_string()])
}

/// Does a bundler/Jest config take part of its settings from elsewhere (`mergeConfig(...)`, a spread
/// `...base`, or a relative import/require of another file)? Such a config's aliases may live in a file
/// this reader does not follow, so its alias map is unreadable.
fn config_delegates(text: &str) -> bool {
    static DELEGATE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = DELEGATE.get_or_init(|| regex::Regex::new(r#"mergeConfig\s*\(|\.\.\.\s*[\w$(\[]|(?:\bfrom\s*|\brequire\s*\(\s*|\bimport\s*\(\s*)['"`]\.\.?/"#).unwrap());
    re.is_match(text)
}

/// Vite `resolve.alias`: an object (`{ '@': dir }`) or a list of `{ find, replacement }`.
fn vite_aliases(text: &str, root: &Path, dir: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for v in key_values(text, "alias") {
        match v {
            Some(Lit::Map(entries)) => {
                for (key, val) in entries {
                    match key {
                        Some(k) => match vite_target(&val, root, dir) {
                            Some(d) => out.push((k, vec![d])),
                            None => out.push((k, vec![UNREADABLE.to_string()])),
                        },
                        None => out.push(unreadable_any()),
                    }
                }
            }
            Some(Lit::List(items)) => {
                for item in items {
                    let Lit::Map(entries) = item else {
                        out.push(unreadable_any());
                        continue;
                    };
                    let field = |name: &str| entries.iter().find(|(k, _)| k.as_deref() == Some(name)).map(|(_, v)| v.clone());
                    match (field("find"), field("replacement")) {
                        (Some(Lit::Str(f)), Some(r)) => match vite_target(&r, root, dir) {
                            Some(d) => out.push((f, vec![d])),
                            None => out.push((f, vec![UNREADABLE.to_string()])),
                        },
                        // A pattern: only the specifiers it matches may be covered.
                        (Some(Lit::Re(src)), Some(_)) => out.push(re_entry(&src, vec![UNREADABLE.to_string()])),
                        _ => out.push(unreadable_any()),
                    }
                }
            }
            _ => out.push(unreadable_any()),
        }
    }
    out
}

/// A Vite alias target: a string, or `path.resolve(__dirname, 'x')` / `fileURLToPath(new URL('x', import.meta.url))`.
fn vite_target(v: &Lit, root: &Path, dir: &str) -> Option<String> {
    static DIRNAME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static URL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let lit = match v {
        Lit::Str(s) => s.clone(),
        Lit::Expr(raw) => {
            let dirname = DIRNAME.get_or_init(|| regex::Regex::new(r#"^(?:path\.)?(?:resolve|join)\(\s*__dirname\s*,\s*['"`]([^'"`]*)['"`]\s*\)$"#).unwrap());
            let url = URL.get_or_init(|| regex::Regex::new(r#"^fileURLToPath\(\s*new URL\(\s*['"`]([^'"`]*)['"`]\s*,\s*import\.meta\.url\s*\)\s*\)$"#).unwrap());
            let caps = dirname.captures(raw).or_else(|| url.captures(raw))?;
            caps[1].to_string()
        }
        _ => return None,
    };
    if lit.starts_with('/') || Path::new(&lit).is_absolute() {
        return absolute_target(&lit, root, dir);
    }
    normalize(&join(dir, lit.trim_start_matches("./")))
}

/// An absolute Vite target: a path into the checkout, or Vite's `/src`, read from the project root. `None` for
/// anything else, which cannot be traced.
fn absolute_target(lit: &str, root: &Path, dir: &str) -> Option<String> {
    for base in std::iter::once(root.to_path_buf()).chain(std::fs::canonicalize(root)) {
        if let Ok(rest) = Path::new(lit).strip_prefix(&base) {
            return normalize(rest.to_str()?);
        }
    }
    let rel = lit.trim_start_matches('/');
    let first = rel.split('/').next().filter(|c| !c.is_empty())?;
    if !root.join(dir).join(first).exists() {
        return None;
    }
    normalize(&join(dir, rel))
}

/// Jest `moduleNameMapper` (regex -> target, or a list of targets), `modulePaths` and `moduleDirectories`.
fn jest_aliases(text: &str, dir: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for v in key_values(text, "moduleNameMapper") {
        let Some(Lit::Map(entries)) = v else {
            out.push(unreadable_any());
            continue;
        };
        for (key, val) in entries {
            let Some(k) = key else {
                out.push(unreadable_any());
                continue;
            };
            let targets = match val {
                Lit::Str(t) => Some(vec![jest_target(&t, dir)]),
                Lit::List(items) => items.into_iter().map(|x| if let Lit::Str(t) = x { Some(jest_target(&t, dir)) } else { None }).collect::<Option<Vec<String>>>(),
                _ => None,
            };
            match targets {
                Some(t) => out.push(re_entry(&k, t)),
                None => out.push(re_entry(&k, vec![UNREADABLE.to_string()])),
            }
        }
    }
    for v in key_values(text, "modulePaths") {
        match strings(v) {
            Some(paths) => out.extend(paths.iter().map(|p| (String::new(), vec![jest_target(p, dir)]))),
            None => out.push(unreadable_bare()),
        }
    }
    for v in key_values(text, "moduleDirectories") {
        // `node_modules` is the default; any other directory name is searched for at every level.
        match strings(v) {
            Some(dirs) if dirs.iter().all(|d| d == "node_modules") => {}
            _ => out.push(unreadable_bare()),
        }
    }
    out
}

fn jest_target(t: &str, dir: &str) -> String {
    match t.strip_prefix("<rootDir>") {
        Some(rest) => join(dir, rest.trim_start_matches('/')),
        None => t.to_string(),
    }
}

fn strings(v: Option<Lit>) -> Option<Vec<String>> {
    match v? {
        Lit::Str(s) => Some(vec![s]),
        Lit::List(items) => items.into_iter().map(|x| if let Lit::Str(s) = x { Some(s) } else { None }).collect(),
        _ => None,
    }
}

/// A regex-keyed alias. An expression that does not compile covers every specifier.
fn re_entry(src: &str, targets: Vec<String>) -> (String, Vec<String>) {
    if compile_js_regex(src).is_some() {
        (format!("{RE_PREFIX}{src}"), targets)
    } else {
        (format!("{RE_PREFIX}.*"), vec![UNREADABLE.to_string()])
    }
}

/// Compile a JS regular expression with the Rust engine (cached). `None` when it does not compile.
pub fn compile_js_regex(src: &str) -> Option<regex::Regex> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Option<regex::Regex>>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    cache.entry(src.to_string()).or_insert_with(|| regex::Regex::new(src).ok()).clone()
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
    /// Extra globs naming test files (Jest `testMatch`), anchored under the project.
    pub test_globs: Vec<String>,
    /// Files every test loads first (`setupFiles`, `setupFilesAfterEnv`, `globalSetup`), repo-relative.
    pub setup_files: Vec<String>,
}

fn quoted(s: &str) -> Vec<String> {
    let re = regex::Regex::new(r#"['"`]([^'"`]+)['"`]"#).unwrap();
    re.captures_iter(s).map(|c| c[1].to_string()).collect()
}

/// A config value as far as it can be read without running the file.
#[derive(Debug, Clone, PartialEq)]
enum Lit {
    Str(String),
    /// A regex literal `/.../flags`: the source, behind the flags that change what it matches.
    Re(String),
    List(Vec<Lit>),
    /// `(key, value)`; `None` for a computed key or a spread, whose keys this reader cannot see.
    Map(Vec<(Option<String>, Lit)>),
    /// Any other expression, as source text.
    Expr(String),
}

/// Cursor over JS or JSON config text. Every method returns `None` where the text stops being a literal.
struct Reader<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn at(s: &'a str, i: usize) -> Self {
        Reader { s, b: s.as_bytes(), i }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn ws(&mut self) {
        loop {
            while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                self.i += 1;
            }
            if self.b[self.i..].starts_with(b"//") {
                while self.peek().is_some_and(|c| c != b'\n') {
                    self.i += 1;
                }
            } else if self.b[self.i..].starts_with(b"/*") {
                self.i = match self.s[self.i + 2..].find("*/") {
                    Some(p) => self.i + 2 + p + 2,
                    None => self.b.len(),
                };
            } else {
                return;
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        let q = self.peek().filter(|c| matches!(c, b'\'' | b'"' | b'`'))?;
        self.i += 1;
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            if c == q {
                self.i += 1;
                return Some(out);
            }
            if c == b'\\' {
                self.escape(&mut out)?;
                continue;
            }
            if q == b'`' && c == b'$' && self.b.get(self.i + 1) == Some(&b'{') {
                return None;
            }
            let ch = self.s.get(self.i..)?.chars().next()?;
            out.push(ch);
            self.i += ch.len_utf8();
        }
    }

    /// Decode the JS escape at the cursor into `out`. `None` for one this reader does not decode (legacy octal,
    /// a lone surrogate or a surrogate pair): the value is then unreadable.
    fn escape(&mut self, out: &mut String) -> Option<()> {
        let ch = self.s.get(self.i + 1..)?.chars().next()?;
        self.i += 1 + ch.len_utf8();
        let decoded = match ch {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'v' => '\u{b}',
            '0' if !self.peek().is_some_and(|c| c.is_ascii_digit()) => '\0',
            '0'..='9' => return None,
            'x' => self.hex(2)?,
            'u' if self.peek() == Some(b'{') => {
                let len = self.s.get(self.i + 1..)?.find('}')?;
                self.i += 1;
                let c = self.hex(len)?;
                self.i += 1;
                c
            }
            'u' => self.hex(4)?,
            // A backslash before a line break continues the string.
            '\r' => {
                if self.peek() == Some(b'\n') {
                    self.i += 1;
                }
                return Some(());
            }
            '\n' | '\u{2028}' | '\u{2029}' => return Some(()),
            other => other,
        };
        out.push(decoded);
        Some(())
    }

    /// The character named by the next `len` hexadecimal digits.
    fn hex(&mut self, len: usize) -> Option<char> {
        let digits = self.s.get(self.i..self.i + len).filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()))?;
        self.i += len;
        char::from_u32(u32::from_str_radix(digits, 16).ok()?)
    }

    fn regex(&mut self) -> Option<String> {
        self.i += 1;
        let start = self.i;
        let mut class = false;
        loop {
            match self.peek()? {
                b'\\' => self.i += 2,
                b'[' => {
                    class = true;
                    self.i += 1;
                }
                b']' => {
                    class = false;
                    self.i += 1;
                }
                b'/' if !class => break,
                b'\n' => return None,
                _ => self.i += 1,
            }
        }
        let src = self.s.get(start..self.i)?.to_string();
        self.i += 1;
        // Flags that change what matches become inline flags. `g`, `d`, `y` and `u` do not narrow a match; any
        // other flag is not understood, so the value is unreadable.
        let mut flags = String::new();
        while let Some(f) = self.peek().filter(|c| c.is_ascii_alphabetic()) {
            match f {
                b'i' | b'm' | b's' => flags.push(f as char),
                b'g' | b'd' | b'y' | b'u' => {}
                _ => return None,
            }
            self.i += 1;
        }
        Some(if flags.is_empty() { src } else { format!("(?{flags}){src}") })
    }

    /// Source text of an expression, up to a `,` or closing bracket at depth 0.
    fn expr(&mut self) -> Option<String> {
        let start = self.i;
        let mut depth = 0i32;
        while let Some(c) = self.peek() {
            match c {
                b'\'' | b'"' | b'`' => {
                    self.string()?;
                    continue;
                }
                b'/' if matches!(self.b.get(self.i + 1), Some(b'/') | Some(b'*')) => {
                    self.ws();
                    continue;
                }
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' if depth == 0 => break,
                b')' | b']' | b'}' => depth -= 1,
                b',' if depth == 0 => break,
                _ => {}
            }
            self.i += 1;
        }
        let t = self.s.get(start..self.i)?.trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    fn value(&mut self) -> Option<Lit> {
        self.ws();
        match self.peek()? {
            b'\'' | b'"' | b'`' => self.string().map(Lit::Str),
            // comments were skipped above, so a slash here starts a regex literal
            b'/' => self.regex().map(Lit::Re),
            b'[' => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.ws();
                    if self.peek()? == b']' {
                        self.i += 1;
                        return Some(Lit::List(items));
                    }
                    items.push(self.value()?);
                    self.ws();
                    match self.peek()? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            return Some(Lit::List(items));
                        }
                        _ => return None,
                    }
                }
            }
            b'{' => self.map(),
            _ => self.expr().map(Lit::Expr),
        }
    }

    fn map(&mut self) -> Option<Lit> {
        self.i += 1;
        let mut entries = Vec::new();
        loop {
            self.ws();
            match self.peek()? {
                b'}' => {
                    self.i += 1;
                    return Some(Lit::Map(entries));
                }
                b'.' if self.b[self.i..].starts_with(b"...") => {
                    self.i += 3;
                    self.expr()?;
                    entries.push((None, Lit::Expr(String::new())));
                }
                _ => {
                    let key = match self.peek()? {
                        b'[' => {
                            self.i += 1;
                            self.expr()?;
                            if self.peek()? != b']' {
                                return None;
                            }
                            self.i += 1;
                            None
                        }
                        b'\'' | b'"' | b'`' => Some(self.string()?),
                        c if c == b'_' || c == b'$' || c.is_ascii_alphabetic() => {
                            let start = self.i;
                            while self.peek().is_some_and(|c| c == b'_' || c == b'$' || c.is_ascii_alphanumeric()) {
                                self.i += 1;
                            }
                            Some(self.s[start..self.i].to_string())
                        }
                        _ => return None,
                    };
                    self.ws();
                    if self.peek()? != b':' {
                        return None;
                    }
                    self.i += 1;
                    entries.push((key, self.value()?));
                }
            }
            self.ws();
            match self.peek()? {
                b',' => self.i += 1,
                b'}' => {}
                _ => return None,
            }
        }
    }
}

/// Each occurrence of `key` in `text` (as a bare or quoted name), read as the value after its colon.
/// `None` where the occurrence is not followed by a readable value: such a config cannot be trusted.
fn key_values(text: &str, key: &str) -> Vec<Option<Lit>> {
    let re = regex::Regex::new(&format!(r#"["']?\b{}\b["']?"#, regex::escape(key))).unwrap();
    re.find_iter(text)
        .map(|m| {
            let mut r = Reader::at(text, m.end());
            r.ws();
            if r.peek()? != b':' {
                return None;
            }
            r.i += 1;
            let v = r.value()?;
            // The literal must end the value: `"a" + "b"` or `[..].concat(x)` is an expression, not a literal.
            r.ws();
            match r.peek() {
                None | Some(b',' | b'}' | b']') => Some(v),
                _ => None,
            }
        })
        .collect()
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
    // Jest decides which files are tests from `testMatch` (globs) and `testRegex` (regexes).
    for v in key_values(&text, "testMatch") {
        match strings(v) {
            Some(globs) => {
                for g in globs {
                    let g = clean(&g);
                    if !g.starts_with('!') {
                        cfg.test_globs.push(if g.contains('/') && !dir.is_empty() { join(dir, &g) } else { g });
                    }
                }
            }
            None => cfg.test_globs.push(UNREADABLE_TESTS.to_string()),
        }
    }
    for v in key_values(&text, "testRegex") {
        let srcs = match v {
            Some(Lit::Re(src)) => Some(vec![src]),
            other => strings(other),
        };
        match srcs {
            Some(srcs) if srcs.iter().all(|src| compile_js_regex(src).is_some()) => cfg.test_globs.extend(srcs.into_iter().map(|src| format!("{RE_PREFIX}{src}"))),
            _ => cfg.test_globs.push(UNREADABLE_TESTS.to_string()),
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

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(d.path().join(name), text).unwrap();
        }
        d
    }

    #[test]
    fn jest_test_regex_is_read() {
        let d = project(&[("jest.config.js", "module.exports = { testRegex: \"\\\\.unit\\\\.js$\" };")]);
        let c = runner_config(d.path(), "", &["jest.config.js".to_string()]);
        assert_eq!(c.test_globs, vec!["re:\\.unit\\.js$"]);
    }

    #[test]
    fn string_escapes_are_decoded_or_the_value_is_unreadable() {
        let read = |js: &str| Reader::at(js, 0).string();
        assert_eq!(read(r"'checks/\u0061\x62\u{63}[.]js$'").as_deref(), Some("checks/abc[.]js$"));
        assert_eq!(read("'a\\\nb\\\r\nc\\/\\0\\'\\d'").as_deref(), Some("abc/\0'd"));
        for js in [r"'\u61'", r"'\x6'", r"'\u{110000}'", r"'\uD83D\uDE00'", r"'\101'", r"'\01'", r"'\8'"] {
            assert_eq!(read(js), None, "{js}");
        }
        let d = project(&[("jest.config.js", r"module.exports = { testRegex: 'checks/\u0061[.]js$' };")]);
        assert_eq!(runner_config(d.path(), "", &["jest.config.js".to_string()]).test_globs, vec!["re:checks/a[.]js$"]);
    }

    #[test]
    fn computed_test_match_or_test_regex_makes_the_config_unreadable() {
        for text in ["module.exports = { testMatch: [pick()] };", "module.exports = { testRegex: buildRe() };", "module.exports = { testMatch: ['**/*.js', `${dir}/*.js`] };"] {
            let d = project(&[("jest.config.js", text)]);
            let c = runner_config(d.path(), "", &["jest.config.js".to_string()]);
            assert!(c.test_globs.contains(&UNREADABLE_TESTS.to_string()), "{text}");
        }
        let d = project(&[("jest.config.js", "module.exports = { testMatch: ['**/*.spec.js'] };")]);
        let c = runner_config(d.path(), "", &["jest.config.js".to_string()]);
        assert!(!c.test_globs.contains(&UNREADABLE_TESTS.to_string()));
    }

    #[test]
    fn test_regex_or_test_match_built_by_concatenation_is_unreadable() {
        // `"a" + "b"` is an expression: the first string alone is not the whole value.
        let d = project(&[("jest.config.js", "module.exports = { testRegex: \"\\\\.unit\\\\.js$\" + \"|\\\\.integration\\\\.js$\" };")]);
        assert!(runner_config(d.path(), "", &["jest.config.js".to_string()]).test_globs.contains(&UNREADABLE_TESTS.to_string()));
        let d = project(&[("jest.config.js", "module.exports = { testMatch: ['**/*.js'].concat(extra) };")]);
        assert!(runner_config(d.path(), "", &["jest.config.js".to_string()]).test_globs.contains(&UNREADABLE_TESTS.to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn bundler_aliases_never_opens_a_file_that_is_not_a_config() {
        // A named pipe in the project would block a read forever; only config files are opened.
        let d = project(&[]);
        let fifo = d.path().join("pipe.txt");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().expect("mkfifo").success());
        let (tx, rx) = std::sync::mpsc::channel();
        let root = d.path().to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(bundler_aliases(&root, ""));
        });
        assert!(rx.recv_timeout(std::time::Duration::from_secs(10)).is_ok(), "bundler_aliases blocked on a file that is not a config");
    }

    #[test]
    fn vite_alias_is_read_from_the_config() {
        let d = project(&[("vite.config.ts", "import path from 'node:path'\nexport default defineConfig({ resolve: { alias: { '@': path.resolve(__dirname, './src') } } })\n")]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&("@".to_string(), vec!["src".to_string()])), "{:?}", t.aliases);
    }

    #[test]
    fn jest_module_name_mapper_and_module_paths_are_read() {
        let d = project(&[("jest.config.js", "module.exports = { moduleNameMapper: { '^@/(.*)$': '<rootDir>/src/$1' }, modulePaths: ['<rootDir>/lib'] };")]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&("re:^@/(.*)$".to_string(), vec!["src/$1".to_string()])), "{:?}", t.aliases);
        assert!(t.aliases.contains(&(String::new(), vec!["lib".to_string()])), "{:?}", t.aliases);
    }

    #[test]
    fn jest_module_directories_other_than_node_modules_are_unreadable() {
        let d = project(&[("jest.config.js", "module.exports = { moduleDirectories: ['node_modules', 'src'] };")]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&(String::new(), vec![UNREADABLE.to_string()])), "{:?}", t.aliases);
        let d = project(&[("jest.config.js", "module.exports = { moduleDirectories: ['node_modules'] };")]);
        assert!(load_tsconfig(d.path(), "").aliases.is_empty());
    }

    #[test]
    fn config_that_merges_or_imports_another_config_widens_aliases() {
        // resolve.alias lives in vite.base.ts, which this reader does not follow
        let d = project(&[
            ("vite.config.ts", "import { mergeConfig } from 'vite'\nimport base from './vite.base'\nexport default mergeConfig(base, { plugins: [] })\n"),
            ("vite.base.ts", "export default { resolve: { alias: { '@': path.resolve(__dirname, './src') } } }\n"),
        ]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&("re:.*".to_string(), vec![UNREADABLE.to_string()])), "{:?}", t.aliases);
        // a spread of a base object is the same delegation
        let d = project(&[("vite.config.ts", "export default { ...base, plugins: [] }\n")]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&("re:.*".to_string(), vec![UNREADABLE.to_string()])), "{:?}", t.aliases);
    }

    #[test]
    fn alias_maps_that_cannot_be_read_are_marked_unreadable() {
        // imported from elsewhere: any bare specifier may be covered
        let d = project(&[("vite.config.ts", "import { aliasMap } from './aliases'\nexport default { resolve: { alias: aliasMap } }\n")]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&("re:.*".to_string(), vec![UNREADABLE.to_string()])), "{:?}", t.aliases);
        // a computed target: only the specifiers under its prefix
        let d = project(&[("vite.config.ts", "export default { resolve: { alias: { '@': makeDir() } } }\n")]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&("@".to_string(), vec![UNREADABLE.to_string()])), "{:?}", t.aliases);
    }
}
