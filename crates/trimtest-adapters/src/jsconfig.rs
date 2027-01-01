//! JS/TS project configuration that decides what imports resolve to: tsconfig/jsconfig (JSONC,
//! `extends`, `baseUrl`, `paths`), package.json `imports`, workspace packages, and the parts of
//! Jest/Vitest config that name test files and setup files.
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;
use trimtest_core::adapter::{join, normalize, parent};
use trimtest_graph::{js_dirname_consts, Lang};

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
    let mut cfg = tsconfig_paths(root, dir);
    cfg.aliases.extend(bundler_aliases(root, dir));
    cfg
}

/// The `paths` and `baseUrl` of a directory's tsconfig files.
pub fn tsconfig_paths(root: &Path, dir: &str) -> TsConfig {
    let mut cfg = TsConfig::default();
    let mut primary = None;
    for name in ["tsconfig.json", "jsconfig.json"] {
        if let Some(l) = load_file(root, &join(dir, name), 0) {
            cfg = TsConfig { aliases: l.paths.into_iter().collect(), base_url: l.base_url };
            primary = Some(join(dir, name));
            break;
        }
    }
    // Solution-style projects keep `paths` in `tsconfig.app.json` and friends, reached through `references`
    // or just sitting next to the main file: an alias from any of them may be what an import means.
    let mut pending: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root.join(dir)) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if (n.starts_with("tsconfig") || n.starts_with("jsconfig")) && n.ends_with(".json") {
                pending.push(join(dir, &n));
            }
        }
    }
    pending.extend(primary.clone());
    let mut seen: std::collections::BTreeSet<String> = Default::default();
    while let Some(rel) = pending.pop() {
        if !seen.insert(rel.clone()) || seen.len() > 64 {
            continue;
        }
        if primary.as_deref() != Some(rel.as_str()) {
            if let Some(l) = load_file(root, &rel, 0) {
                cfg.aliases.extend(l.paths);
            }
        }
        let Some(v) = std::fs::read_to_string(root.join(&rel)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&strip_jsonc(&t)).ok()) else { continue };
        for r in v["references"].as_array().into_iter().flatten().filter_map(|r| r["path"].as_str()) {
            let Some(mut p) = normalize(&join(parent(&rel), r)) else { continue };
            if !p.ends_with(".json") {
                p = join(&p, "tsconfig.json");
            }
            pending.push(p);
        }
    }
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
            out.extend(config_delegates(&text).then(unreadable_everything));
            let dirs = js_dirname_consts(Lang::from_path(&n).unwrap_or(Lang::JavaScript), &text);
            out.extend(vite_aliases(&text, dir, &dirs));
        } else {
            // A delegated Jest config may supply `moduleNameMapper` entries this reader cannot see.
            out.extend(config_delegates(&text).then(unreadable_mapper));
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

fn unreadable_everything() -> (String, Vec<String>) {
    (String::new(), vec![UNREADABLE.to_string()])
}

/// An unreadable Jest `moduleNameMapper`: it may map any module name, relative ones included (a plain
/// empty prefix would cover bare specifiers only).
fn unreadable_mapper() -> (String, Vec<String>) {
    (format!("{RE_PREFIX}.*"), vec![UNREADABLE.to_string()])
}

/// Does a bundler/Jest config take part of its settings from elsewhere (`mergeConfig(...)`, a spread
/// `...base`, or a relative import/require of another file)? Such a config's aliases may live in a file
/// this reader does not follow, so its alias map is unreadable. A mention inside a comment or a plain
/// string (`// we used mergeConfig(...)`) is not a delegation; anything [`prose`] cannot place stays code.
fn config_delegates(text: &str) -> bool {
    static DELEGATE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = DELEGATE.get_or_init(|| regex::Regex::new(r#"mergeConfig\s*\(|\.\.\.\s*[\w$(\[]|(?:\bfrom\s*|\brequire\s*\(\s*|\bimport\s*\(\s*)['"`]\.\.?/"#).unwrap());
    let p = prose(text);
    re.find_iter(text).any(|m| !p.hidden[m.start()])
}

/// Does a Vite or Vitest config of project `dir` take settings from a file this reader does not follow?
pub fn bundler_config_delegates(root: &Path, dir: &str) -> bool {
    let Ok(rd) = std::fs::read_dir(root.join(dir)) else { return true };
    rd.flatten().any(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        (n.starts_with("vite.config.") || n.starts_with("vitest.config.") || n.starts_with("vitest.workspace.")) && std::fs::read_to_string(e.path()).map_or(true, |t| config_delegates(&t))
    })
}

/// Could any tsconfig of the repository set `option`? The one nearest to a source file applies to it, wherever the
/// Vitest project is, so all of them count, with what they `extends`. A preset from a package, or a file that cannot be
/// read, may set anything.
pub fn tsconfig_may_mention(root: &Path, option: &str) -> bool {
    let mut pending: Vec<String> = Vec::new();
    let mut dirs = vec![String::new()];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(root.join(&dir)).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if n != "node_modules" && n != ".git" {
                    dirs.push(join(&dir, &n));
                }
            } else if n.starts_with("tsconfig") && n.ends_with(".json") {
                pending.push(join(&dir, &n));
            }
        }
    }
    let mut seen: std::collections::BTreeSet<String> = Default::default();
    while let Some(rel) = pending.pop() {
        if !seen.insert(rel.clone()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(&rel)) else { return true };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(&text)) else { return true };
        if text.contains(option) {
            return true;
        }
        let mut bases = Vec::new();
        collect_strings(&v["extends"], &mut bases);
        for b in bases {
            // The `@tsconfig/*` presets set the language level and strictness only.
            if b.starts_with("@tsconfig/") {
                continue;
            }
            let Some(p) = b.starts_with('.').then(|| normalize(&join(parent(&rel), &b))).flatten() else { return true };
            pending.push(if p.ends_with(".json") { p } else { format!("{p}.json") });
        }
    }
    false
}

/// Vite `resolve.alias`: an object (`{ '@': dir }`) or a list of `{ find, replacement }`. `dirs` names the
/// config's constants that hold its own directory (see [`js_dirname_consts`]).
fn vite_aliases(text: &str, dir: &str, dirs: &[String]) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for v in key_values(text, "alias") {
        match v {
            Some(Lit::Map(entries)) => {
                for (key, val) in entries {
                    match key {
                        Some(k) => match vite_target(&val, dir, dirs) {
                            Some(d) => out.push((k, vec![d])),
                            None => out.push((k, vec![UNREADABLE.to_string()])),
                        },
                        None => out.push(unreadable_everything()),
                    }
                }
            }
            Some(Lit::List(items)) => {
                for item in items {
                    let Lit::Map(entries) = item else {
                        out.push(unreadable_everything());
                        continue;
                    };
                    let field = |name: &str| entries.iter().find(|(k, _)| k.as_deref() == Some(name)).map(|(_, v)| v.clone());
                    match (field("find"), field("replacement")) {
                        (Some(Lit::Str(f)), Some(r)) => match vite_target(&r, dir, dirs) {
                            Some(d) => out.push((f, vec![d])),
                            None => out.push((f, vec![UNREADABLE.to_string()])),
                        },
                        // `^name$` matches exactly one specifier and Vite replaces all of it: an exact alias. A
                        // `$` in the replacement means something to `String.replace`, so it is not read.
                        (Some(Lit::Re(src)), Some(r)) => match (anchored_literal(&src), vite_target(&r, dir, dirs)) {
                            (Some(name), Some(d)) if !replacement_text(&r).contains('$') => out.push(re_entry(&format!("^{}$", regex::escape(&name)), vec![d])),
                            // A pattern: only the specifiers it matches may be covered.
                            _ => out.push(re_entry(&src, vec![UNREADABLE.to_string()])),
                        },
                        _ => out.push(unreadable_everything()),
                    }
                }
            }
            _ => out.push(unreadable_everything()),
        }
    }
    out
}

/// A Vite alias target: a string, `path.resolve(base, 'x')` / `path.join(base, 'x')` where `base` is
/// `__dirname`, `import.meta.dirname` or one of `dirs`, or `fileURLToPath(new URL('x', import.meta.url))`.
fn vite_target(v: &Lit, dir: &str, dirs: &[String]) -> Option<String> {
    static DIRNAME: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static URL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let lit = match v {
        Lit::Str(s) => s.clone(),
        Lit::Expr(raw) => {
            let dirname = DIRNAME.get_or_init(|| regex::Regex::new(r#"^(?:path\.)?(?:resolve|join)\(\s*(import\.meta\.dirname|[A-Za-z_$][\w$]*)\s*,\s*['"`]([^'"`]*)['"`]\s*,?\s*\)$"#).unwrap());
            let url = URL.get_or_init(|| regex::Regex::new(r#"^fileURLToPath\(\s*new URL\(\s*['"`]([^'"`]*)['"`]\s*,\s*import\.meta\.url\s*\)\s*\)$"#).unwrap());
            match dirname.captures(raw) {
                Some(caps) if matches!(&caps[1], "__dirname" | "import.meta.dirname") || dirs.iter().any(|d| d == &caps[1]) => caps[2].to_string(),
                Some(_) => return None,
                None => url.captures(raw)?[1].to_string(),
            }
        }
        _ => return None,
    };
    let rel = lit.trim_start_matches("./").trim_start_matches('/');
    normalize(&join(dir, rel))
}

/// The text a replacement is written with, for the `$` check of a regex alias.
fn replacement_text(v: &Lit) -> &str {
    match v {
        Lit::Str(s) | Lit::Expr(s) => s,
        _ => "",
    }
}

/// The name a JS regex source `^name$` matches when it is that and nothing else: no metacharacter, and
/// plain escapes. `None` for anything else.
pub(crate) fn anchored_literal(src: &str) -> Option<String> {
    regex_literal(src.strip_prefix('^')?.strip_suffix('$')?)
}

/// The text a JS regex source matches when it is plain text, with escapes only of `/ . - @`.
pub(crate) fn regex_literal(body: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                e @ ('/' | '.' | '-' | '@') => out.push(e),
                _ => return None,
            },
            '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' => return None,
            c => out.push(c),
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Jest `moduleNameMapper` (regex -> target, or a list of targets), `modulePaths` and `moduleDirectories`.
fn jest_aliases(text: &str, dir: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for v in key_values(text, "moduleNameMapper") {
        let Some(Lit::Map(entries)) = v else {
            out.push(unreadable_mapper());
            continue;
        };
        for (key, val) in entries {
            let Some(k) = key else {
                out.push(unreadable_mapper());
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
            None => out.push(unreadable_everything()),
        }
    }
    for v in key_values(text, "moduleDirectories") {
        // `node_modules` is the default; any other directory name is searched for at every level.
        match strings(v) {
            Some(dirs) if dirs.iter().all(|d| d == "node_modules") => {}
            _ => out.push(unreadable_everything()),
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
pub(crate) fn re_entry(src: &str, targets: Vec<String>) -> (String, Vec<String>) {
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
        // Conditions nest (`{"node": {"import": ...}, "default": ...}`): every leaf is a candidate target.
        let mut targets = Vec::new();
        collect_strings(val, &mut targets);
        let dirs: Vec<String> = targets.iter().filter_map(|t| normalize(&join(dir, t.trim_end_matches('*')))).collect();
        if !dirs.is_empty() {
            out.push((k.trim_end_matches('*').to_string(), dirs));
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
#[cfg(test)]
pub fn workspace_packages(root: &Path, dir: &str) -> Vec<WsPkg> {
    enclosing_workspace(root, dir).map(|(ws_root, patterns)| member_packages(root, &ws_root, &patterns)).unwrap_or_default()
}

/// [`workspace_packages`] for many projects of one repository: a workspace is read once, not once per member.
pub struct Workspaces<'a> {
    root: &'a Path,
    members: HashMap<String, Rc<Vec<WsPkg>>>,
    imports: HashMap<String, Imports>,
}

type Imports = Rc<Vec<(String, Vec<String>)>>;

impl<'a> Workspaces<'a> {
    pub fn new(root: &'a Path) -> Workspaces<'a> {
        Workspaces { root, members: HashMap::new(), imports: HashMap::new() }
    }

    pub fn packages(&mut self, dir: &str) -> Rc<Vec<WsPkg>> {
        let Some((ws_root, patterns)) = enclosing_workspace(self.root, dir) else { return Rc::default() };
        self.members.entry(ws_root).or_insert_with_key(|ws_root| Rc::new(member_packages(self.root, ws_root, &patterns))).clone()
    }

    /// [`package_imports`]
    pub fn imports(&mut self, dir: &str) -> Imports {
        self.imports.entry(dir.to_string()).or_insert_with(|| Rc::new(package_imports(self.root, dir))).clone()
    }
}

/// The directory and the member patterns of the nearest workspace root at or above `dir`.
fn enclosing_workspace(root: &Path, dir: &str) -> Option<(String, Vec<String>)> {
    let mut d = dir.to_string();
    loop {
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
            return Some((d, pats));
        }
        if d.is_empty() {
            return None;
        }
        d = parent(&d).to_string();
    }
}

fn member_packages(root: &Path, ws_root: &str, patterns: &[String]) -> Vec<WsPkg> {
    let mut members: Vec<String> = Vec::new();
    for p in patterns.iter().filter(|p| !p.starts_with('!')) {
        let p = p.trim_start_matches("./").trim_end_matches('/');
        if p.contains('*') && p.strip_suffix("/*").is_none_or(|b| b.contains('*')) {
            // Any other glob (`packages/*/plugins/*`, `apps/**`): match it against every directory below.
            let pat = join(ws_root, p);
            let mut stack = vec![ws_root.to_string()];
            let mut visited = 0usize;
            while let Some(d) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(root.join(&d)) else { continue };
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().to_string();
                    if !e.path().is_dir() || n == "node_modules" || n.starts_with('.') || visited > 20_000 {
                        continue;
                    }
                    visited += 1;
                    let rel = join(&d, &n);
                    if trimtest_core::glob::matches(&pat, &rel) {
                        members.push(rel.clone());
                    }
                    stack.push(rel);
                }
            }
        } else if let Some(base) = p.strip_suffix("/*").or_else(|| p.strip_suffix("/**")) {
            if let Ok(rd) = std::fs::read_dir(root.join(join(ws_root, base))) {
                for e in rd.flatten() {
                    if e.path().is_dir() {
                        members.push(join(&join(ws_root, base), &e.file_name().to_string_lossy()));
                    }
                }
            }
        } else if !p.contains('*') {
            members.push(join(ws_root, p));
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
    /// A regex literal `/.../flags`: the source, with the `i`, `m` and `s` flags as an inline `(?ims)` prefix.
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
                let ch = self.s.get(self.i + 1..)?.chars().next()?;
                out.push(match ch {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    other => other,
                });
                self.i += 1 + ch.len_utf8();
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
        let src = self.s.get(start..self.i)?;
        self.i += 1;
        let flags_start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.i += 1;
        }
        // Flags that change what matches become inline flags, which the Rust engine reads the same way.
        let inline: String = self.s[flags_start..self.i].chars().filter(|f| matches!(f, 'i' | 'm' | 's')).collect();
        Some(if inline.is_empty() { src.to_string() } else { format!("(?{inline}){src}") })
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

/// Where a JS/JSON config's comments and string literals are, so a key is looked for in code only.
struct Prose {
    /// Per byte: inside a comment, or between the quotes of a plain string literal.
    hidden: Vec<bool>,
    /// `(start, end)` of each plain string literal, quotes included.
    strings: Vec<(usize, usize)>,
}

/// Find comments and plain string literals. Whatever this cannot place for certain stays code, so a
/// key there is still read (and widens if unreadable): a regex literal, a template literal with
/// `${...}`, an unterminated string.
fn prose(text: &str) -> Prose {
    let b = text.as_bytes();
    let mut p = Prose { hidden: vec![false; b.len()], strings: Vec::new() };
    let mut i = 0;
    // The last code byte that is not whitespace: decides whether a `/` starts a regex literal.
    let mut prev: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            let end = text[i..].find('\n').map_or(b.len(), |n| i + n);
            p.hidden[i..end].fill(true);
            i = end;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let end = text[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2);
            p.hidden[i..end].fill(true);
            i = end;
        } else if c == b'/' && prev.is_none_or(|q| b"(,=:[!&|?{};".contains(&q)) {
            // A regex literal: skipped so a quote or `//` inside it starts nothing; it stays code.
            i = regex_end(b, i).unwrap_or(i + 1);
            prev = Some(b'/');
        } else if c == b'\'' || c == b'"' {
            match quoted_end(b, i, c) {
                Some(end) => {
                    p.hidden[i + 1..end - 1].fill(true);
                    p.strings.push((i, end));
                    i = end;
                }
                None => i += 1,
            }
            prev = Some(c);
        } else if c == b'`' {
            // A template literal is hidden only when it has no `${...}`, which is code.
            match template_end(b, i) {
                Some((end, plain)) => {
                    if plain {
                        p.hidden[i + 1..end - 1].fill(true);
                    }
                    i = end;
                }
                None => i += 1,
            }
            prev = Some(c);
        } else {
            if !c.is_ascii_whitespace() {
                prev = Some(c);
            }
            i += 1;
        }
    }
    p
}

/// End (exclusive) of a `'`/`"` string opening at `i`; `None` if a line ends first.
fn quoted_end(b: &[u8], i: usize, q: u8) -> Option<usize> {
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'\n' => return None,
            c if c == q => return Some(j + 1),
            _ => j += 1,
        }
    }
    None
}

/// End (exclusive) of a template literal opening at `i`, and whether it has no `${...}`.
fn template_end(b: &[u8], i: usize) -> Option<(usize, bool)> {
    let mut j = i + 1;
    let mut plain = true;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'`' => return Some((j + 1, plain)),
            b'$' if b.get(j + 1) == Some(&b'{') => {
                plain = false;
                j += 2;
                let mut depth = 1;
                while depth > 0 {
                    match *b.get(j)? {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        q @ (b'\'' | b'"') => {
                            j = quoted_end(b, j, q)?;
                            continue;
                        }
                        b'`' => {
                            j = template_end(b, j)?.0;
                            continue;
                        }
                        _ => {}
                    }
                    j += 1;
                }
            }
            _ => j += 1,
        }
    }
    None
}

/// End (exclusive) of a regex literal opening at `i`, flags included; `None` if a line ends first.
fn regex_end(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    let mut class = false;
    loop {
        match *b.get(j)? {
            b'\\' => j += 2,
            b'\n' => return None,
            b'[' => {
                class = true;
                j += 1;
            }
            b']' => {
                class = false;
                j += 1;
            }
            b'/' if !class => break,
            _ => j += 1,
        }
    }
    j += 1;
    while b.get(j).is_some_and(|c| c.is_ascii_alphabetic()) {
        j += 1;
    }
    Some(j)
}

/// Each occurrence of `key` in `text` (as a bare or quoted name), read as the value after its colon.
/// `None` where the occurrence is not followed by a readable value: such a config cannot be trusted.
/// Occurrences in comments and inside other strings (`// no alias here`, `'see alias docs'`) are not
/// the key and are skipped; a shorthand `{ alias }` or `resolve.alias = x` is code, so still `None`.
fn key_values(text: &str, key: &str) -> Vec<Option<Lit>> {
    let re = regex::Regex::new(&format!(r#"["']?\b{}\b["']?"#, regex::escape(key))).unwrap();
    let p = prose(text);
    re.find_iter(text)
        .filter(|m| {
            // The key itself sits at the first word byte of the match.
            let k = m.start() + m.as_str().find(|c: char| c != '"' && c != '\'').unwrap_or(0);
            !p.hidden[k] || p.strings.contains(&(m.start(), m.end()))
        })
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
                    if g.starts_with('!') {
                        continue;
                    }
                    // Extglobs (`@(spec|test)`) are not understood by our glob engine: silently matching
                    // nothing would classify real tests as source files.
                    if !crate::jsdiscovery::usable_glob(&g) {
                        cfg.test_globs.push(UNREADABLE_TESTS.to_string());
                    } else {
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
        assert!(t.aliases.contains(&(String::new(), vec![UNREADABLE.to_string()])), "{:?}", t.aliases);
        // a spread of a base object is the same delegation
        let d = project(&[("vite.config.ts", "export default { ...base, plugins: [] }\n")]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&(String::new(), vec![UNREADABLE.to_string()])), "{:?}", t.aliases);
    }

    #[test]
    fn delegation_mentioned_in_a_comment_or_a_string_does_not_widen() {
        // a comment or a string that only names a delegation is not one
        for text in [
            "// we used to mergeConfig(base, ...) here\nexport default { test: {} }\n",
            "/* see ...base in the old setup, and require('./old') */\nexport default { test: {} }\n",
            "// import x from './shared'\nexport default { test: {} }\n",
            "export default { test: { name: 'from ./src ...all' } }\n",
            "export default { test: { name: \"import('./x') and mergeConfig(a)\" } }\n",
        ] {
            assert!(!config_delegates(text), "{text}");
            assert!(!vite(text).contains(&unreadable_everything()), "{text}: {:?}", vite(text));
            let d = project(&[("jest.config.js", text)]);
            assert!(load_tsconfig(d.path(), "").aliases.is_empty(), "jest {text}");
        }
    }

    #[test]
    fn delegation_in_code_next_to_comments_and_strings_still_widens() {
        for text in [
            "// a comment\nexport default mergeConfig(base, { test: {} })\n",
            "import base from './vite.base' // the base config\nexport default base\n",
            "const b = require('./base') /* old */\nmodule.exports = b\n",
            "export default { name: 'x', ...base }\n",
            "export default { url: 'http://x', ...base }\n",
            "const r = /'/; export default { ...base }\n",
            "export default { s: `a ${x} b`, ...base }\n",
            "export default { s: 'unterminated, ...base }\n",
            "export default defineConfig(async () => ({ ...(await import('./base')).default }))\n",
        ] {
            assert!(config_delegates(text), "{text}");
        }
    }

    fn vite(text: &str) -> Vec<(String, Vec<String>)> {
        let d = project(&[("vitest.config.ts", text)]);
        bundler_aliases(d.path(), "")
    }

    #[test]
    fn the_word_alias_in_a_comment_or_a_string_is_not_the_alias_key() {
        // #123: each of these used to make every bare import depend on every file
        for text in [
            "import { defineConfig } from 'vitest/config';\n\n// No alias is configured here.\nexport default defineConfig({ test: {} });\n",
            "/* resolve.alias is not\n   needed: no alias */\nexport default { test: {} };\n",
            "export default { test: { name: 'no alias here' } };\n",
            "export default { test: { name: \"the \\\"alias\\\" docs\" } };\n",
            "export default { test: { name: `no alias here` } };\n",
            "export default { test: { env: { DOCS: 'https://example.com/a' } } }; // alias docs\n",
            "export default { test: { include: [/\\/\\//.source] } }; // alias\n",
            "export default { aliasMap: 1, test: {} };\n",
        ] {
            assert!(vite(text).is_empty(), "{text}: {:?}", vite(text));
        }
        // the key is still read around comments and strings that mention it
        let text = "// the alias below maps '@'\nexport default { test: { name: 'alias test' }, resolve: { alias: { '@': '/src' } } }; /* alias */\n";
        assert_eq!(vite(text), vec![("@".to_string(), vec!["src".to_string()])]);
        let text = "export default { resolve: { \"alias\": { '@': '/src' } } };\n";
        assert_eq!(vite(text), vec![("@".to_string(), vec!["src".to_string()])]);
    }

    #[test]
    fn an_alias_key_that_comments_or_strings_cannot_hide_stays_unreadable() {
        let everything = (String::new(), vec![UNREADABLE.to_string()]);
        for text in [
            // shorthand: the map is a variable this reader cannot see
            "import alias from 'shared';\nexport default { resolve: { alias } };\n",
            "const x = { alias, test: {} };\n",
            "config.resolve.alias = aliases;\n",
            "config.resolve['alias'] = aliases;\n",
            // a `//` inside a string or a regex is not a comment
            "export default { base: 'https://cdn.example.com/', resolve: { alias: aliases } };\n",
            "export default { test: { include: [/https?:\\/\\//], x: 1 }, resolve: { alias: aliases } };\n",
            "export default { test: { include: [/'/], x: 1 }, resolve: { alias: aliases } };\n",
            // a template literal with `${...}` is code
            "export default { resolve: { alias: `${dir}` } };\n",
            "export default { name: `${ { alias: aliases } }` };\n",
            // an unterminated string hides nothing
            "export default { name: 'x, resolve: { alias: aliases } };\n",
        ] {
            assert!(vite(text).contains(&everything), "{text}: {:?}", vite(text));
        }
    }

    #[test]
    fn jest_keys_in_comments_or_strings_are_not_read() {
        let d = project(&[("jest.config.js", "// moduleNameMapper and modulePaths come later, see moduleDirectories\nmodule.exports = { displayName: 'no moduleNameMapper here' };\n")]);
        assert!(load_tsconfig(d.path(), "").aliases.is_empty(), "{:?}", load_tsconfig(d.path(), "").aliases);
        let d = project(&[("jest.config.js", "/* testMatch: nope */\nmodule.exports = { testRegex: '\\\\.unit\\\\.js$' }; // testMatch\n")]);
        assert_eq!(runner_config(d.path(), "", &["jest.config.js".to_string()]).test_globs, vec!["re:\\.unit\\.js$"]);
        // a real but unreadable key still widens
        let d = project(&[("jest.config.js", "// moduleNameMapper below\nmodule.exports = { moduleNameMapper: mapper };\n")]);
        assert!(load_tsconfig(d.path(), "").aliases.contains(&unreadable_mapper()));
    }

    #[test]
    fn alias_maps_that_cannot_be_read_are_marked_unreadable() {
        // imported from elsewhere: any bare specifier may be covered
        let d = project(&[("vite.config.ts", "import { aliasMap } from './aliases'\nexport default { resolve: { alias: aliasMap } }\n")]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&(String::new(), vec![UNREADABLE.to_string()])), "{:?}", t.aliases);
        // a computed target: only the specifiers under its prefix
        let d = project(&[("vite.config.ts", "export default { resolve: { alias: { '@': makeDir() } } }\n")]);
        let t = load_tsconfig(d.path(), "");
        assert!(t.aliases.contains(&("@".to_string(), vec![UNREADABLE.to_string()])), "{:?}", t.aliases);
    }

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (rel, text) in files {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        d
    }

    #[test]
    fn jest_test_match_with_an_extglob_is_unreadable() {
        let d = project(&[("jest.config.js", "module.exports = { testMatch: ['**/*.@(spec|test).js'] };")]);
        let c = runner_config(d.path(), "", &["jest.config.js".to_string()]);
        assert!(c.test_globs.contains(&UNREADABLE_TESTS.to_string()), "{:?}", c.test_globs);
    }

    #[test]
    fn package_imports_read_nested_conditions() {
        let d = tree(&[("package.json", r##"{"imports":{"#db":{"node":{"import":"./src/db-node.js","default":"./src/db.js"},"browser":"./src/db-web.js"}}}"##)]);
        let got = package_imports(d.path(), "");
        let targets: Vec<&String> = got.iter().filter(|(k, _)| k == "#db").flat_map(|(_, v)| v).collect();
        for t in ["src/db-node.js", "src/db.js", "src/db-web.js"] {
            assert!(targets.iter().any(|x| *x == t), "{t} missing from {targets:?}");
        }
    }

    #[test]
    fn tsconfig_references_and_sibling_configs_contribute_aliases() {
        let d = tree(&[
            ("tsconfig.json", r#"{"files":[],"references":[{"path":"./tsconfig.app.json"},{"path":"./packages/lib"}]}"#),
            ("tsconfig.app.json", r##"{"compilerOptions":{"paths":{"@app/*":["src/app/*"]}}}"##),
            ("packages/lib/tsconfig.json", r##"{"compilerOptions":{"paths":{"@lib/*":["src/*"]}}}"##),
            ("tsconfig.node.json", r##"{"compilerOptions":{"paths":{"@node/*":["tools/*"]}}}"##),
        ]);
        let cfg = load_tsconfig(d.path(), "");
        let keys: Vec<&str> = cfg.aliases.iter().map(|(k, _)| k.as_str()).collect();
        for k in ["@app/", "@lib/", "@node/"] {
            assert!(keys.contains(&k), "{k} missing from {keys:?}");
        }
    }

    #[test]
    fn workspace_globs_with_a_star_in_the_middle_are_expanded() {
        let d = tree(&[
            ("package.json", r#"{"workspaces":["packages/*/plugins/*","apps/**"]}"#),
            ("packages/a/plugins/p1/package.json", r#"{"name":"p1","main":"index.js"}"#),
            ("apps/web/deep/package.json", r#"{"name":"deep","main":"index.js"}"#),
        ]);
        let names: Vec<String> = workspace_packages(d.path(), "").into_iter().map(|p| p.name).collect();
        assert!(names.contains(&"p1".to_string()), "{names:?}");
        assert!(names.contains(&"deep".to_string()), "{names:?}");
    }
    fn vite_config(config: &str) -> Vec<(String, Vec<String>)> {
        let d = project(&[("vite.config.ts", config)]);
        bundler_aliases(d.path(), "")
    }

    const ESM: &str = "import { fileURLToPath } from 'node:url'\nimport path, { dirname } from 'node:path'\n";

    #[test]
    fn esm_dirname_constants_are_read_as_the_config_directory() {
        let shared = vec![("@shared".to_string(), vec!["shared/index.ts".to_string()])];
        for (prelude, call) in [
            ("const here = path.dirname(fileURLToPath(import.meta.url))", "path.resolve(here, 'shared/index.ts')"),
            ("const root = dirname(fileURLToPath(import.meta.url));", "path.join(root, './shared/index.ts')"),
            ("export const dir = import.meta.dirname", "resolve(dir, \"shared/index.ts\")"),
            ("", "path.resolve(import.meta.dirname, 'shared/index.ts')"),
            ("const here: string = path.dirname(fileURLToPath(import.meta.url));\nconst f = () => here", "path.resolve(here, 'shared/index.ts')"),
            ("", "path.resolve(\n      __dirname,\n      'shared/index.ts',\n    )"),
        ] {
            let config = format!("{ESM}{prelude}\nexport default defineConfig({{ resolve: {{ alias: [{{ find: '@shared', replacement: {call} }}] }} }})\n");
            assert_eq!(vite_config(&config), shared, "{config}");
            // the object form of `alias` takes the same targets
            let config = format!("{ESM}{prelude}\nexport default defineConfig({{ resolve: {{ alias: {{ '@shared': {call} }} }} }})\n");
            assert_eq!(vite_config(&config), shared, "{config}");
        }
    }

    #[test]
    fn esm_dirname_constant_is_read_from_a_javascript_config() {
        let d = project(&[("vitest.config.mjs", "import path from 'node:path'\nimport { fileURLToPath } from 'node:url'\nconst here = path.dirname(fileURLToPath(import.meta.url))\nconst setup = `${here}/setup.js`\nexport default { root: here, resolve: { alias: { '@shared': path.resolve(here, 'shared') } } }\n")]);
        assert_eq!(bundler_aliases(d.path(), ""), vec![("@shared".to_string(), vec!["shared".to_string()])]);
    }

    #[test]
    fn dirname_constants_that_may_name_something_else_stay_unreadable() {
        let unreadable = vec![("@shared".to_string(), vec![UNREADABLE.to_string()])];
        for prelude in [
            // not a constant
            "let here = path.dirname(fileURLToPath(import.meta.url))",
            "var here = path.dirname(fileURLToPath(import.meta.url))",
            "let here = path.dirname(fileURLToPath(import.meta.url))\nhere = '/elsewhere'",
            // another initializer
            "const here = path.dirname(fileURLToPath(other))",
            "const here = path.dirname(fileURLToPath(import.meta.url)) + '/sub'",
            "const here = process.cwd()",
            // a different name than the alias uses
            "const there = path.dirname(fileURLToPath(import.meta.url))",
            // declared in a nested scope only
            "function f() { const here = path.dirname(fileURLToPath(import.meta.url)); return here }",
            // shadowed or bound again elsewhere
            "const here = path.dirname(fileURLToPath(import.meta.url))\nconst f = (here) => here",
            "const here = path.dirname(fileURLToPath(import.meta.url))\nfunction g() { const here = 'x'; return here }",
            "const here = path.dirname(fileURLToPath(import.meta.url))\nconst { here: other } = obj; for (const here of xs) {}",
            "const here = path.dirname(fileURLToPath(import.meta.url))\ntry {} catch (here) {}",
            "const here = path.dirname(fileURLToPath(import.meta.url))\n;({ here } = obj)",
            "const here = path.dirname(fileURLToPath(import.meta.url))\nhere = '/elsewhere'",
            "const here = path.dirname(fileURLToPath(import.meta.url))\nclass here {}",
            "const here = path.dirname(fileURLToPath(import.meta.url))\nfunction here() {}",
            "const here = path.dirname(fileURLToPath(import.meta.url))\nhere++",
            "import { here } from 'pkg'\nconst here = path.dirname(fileURLToPath(import.meta.url))",
            "const here = path.dirname(fileURLToPath(import.meta.url)), here2 = 1\nconst here = 'x'",
        ] {
            let config = format!("{ESM}{prelude}\nexport default defineConfig({{ resolve: {{ alias: [{{ find: '@shared', replacement: path.resolve(here, 'shared/index.ts') }}] }} }})\n");
            assert_eq!(vite_config(&config), unreadable, "{config}");
        }
        // a computed second argument or more segments is not a literal
        for call in ["path.resolve(__dirname, name)", "path.resolve(__dirname, 'a', 'b')", "path.resolve(import.meta.dirname + '/x', 'a')"] {
            let config = format!("export default {{ resolve: {{ alias: [{{ find: '@shared', replacement: {call} }}] }} }}\n");
            assert_eq!(vite_config(&config), unreadable, "{config}");
        }
    }

    #[test]
    fn anchored_literal_regex_alias_is_an_exact_alias() {
        for find in ["/^@shared$/", r"/^\@shared$/"] {
            let config = format!("export default {{ resolve: {{ alias: [{{ find: {find}, replacement: path.resolve(__dirname, 'shared/index.ts') }}] }} }}\n");
            assert_eq!(vite_config(&config), vec![("re:^@shared$".to_string(), vec!["shared/index.ts".to_string()])], "{config}");
        }
        let config = r"export default { resolve: { alias: [{ find: /^@my\-org\/ui\.kit$/, replacement: './packages/ui/src/index.ts' }] } }";
        assert_eq!(vite_config(config), vec![(r"re:^@my\-org/ui\.kit$".to_string(), vec!["packages/ui/src/index.ts".to_string()])]);
    }

    #[test]
    fn regex_aliases_that_are_not_an_exact_name_stay_unreadable() {
        for (find, replacement) in [
            // capture groups and `$n`
            (r"/^@shared\/(.*)$/", "path.resolve(__dirname, 'shared/$1')"),
            ("/^@(shared)$/", "path.resolve(__dirname, '$1/index.ts')"),
            // a `$` pattern in the replacement means something to String.replace
            ("/^@shared$/", "'./shared/$&.ts'"),
            // only part of the name is replaced when the pattern is not anchored at both ends
            ("/^@shared/", "path.resolve(__dirname, 'shared')"),
            ("/@shared$/", "path.resolve(__dirname, 'shared')"),
            // metacharacters, alternation, flags
            ("/^@shared.x$/", "path.resolve(__dirname, 'shared')"),
            ("/^@(a|b)$/", "path.resolve(__dirname, 'shared')"),
            ("/^@shared$/i", "path.resolve(__dirname, 'shared')"),
            (r"/^@shared\d$/", "path.resolve(__dirname, 'shared')"),
            // an unreadable replacement
            ("/^@shared$/", "makeDir()"),
        ] {
            let config = format!("export default {{ resolve: {{ alias: [{{ find: {find}, replacement: {replacement} }}] }} }}\n");
            let got = vite_config(&config);
            assert_eq!(got.len(), 1, "{config}");
            assert_eq!(got[0].1, vec![UNREADABLE.to_string()], "{config}");
        }
    }

    #[test]
    fn regex_flags_are_kept_for_unreadable_regex_aliases() {
        // `/^@shared$/i` also covers `@SHARED`
        let got = vite_config("export default { resolve: { alias: [{ find: /^@shared$/i, replacement: x() }] } }\n");
        assert_eq!(got, vec![("re:(?i)^@shared$".to_string(), vec![UNREADABLE.to_string()])]);
    }
}
