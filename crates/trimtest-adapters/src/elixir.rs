//! Elixir (ExUnit) through `mix test`. Static tier only: there is no recording.
//!
//! Modules are the unit of dependency. A file provides every `defmodule` / `defprotocol` / `defimpl` it declares and
//! depends on every module name it writes out (aliases are expanded, so `alias MyApp.Accounts, as: A` and
//! `alias MyApp.{Repo, Mailer}` both resolve). `use`, `import`, `require`, `alias`, `@behaviour`, `%Struct{}` and plain calls
//! are all just module names in the text, so one rule covers them.
//!
//! What the text cannot show is made explicit:
//! - a protocol call depends on every `defimpl` of that protocol;
//! - `Application.get_env` and friends depend on every module the `config/` files name;
//! - every test depends on the modules `mix.exs` and `test/test_helper.exs` name (the application's supervision tree and
//!   test setup run before any test);
//! - `Code.eval_*`, `Module.concat`, `String.to_atom` and similar make a file depend on every file of the adapter.
//!
//! `mix.exs`, `mix.lock`, `config/*.exs`, `test_helper.exs` and migrations are full-run triggers. One adapter covers an
//! umbrella: each test runs from its app directory. `deps/` and `_build/` are not tracked.
use crate::pathdeps;
use crate::util::re;
use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, parent, strip_root, under_root};
use trimtest_core::{hash_str, Adapter, Command, Extracted, Index};

/// One Mix project (the root, or an umbrella child).
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub dir: String,
    /// Repo-relative test directories (`test_paths`, default `test`).
    pub test_paths: Vec<String>,
    /// Basename glob of test files (`test_pattern`, default `*_test.exs`).
    pub pattern: String,
    /// `test_paths` / `test_pattern` is set but not a literal we can read: any `.exs` may be a test.
    pub any_exs: bool,
}

pub struct Elixir {
    pub root: String,
    pub apps: Vec<App>,
    pub umbrella: bool,
}

fn parse_app(dir: &str, mix: &str) -> App {
    static PATHS: OnceLock<Regex> = OnceLock::new();
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    static STR: OnceLock<Regex> = OnceLock::new();
    let mut test_paths: Vec<String> = Vec::new();
    let mut any_exs = false;
    if let Some(c) = re(&PATHS, r"test_paths:\s*\[([^\]]*)\]").captures(mix) {
        for s in re(&STR, r#""([^"]+)""#).captures_iter(&c[1]) {
            if let Some(p) = trimtest_core::adapter::normalize(&join(dir, &s[1])) {
                test_paths.push(p);
            }
        }
    }
    static KEY: OnceLock<Regex> = OnceLock::new();
    static ARR: OnceLock<Regex> = OnceLock::new();
    // A `test_paths:` whose value is not a list of plain string literals (a call, `<>`, a variable).
    let paths_key = re(&KEY, r"\btest_paths:").is_match(mix);
    let plain = re(&ARR, r##"test_paths:\s*\[(?:\s*"[^"]+"\s*,?)*\s*\]"##).is_match(mix);
    if paths_key && (!plain || test_paths.is_empty()) {
        any_exs = true;
    }
    if test_paths.is_empty() {
        test_paths.push(join(dir, "test"));
    }
    let pattern = re(&PATTERN, r#"test_pattern:\s*"([^"]+)""#).captures(mix).map(|c| c[1].to_string());
    if pattern.is_none() && mix.contains("test_pattern:") {
        any_exs = true;
    }
    let pattern = pattern.unwrap_or_else(|| "*_test.exs".into());
    App { dir: dir.to_string(), test_paths, pattern, any_exs }
}

impl Elixir {
    /// Read every `mix.exs` under `root`. `markers` maps a directory to the file names in it.
    pub fn load(repo: &Path, root: &str, markers: &BTreeMap<String, Vec<String>>) -> Elixir {
        let mut files = Vec::new();
        for (dir, names) in markers {
            if under_root(root, dir) && names.iter().any(|n| n == "mix.exs") && !dir.split('/').any(|c| c == "deps" || c == "_build") {
                files.push((dir.clone(), std::fs::read_to_string(repo.join(dir).join("mix.exs")).unwrap_or_default()));
            }
        }
        Elixir::from_texts(root, &files)
    }

    pub fn from_texts(root: &str, mixes: &[(String, String)]) -> Elixir {
        let mut apps: Vec<App> = mixes.iter().map(|(d, t)| parse_app(d, t)).collect();
        if apps.is_empty() {
            apps.push(parse_app(root, ""));
        }
        let umbrella = mixes.iter().any(|(d, t)| d == root && t.contains("apps_path"));
        Elixir { root: root.to_string(), apps, umbrella }
    }

    /// The deepest Mix project above `rel`.
    fn app_of(&self, rel: &str) -> Option<&App> {
        self.apps.iter().filter(|a| under_root(&a.dir, rel)).max_by_key(|a| a.dir.len())
    }

    fn is_test_path(&self, rel: &str) -> bool {
        if ext(rel) != "exs" {
            return false;
        }
        let name = file_name(rel);
        self.app_of(rel)
            .map(|a| {
                if a.any_exs {
                    !is_config_file(rel) && !matches!(name, "mix.exs" | "test_helper.exs")
                } else {
                    a.test_paths.iter().any(|t| under_root(t, rel)) && trimtest_core::glob::matches(&a.pattern, name)
                }
            })
            .unwrap_or(false)
    }

    /// Chains resolved through `provides` entries of the given kind (`cfgref:` / `bootref:`).
    fn referenced(&self, kind: &str, idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
        for (k, _) in idx.provides.range(kind.to_string()..).take_while(|(k, _)| k.starts_with(kind)) {
            out.extend(module_files(&k[kind.len()..], idx));
        }
        out
    }
}

fn module_files(chain: &str, idx: &Index) -> Vec<String> {
    let mut v = idx.provided(&format!("m:{chain}"));
    v.extend(idx.provided(&format!("impl:{chain}")));
    v
}

fn chain_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b[A-Z][A-Za-z0-9_]*(?:\.[A-Z][A-Za-z0-9_]*)*")
}

fn opaque_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        r"\bCode\.(?:eval_\w+|compile_\w+|require_file|load_file)|Module\.(?:concat|safe_concat)|String\.to_(?:existing_)?atom|binary_to_(?:existing_)?atom|\bimport_file\b|Mix\.Task\.run|\bMix\.install|\bapply\b|\bfunction_exported\?",
    )
}

fn config_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\bApplication\.(?:get|fetch|compile|get_all)_env!?|:application\.get_env|\bConfig\.|\bimport_config\b")
}

fn io_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\bFile\.|priv_dir|app_dir|\bEEx\b|embed_templates|@external_resource|\bGettext\b|Phoenix\.Template|__DIR__")
}

fn template_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\bPhoenix\.(?:View|LiveView|LiveComponent|Component)\b|~H\b|\bPhoenix\.Template")
}

/// Source with comments removed and string / sigil / heredoc text blanked. Code inside `#{..}` interpolation is kept,
/// since `"#{apply(m, :f, [])}"` is a call.
fn code_only(src: &str) -> String {
    let b = src.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    let push_interp = |out: &mut String, from: usize, to: usize| {
        let mut j = from;
        while let Some(p) = src[j..to].find("#{") {
            let start = j + p + 2;
            let mut depth = 1;
            let mut k = start;
            while k < to && depth > 0 {
                match b[k] {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => {}
                }
                k += 1;
            }
            out.push(' ');
            out.push_str(&code_only(&src[start..k.saturating_sub(1).max(start)]));
            j = k;
        }
    };
    while i < n {
        let c = b[i];
        match c {
            b'#' => {
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' | b'\'' => {
                let end = if src[i..].starts_with("\"\"\"") || src[i..].starts_with("'''") { skip_heredoc(src, i) } else { skip_quoted(b, i, c, true) }.min(n);
                push_interp(&mut out, i, end);
                out.push(' ');
                i = end;
            }
            b'~' if i + 1 < n && b[i + 1].is_ascii_alphabetic() => {
                let mut j = i + 1;
                while j < n && b[j].is_ascii_alphabetic() {
                    j += 1;
                }
                if j < n && matches!(b[j], b'/' | b'|' | b'"' | b'\'' | b'(' | b'[' | b'{' | b'<') {
                    let end = if src[j..].starts_with("\"\"\"") || src[j..].starts_with("'''") {
                        skip_heredoc(src, j)
                    } else {
                        let close = match b[j] {
                            b'(' => b')',
                            b'[' => b']',
                            b'{' => b'}',
                            b'<' => b'>',
                            d => d,
                        };
                        skip_quoted(b, j, close, false)
                    }
                    .min(n);
                    // `~H` templates and lowercase sigils may hold code; keep their interpolations.
                    push_interp(&mut out, j, end);
                    out.push(' ');
                    i = end;
                } else {
                    out.push('~');
                    i += 1;
                }
            }
            _ => {
                let len = src[i..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
                out.push_str(&src[i..i + len]);
                i += len;
            }
        }
    }
    out
}

const DATA_EXT: &[&str] = &["eex", "heex", "leex", "sface", "po", "pot", "json", "csv", "txt", "md", "yml", "yaml", "xml", "html", "sql", "bin", "dat"];

fn is_config_file(rel: &str) -> bool {
    let name = file_name(rel);
    ext(rel) == "exs" && (parent(rel).rsplit('/').next() == Some("config") || name == "runtime.exs")
}

/// Close of the string, sigil or charlist whose opening quote is at `i` (index just past it).
fn skip_quoted(b: &[u8], i: usize, quote: u8, interpolate: bool) -> usize {
    let n = b.len();
    let mut j = i + 1;
    while j < n {
        match b[j] {
            b'\\' => j += 2,
            b'#' if interpolate && j + 1 < n && b[j + 1] == b'{' => {
                j += 2;
                let mut depth = 1;
                while j < n && depth > 0 {
                    match b[j] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        q @ (b'"' | b'\'') => {
                            j = skip_quoted(b, j, q, true);
                            continue;
                        }
                        _ => {}
                    }
                    j += 1;
                }
            }
            c if c == quote => return j + 1,
            _ => j += 1,
        }
    }
    n
}

/// End of a heredoc whose opening `"""` / `'''` starts at `i`.
fn skip_heredoc(src: &str, i: usize) -> usize {
    let q = &src[i..i + 3];
    let mut from = i + 3;
    while let Some(p) = src[from..].find(q) {
        let at = from + p;
        let line_start = src[..at].rfind('\n').map(|x| x + 1).unwrap_or(0);
        if src[line_start..at].trim().is_empty() {
            return at + 3;
        }
        from = at + 3;
    }
    src.len()
}

/// Fingerprint that ignores comments, indentation and blank lines but never looks inside strings, heredocs, charlists,
/// sigils or character literals (`?#` is a character, `~r/#/` a regex).
fn fp_elixir(src: &str) -> String {
    let b = src.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    let space = |out: &mut String| {
        if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
            out.push(' ');
        }
    };
    let newline = |out: &mut String| {
        while out.ends_with(' ') {
            out.pop();
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    };
    while i < n {
        let c = b[i];
        let prev_word = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        match c {
            b'\n' => {
                newline(&mut out);
                i += 1;
            }
            b' ' | b'\t' | b'\r' => {
                space(&mut out);
                i += 1;
            }
            b'#' => {
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' | b'\'' => {
                let end = if src[i..].starts_with("\"\"\"") || src[i..].starts_with("'''") { skip_heredoc(src, i) } else { skip_quoted(b, i, c, true) };
                out.push_str(&src[i..end.min(n)]);
                i = end.min(n);
            }
            b'~' if i + 1 < n && b[i + 1].is_ascii_alphabetic() => {
                let mut j = i + 1;
                while j < n && b[j].is_ascii_alphabetic() {
                    j += 1;
                }
                if j < n && matches!(b[j], b'/' | b'|' | b'"' | b'\'' | b'(' | b'[' | b'{' | b'<') {
                    let end = if src[j..].starts_with("\"\"\"") || src[j..].starts_with("'''") {
                        skip_heredoc(src, j)
                    } else {
                        let close = match b[j] {
                            b'(' => b')',
                            b'[' => b']',
                            b'{' => b'}',
                            b'<' => b'>',
                            d => d,
                        };
                        skip_quoted(b, j, close, false)
                    };
                    let mut e = end.min(n);
                    while e < n && b[e].is_ascii_alphabetic() {
                        e += 1;
                    }
                    out.push_str(&src[i..e]);
                    i = e;
                } else {
                    out.push('~');
                    i += 1;
                }
            }
            b'?' if !prev_word && i + 1 < n && !b[i + 1].is_ascii_whitespace() => {
                let mut e = i + if b[i + 1] == b'\\' { 3 } else { 2 };
                while e < n && !src.is_char_boundary(e) {
                    e += 1;
                }
                let e = e.min(n);
                out.push_str(&src[i..e]);
                i = e;
            }
            _ => {
                let len = src[i..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
                out.push_str(&src[i..i + len]);
                i += len;
            }
        }
    }
    hash_str(out.trim())
}

impl Adapter for Elixir {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "elixir".into()
        } else {
            format!("elixir@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        if !matches!(ext(rel), "ex" | "exs") || !under_root(&self.root, rel) {
            return false;
        }
        if rel.split('/').any(|c| c == ".elixir_ls" || c == "node_modules") {
            return false;
        }
        // Dependencies and build output sit directly below a Mix project.
        !self.apps.iter().any(|a| ["deps", "_build", "cover"].iter().any(|d| under_root(&join(&a.dir, d), rel)))
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_elixir(src)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        static DEFMOD: OnceLock<Regex> = OnceLock::new();
        static DEFIMPL: OnceLock<Regex> = OnceLock::new();
        static ALIAS: OnceLock<Regex> = OnceLock::new();
        static MULTI: OnceLock<Regex> = OnceLock::new();
        let defmod = re(&DEFMOD, r"^(\s*)def(?:module|protocol)\s+((?:__MODULE__\.)?[A-Z][\w.]*|__MODULE__\.[\w.]+)");
        let defimpl = re(&DEFIMPL, r"^\s*defimpl\s+([A-Z][\w.]*)(?:\s*,\s*for:\s*(\[[^\]]*\]|[A-Z][\w.]*))?");
        let mut provides: BTreeSet<String> = BTreeSet::new();
        let mut stack: Vec<(usize, String)> = Vec::new();
        // `__MODULE__` is the enclosing module; it is only known when the file declares exactly one module.
        let mut impls: Vec<(String, Vec<String>)> = Vec::new();
        let mut decls = 0usize;
        let mut sole: Option<String> = None;
        for line in src.lines() {
            if let Some(c) = defmod.captures(line) {
                let indent = c[1].len();
                while stack.last().map(|(i, _)| *i >= indent).unwrap_or(false) {
                    stack.pop();
                }
                let name = c[2].to_string();
                let full = match stack.last() {
                    Some((_, p)) => format!("{p}.{}", name.strip_prefix("__MODULE__.").unwrap_or(&name)),
                    None => name.clone(),
                };
                decls += 1;
                sole = if name.starts_with("__MODULE__") { None } else { Some(full.clone()) };
                provides.insert(format!("m:{full}"));
                if !stack.is_empty() {
                    // Nested names are also reachable under the bare name through an alias.
                    provides.insert(format!("m:{}", name.strip_prefix("__MODULE__.").unwrap_or(&name)));
                }
                stack.push((indent, full));
            } else if let Some(c) = defimpl.captures(line) {
                let proto = c[1].to_string();
                decls += 1;
                sole = None;
                provides.insert(format!("impl:{proto}"));
                let mut targets = Vec::new();
                if let Some(f) = c.get(2) {
                    for t in chain_re().find_iter(f.as_str()) {
                        provides.insert(format!("m:{proto}.{}", t.as_str()));
                        targets.push(t.as_str().to_string());
                    }
                }
                impls.push((proto, targets));
            }
        }

        // Aliases: `alias A.B.C`, `alias A.B.C, as: D`, `alias A.B.{C, D.E}`.
        let mut aliases: BTreeMap<String, String> = BTreeMap::new();
        let mut chains: BTreeSet<String> = chain_re().find_iter(src).map(|m| m.as_str().to_string()).collect();
        static SELF_USE: OnceLock<Regex> = OnceLock::new();
        static SELF_ALIAS: OnceLock<Regex> = OnceLock::new();
        let self_mod = if decls == 1 { sole.clone() } else { None };
        let directives = re(&SELF_USE, r"\b(?:alias|import|require|use)\s+__MODULE__\b").find_iter(src).count();
        let mut widen_self = false;
        if directives > 0 {
            let mut handled = 0;
            for c in re(&SELF_ALIAS, r"\balias\s+__MODULE__\.([A-Z][\w.]*?)(?:\s*,\s*as:\s*([A-Z]\w*))?\s*(?:$|\n|,|;|\bdo\b|#)").captures_iter(src) {
                handled += 1;
                if let Some(m) = &self_mod {
                    let child = c[1].trim_end_matches('.');
                    let short = c.get(2).map(|m| m.as_str().to_string()).unwrap_or_else(|| child.rsplit('.').next().unwrap_or(child).to_string());
                    aliases.insert(short, format!("{m}.{child}"));
                }
            }
            // Any other `__MODULE__` directive, or one in a file whose enclosing module is unknown, could reach anything.
            widen_self = handled != directives || self_mod.is_none();
        }
        for c in re(&ALIAS, r"\balias\s+([A-Z][\w.]*?)(?:\s*,\s*as:\s*([A-Z]\w*))?\s*(?:$|\n|,|;|\bdo\b|#)").captures_iter(src) {
            let full = c[1].trim_end_matches('.').to_string();
            let short = c.get(2).map(|m| m.as_str().to_string()).unwrap_or_else(|| full.rsplit('.').next().unwrap_or(&full).to_string());
            aliases.insert(short, full);
        }
        for c in re(&MULTI, r"\b(alias|import|require|use)\s+((?:[A-Z]\w*\.)+)\{([^}]*)\}").captures_iter(src) {
            let prefix = c[2].to_string();
            for item in c[3].split(',') {
                let item = item.trim();
                if let Some(m) = chain_re().find(item).filter(|m| m.start() == 0) {
                    let full = format!("{prefix}{}", m.as_str());
                    if &c[1] == "alias" {
                        aliases.insert(m.as_str().rsplit('.').next().unwrap_or("").to_string(), full.clone());
                        aliases.insert(m.as_str().to_string(), full.clone());
                    }
                    chains.insert(full);
                }
            }
        }
        let mut expanded: Vec<String> = Vec::new();
        for c in &chains {
            let (first, rest) = c.split_once('.').map(|(a, b)| (a, Some(b))).unwrap_or((c.as_str(), None));
            if let Some(full) = aliases.get(first) {
                expanded.push(match rest {
                    Some(r) => format!("{full}.{r}"),
                    None => full.clone(),
                });
            }
        }
        chains.extend(expanded);
        // `alias MyApp.Proto` then `defimpl Proto, for: X` implements `MyApp.Proto`.
        let expand = |c: &str| -> String {
            let (first, rest) = c.split_once('.').map(|(a, b)| (a, Some(b))).unwrap_or((c, None));
            match (aliases.get(first), rest) {
                (Some(full), Some(r)) => format!("{full}.{r}"),
                (Some(full), None) => full.clone(),
                _ => c.to_string(),
            }
        };
        for (proto, targets) in &impls {
            let full = expand(proto);
            provides.insert(format!("impl:{full}"));
            for t in targets {
                provides.insert(format!("m:{full}.{t}"));
                provides.insert(format!("m:{full}.{}", expand(t)));
            }
        }
        // Phoenix: `scope "/x", Prefix do` prefixes every controller / LiveView named inside (nested scopes concatenate).
        static SCOPE: OnceLock<Regex> = OnceLock::new();
        let mut prefixes: BTreeSet<String> = BTreeSet::new();
        for c in re(&SCOPE, r#"\bscope\b[^\n]*?,\s*(?:alias:\s*)?([A-Z][\w.]*)"#).captures_iter(src) {
            prefixes.insert(expand(&c[1]));
        }
        if !prefixes.is_empty() {
            let base: Vec<String> = prefixes.iter().cloned().collect();
            for p in &base {
                for q in &base {
                    prefixes.insert(format!("{p}.{q}"));
                }
            }
            let current: Vec<String> = chains.iter().cloned().collect();
            for p in &prefixes {
                for c in &current {
                    chains.insert(format!("{p}.{c}"));
                }
            }
        }
        // `FooController` renders `FooHTML` / `FooJSON` / `FooView`, which no source line names.
        let views: Vec<String> =
            chains.iter().filter_map(|c| c.strip_suffix("Controller").map(|stem| ["HTML", "JSON", "View"].iter().map(|v| format!("{stem}{v}")).collect::<Vec<_>>())).flatten().collect();
        chains.extend(views);

        let mut imports: BTreeSet<String> = BTreeSet::new();
        for c in &chains {
            imports.insert(format!("m:{c}"));
        }
        let name = file_name(rel);
        let boot = name == "mix.exs" || name == "test_helper.exs";
        if is_config_file(rel) || boot {
            let kind = if boot { "bootref:" } else { "cfgref:" };
            for c in &chains {
                provides.insert(format!("{kind}{c}"));
            }
        }
        let code = code_only(src);
        let is_test = self.is_test_path(rel);
        // Every module may be dispatched to implicitly through a protocol the project does not own.
        imports.insert("@foreign".into());
        if is_test {
            imports.insert("@boot".into());
        }
        if config_re().is_match(&code) {
            imports.insert("@config".into());
        }
        if opaque_re().is_match(&code) || widen_self {
            imports.insert("@all".into());
        }
        let base = if self.root.is_empty() { String::new() } else { format!("{}/", self.root.trim_end_matches('/')) };
        let reads = if io_re().is_match(&code) {
            let mut v: Vec<String> = DATA_EXT.iter().map(|x| format!("{base}**/*.{x}")).collect();
            v.push(format!("{base}**/priv/**"));
            v
        } else if template_re().is_match(&code) {
            // Colocated templates (`page.html.heex` beside `page.ex`) are compiled into the module.
            ["eex", "heex", "leex", "sface"].iter().map(|x| format!("{base}**/*.{x}")).collect()
        } else {
            vec![]
        };
        Extracted { imports: imports.into_iter().collect(), provides: provides.into_iter().collect(), is_test, reads }
    }
    fn resolve(&self, _from: &str, spec: &str, idx: &Index) -> Vec<String> {
        match spec {
            "@all" => idx.files.iter().cloned().collect(),
            "@config" => self.referenced("cfgref:", idx),
            "@boot" => self.referenced("bootref:", idx),
            "@foreign" => {
                // Files implementing a protocol that no file of the project declares: callers never name them.
                let mut v = Vec::new();
                for (k, files) in idx.provides.range("impl:".to_string()..).take_while(|(k, _)| k.starts_with("impl:")) {
                    if idx.provided(&format!("m:{}", &k["impl:".len()..])).is_empty() {
                        v.extend(files.iter().cloned());
                    }
                }
                v
            }
            s => s.strip_prefix("m:").map(|c| module_files(c, idx)).unwrap_or_default(),
        }
    }
    fn path_dependencies(&self, repo: &Path) -> Vec<String> {
        let mut dirs = pathdeps::closure(self.apps.iter().map(|a| a.dir.clone()).chain([self.root.clone()]), |d| pathdeps::mix(repo, d));
        // Elixir's own repository keeps `elixir`, `ex_unit`, `mix` and the rest side by side. They run on one another and
        // no `mix.exs` says so.
        let beside = parent(&self.root);
        let language = std::fs::read_to_string(repo.join(beside).join("elixir/mix.exs")).unwrap_or_default();
        if !self.root.is_empty() && language.contains("app: :elixir,") {
            dirs.push(beside.to_string());
        }
        dirs
    }
    fn full_run_triggers(&self) -> Vec<String> {
        [
            "mix.exs",
            "mix.lock",
            "**/config/*.exs",
            "test_helper.exs",
            "**/priv/repo/migrations/*.exs",
            "**/priv/repo/structure.sql",
            "**/*.erl",
            "**/*.hrl",
            "**/*.xrl",
            "**/*.yrl",
            "**/c_src/**",
            "rebar.config",
            "rebar.lock",
            ".tool-versions",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mix = |cwd: &str, files: &[String]| Command { cwd: cwd.to_string(), argv: ["mix".to_string(), "test".to_string()].into_iter().chain(files.iter().map(|f| safe_arg(f))).collect() };
        if all {
            // An umbrella root runs every child; separate projects each need their own run.
            if self.umbrella || self.apps.len() == 1 {
                return vec![mix(&self.root, &[])];
            }
            return self.apps.iter().map(|a| mix(&a.dir, &[])).collect();
        }
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in tests {
            let dir = self.app_of(t).map(|a| a.dir.clone()).unwrap_or_else(|| self.root.clone());
            groups.entry(dir.clone()).or_default().push(strip_root(&dir, t).to_string());
        }
        groups.into_iter().map(|(dir, files)| mix(&dir, &files)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> Elixir {
        Elixir::from_texts("", &[(String::new(), "defmodule M.MixProject do\n  def project, do: [app: :m]\nend\n".into())])
    }

    fn graph(a: &Elixir, files: &[(&str, &str)]) -> (Index, BTreeMap<String, Extracted>) {
        let mut idx = Index::default();
        let mut ex = BTreeMap::new();
        for (rel, src) in files {
            if !a.owns(rel) {
                continue;
            }
            let e = a.extract(rel, src);
            idx.files.insert(rel.to_string());
            for s in &e.provides {
                idx.provides.entry(s.clone()).or_default().push(rel.to_string());
            }
            ex.insert(rel.to_string(), e);
        }
        (idx, ex)
    }

    fn edges(a: &Elixir, files: &[(&str, &str)], from: &str) -> BTreeSet<String> {
        let (idx, ex) = graph(a, files);
        ex[from].imports.iter().flat_map(|s| a.resolve(from, s, &idx)).filter(|t| t != from).collect()
    }

    #[test]
    fn extract_marks_test_files() {
        let a = app();
        assert!(a.extract("test/foo_test.exs", "defmodule FooTest do\n  use ExUnit.Case\nend\n").is_test);
        assert!(!a.extract("test/test_helper.exs", "ExUnit.start()\n").is_test);
        assert!(!a.extract("test/support/data_case.ex", "defmodule DataCase do\nend\n").is_test);
        assert!(!a.extract("lib/foo_test.exs", "x").is_test, "outside test_paths mix does not run it");
        assert!(!a.extract("test/foo_test.ex", "x").is_test);
        // Custom test_paths and test_pattern from mix.exs.
        let custom = Elixir::from_texts("", &[(String::new(), "def project, do: [test_paths: [\"spec\"], test_pattern: \"*_spec.exs\"]".into())]);
        assert!(custom.extract("spec/a_spec.exs", "x").is_test);
        assert!(!custom.extract("test/a_test.exs", "x").is_test);
    }

    #[test]
    fn extract_provides_nested_modules_and_impls() {
        let a = app();
        let e = a.extract("lib/a.ex", "defmodule MyApp.Outer do\n  defmodule Inner do\n  end\nend\ndefimpl Jason.Encoder, for: MyApp.Outer do\nend\ndefprotocol Sizable do\nend\n");
        for p in ["m:MyApp.Outer", "m:MyApp.Outer.Inner", "m:Inner", "impl:Jason.Encoder", "m:Sizable"] {
            assert!(e.provides.contains(&p.to_string()), "{p}: {:?}", e.provides);
        }
    }

    #[test]
    fn alias_import_require_use_resolve_through_the_index() {
        let a = app();
        let files = [
            ("lib/accounts.ex", "defmodule MyApp.Accounts do\nend\n"),
            ("lib/accounts/user.ex", "defmodule MyApp.Accounts.User do\nend\n"),
            ("lib/repo.ex", "defmodule MyApp.Repo do\nend\n"),
            ("lib/mailer.ex", "defmodule MyApp.Mailer do\nend\n"),
            ("lib/util.ex", "defmodule MyApp.Util do\nend\n"),
            ("lib/case.ex", "defmodule MyApp.Case do\nend\n"),
            ("lib/lonely.ex", "defmodule MyApp.Lonely do\nend\n"),
            ("test/a_test.exs", "defmodule ATest do\n  use ExUnit.Case\n  use MyApp.Case\n  alias MyApp.Accounts, as: A\n  alias MyApp.{Repo, Mailer}\n  import MyApp.Util\n  test \"x\" do\n    A.User.get()\n  end\nend\n"),
        ];
        let e = edges(&a, &files, "test/a_test.exs");
        let want: BTreeSet<String> = ["lib/accounts.ex", "lib/accounts/user.ex", "lib/repo.ex", "lib/mailer.ex", "lib/util.ex", "lib/case.ex"].iter().map(|s| s.to_string()).collect();
        assert_eq!(e, want, "an aliased `A.User` is MyApp.Accounts.User; the unrelated module is not linked");
    }

    #[test]
    fn library_modules_resolve_to_nothing() {
        let a = app();
        let files = [("test/a_test.exs", "defmodule ATest do\n  use ExUnit.Case\n  alias Phoenix.Socket\nend\n")];
        assert!(edges(&a, &files, "test/a_test.exs").is_empty());
    }

    #[test]
    fn a_protocol_call_depends_on_its_implementations() {
        let a = app();
        let files = [
            ("lib/size.ex", "defprotocol Size do\n  def size(x)\nend\n"),
            ("lib/size_list.ex", "defimpl Size, for: List do\n  def size(l), do: length(l)\nend\n"),
            ("test/s_test.exs", "defmodule STest do\n  use ExUnit.Case\n  test \"s\", do: Size.size([])\nend\n"),
        ];
        let e = edges(&a, &files, "test/s_test.exs");
        assert!(e.contains("lib/size_list.ex"), "{e:?}");
    }

    #[test]
    fn config_named_modules_reach_files_that_read_the_environment() {
        let a = app();
        let files = [
            ("config/test.exs", "import Config\nconfig :m, mailer: M.FakeMailer\n"),
            ("lib/fake_mailer.ex", "defmodule M.FakeMailer do\nend\n"),
            ("lib/sender.ex", "defmodule M.Sender do\n  def send, do: Application.get_env(:m, :mailer).deliver()\nend\n"),
            ("lib/pure.ex", "defmodule M.Pure do\nend\n"),
        ];
        let e = edges(&a, &files, "lib/sender.ex");
        assert!(e.contains("lib/fake_mailer.ex") && !e.contains("lib/pure.ex"), "{e:?}");
    }

    #[test]
    fn tests_depend_on_the_application_and_test_helper_modules() {
        let a = app();
        let files = [
            ("mix.exs", "defmodule M.MixProject do\n  def application, do: [mod: {M.Application, []}]\nend\n"),
            ("lib/application.ex", "defmodule M.Application do\nend\n"),
            ("test/test_helper.exs", "Mox.defmock(M.Mock, for: M.Behaviour)\nExUnit.start()\n"),
            ("lib/behaviour.ex", "defmodule M.Behaviour do\nend\n"),
            ("test/a_test.exs", "defmodule ATest do\n  use ExUnit.Case\nend\n"),
        ];
        let e = edges(&a, &files, "test/a_test.exs");
        assert!(e.contains("lib/application.ex") && e.contains("lib/behaviour.ex"), "{e:?}");
    }

    #[test]
    fn dynamic_dispatch_is_opaque() {
        let a = app();
        let files = [
            ("lib/a.ex", "defmodule A do\nend\n"),
            ("lib/b.ex", "defmodule B do\nend\n"),
            ("test/d_test.exs", "defmodule DTest do\n  use ExUnit.Case\n  test \"d\", do: Module.concat([\"Elixir\", name]).run()\nend\n"),
        ];
        let e = edges(&a, &files, "test/d_test.exs");
        assert!(e.contains("lib/a.ex") && e.contains("lib/b.ex"), "{e:?}");
        let e = edges(&a, &[files[0], files[1], ("test/e_test.exs", "defmodule ETest do\n  def f, do: Code.eval_string(\"1 + 1\")\nend\n")], "test/e_test.exs");
        assert!(e.contains("lib/a.ex"));
    }

    #[test]
    fn apply_and_function_exported_are_opaque() {
        let a = app();
        let files = [("lib/a.ex", "defmodule A do\nend\n"), ("lib/b.ex", "defmodule B do\nend\n")];
        let apply = [files[0], files[1], ("test/p_test.exs", "defmodule PTest do\n  use ExUnit.Case\n  test \"p\" do\n    mod = Map.fetch!(reg, k)\n    apply(mod, :run, [])\n  end\nend\n")];
        let e = edges(&a, &apply, "test/p_test.exs");
        assert!(e.contains("lib/a.ex") && e.contains("lib/b.ex"), "apply/3 is dynamic dispatch: {e:?}");
        let kernel = [files[0], files[1], ("test/k_test.exs", "defmodule KTest do\n  use ExUnit.Case\n  test \"k\", do: Kernel.apply(mod, :run, [])\nend\n")];
        let e = edges(&a, &kernel, "test/k_test.exs");
        assert!(e.contains("lib/a.ex") && e.contains("lib/b.ex"), "Kernel.apply is dynamic dispatch: {e:?}");
        let exported = [files[0], files[1], ("test/f_test.exs", "defmodule FTest do\n  use ExUnit.Case\n  test \"f\", do: function_exported?(mod, :run, 0)\nend\n")];
        let e = edges(&a, &exported, "test/f_test.exs");
        assert!(e.contains("lib/a.ex") && e.contains("lib/b.ex"), "function_exported? is reflection: {e:?}");
    }

    #[test]
    fn alias_of_the_enclosing_module_resolves_to_its_child() {
        let a = app();
        let files = [
            ("lib/outer.ex", "defmodule MyApp.Outer do\n  alias __MODULE__.Sub\n  def f, do: Sub.run()\nend\n"),
            ("lib/sub.ex", "defmodule MyApp.Outer.Sub do\nend\n"),
            ("lib/decoy.ex", "defmodule Sub do\nend\n"),
        ];
        let e = edges(&a, &files, "lib/outer.ex");
        assert!(e.contains("lib/sub.ex"), "`alias __MODULE__.Sub` is MyApp.Outer.Sub: {e:?}");
    }

    #[test]
    fn module_alias_widens_when_the_enclosing_module_is_ambiguous() {
        let a = app();
        let files = [
            ("lib/two.ex", "defmodule MyApp.One do\n  alias __MODULE__.Sub\nend\ndefmodule MyApp.Two do\n  def f, do: Sub.run()\nend\n"),
            ("lib/sub.ex", "defmodule MyApp.One.Sub do\nend\n"),
            ("lib/other.ex", "defmodule MyApp.Other do\nend\n"),
        ];
        let e = edges(&a, &files, "lib/two.ex");
        assert!(e.contains("lib/sub.ex") && e.contains("lib/other.ex"), "cannot tell which module __MODULE__ is, so widen: {e:?}");
    }

    #[test]
    fn reads_cover_data_files_only_for_io_code() {
        let a = app();
        assert!(a.extract("lib/a.ex", "def f, do: File.read!(\"priv/x.json\")").reads.iter().any(|g| g == "**/*.json"));
        assert!(a.extract("lib/a.ex", "def f, do: 1").reads.is_empty());
        let scoped = Elixir::from_texts("svc", &[("svc".into(), String::new())]);
        assert!(scoped.extract("svc/lib/a.ex", "File.read!(\"x\")").reads.iter().any(|g| g == "svc/**/*.json"));
    }

    #[test]
    fn owns_skips_deps_and_build() {
        let a = Elixir::from_texts("", &[(String::new(), String::new()), ("apps/web".into(), String::new())]);
        assert!(a.owns("lib/a.ex") && a.owns("apps/web/lib/b.ex") && a.owns("test/a_test.exs"));
        assert!(!a.owns("deps/jason/lib/jason.ex"));
        assert!(!a.owns("_build/test/lib/m/ebin/x.ex"));
        assert!(!a.owns("apps/web/deps/x/lib/x.ex"));
        assert!(!a.owns("lib/a.erl") && !a.owns("lib/a.heex"));
    }

    #[test]
    fn fingerprint_ignores_comments_and_layout_not_literals() {
        let a = app();
        let base = "defmodule A do\n  # note\n  def f(x) do\n    x + 1 # trailing\n  end\nend\n";
        assert_eq!(a.fingerprint("a.ex", base), a.fingerprint("a.ex", "defmodule A do\n\n def f(x) do\n x + 1\n end\nend\n"));
        assert_ne!(a.fingerprint("a.ex", base), a.fingerprint("a.ex", &base.replace("x + 1", "x + 2")));
        // A `#` inside a string, regex sigil, or `?#` character is code, not a comment.
        assert_ne!(a.fingerprint("a.ex", "x = \"a # b\"\n"), a.fingerprint("a.ex", "x = \"a\"\n"));
        assert_ne!(a.fingerprint("a.ex", "x = ~r/a#b/ |> f(1)\n"), a.fingerprint("a.ex", "x = ~r/a#b/ |> f(2)\n"));
        assert_ne!(a.fingerprint("a.ex", "c = ?# + 1\n"), a.fingerprint("a.ex", "c = ?# + 2\n"));
        // Interpolation and heredocs.
        assert_ne!(a.fingerprint("a.ex", "x = \"#{f(\"a\")} # k\"\n"), a.fingerprint("a.ex", "x = \"#{f(\"b\")} # k\"\n"));
        assert_ne!(a.fingerprint("a.ex", "@doc \"\"\"\n  # h\n  one\n  \"\"\"\n"), a.fingerprint("a.ex", "@doc \"\"\"\n  # h\n  two\n  \"\"\"\n"));
    }

    #[test]
    fn full_run_triggers_cover_build_inputs() {
        let t = app().full_run_triggers();
        let hit = |p: &str| t.iter().any(|g| trimtest_core::glob::matches(g, p));
        for p in ["mix.exs", "apps/web/mix.exs", "mix.lock", "config/config.exs", "config/runtime.exs", "apps/web/config/test.exs", "test/test_helper.exs", "priv/repo/migrations/20240101_a.exs"] {
            assert!(hit(p), "{p}");
        }
        assert!(!hit("lib/my_app/config/loader.ex") && !hit("lib/a.ex"));
    }

    #[test]
    fn run_commands_group_by_app_and_run_all() {
        let a = Elixir::from_texts("", &[(String::new(), "defmodule R.MixProject do\n apps_path: \"apps\"\nend".into()), ("apps/web".into(), String::new()), ("apps/core".into(), String::new())]);
        assert!(a.umbrella);
        let cmds = a.run_commands(&["apps/web/test/a_test.exs".into(), "apps/web/test/b_test.exs".into(), "apps/core/test/c_test.exs".into()], false);
        assert_eq!(cmds.len(), 2);
        assert_eq!((cmds[0].cwd.as_str(), cmds[0].argv.clone()), ("apps/core", vec!["mix".to_string(), "test".into(), "test/c_test.exs".into()]));
        assert_eq!((cmds[1].cwd.as_str(), cmds[1].argv.clone()), ("apps/web", vec!["mix".to_string(), "test".into(), "test/a_test.exs".into(), "test/b_test.exs".into()]));
        assert_eq!(a.run_commands(&[], true), vec![Command { cwd: String::new(), argv: vec!["mix".into(), "test".into()] }]);
        // Independent nested projects need one run each.
        let sep = Elixir::from_texts("", &[("a".into(), String::new()), ("b".into(), String::new())]);
        assert_eq!(sep.run_commands(&[], true).len(), 2);
    }

    #[test]
    fn phoenix_scope_alias_prefixes_router_modules() {
        let a = app();
        let files = [
            ("lib/my_app_web/router.ex", "defmodule MyAppWeb.Router do\n  scope \"/\", MyAppWeb do\n    get \"/\", PageController, :index\n    scope \"/admin\", Admin do\n      live \"/u\", UserLive.Index\n    end\n  end\nend\n"),
            ("lib/my_app_web/controllers/page_controller.ex", "defmodule MyAppWeb.PageController do\nend\n"),
            ("lib/my_app_web/live/admin/user_live/index.ex", "defmodule MyAppWeb.Admin.UserLive.Index do\nend\n"),
            ("lib/other.ex", "defmodule Other do\nend\n"),
        ];
        let e = edges(&a, &files, "lib/my_app_web/router.ex");
        assert!(e.contains("lib/my_app_web/controllers/page_controller.ex"), "{e:?}");
        assert!(e.contains("lib/my_app_web/live/admin/user_live/index.ex"), "nested scope prefixes concatenate: {e:?}");
        assert!(!e.contains("lib/other.ex"));
    }

    #[test]
    fn defimpl_of_a_foreign_protocol_is_reachable_without_naming_it() {
        let a = app();
        let files = [
            ("lib/user.ex", "defmodule M.User do\n  defstruct [:id]\nend\n"),
            ("lib/user_json.ex", "defimpl Jason.Encoder, for: M.User do\n  def encode(u, o), do: 1\nend\n"),
            ("lib/render.ex", "defmodule M.Render do\n  def go(u), do: Jason.encode!(u)\nend\n"),
        ];
        let e = edges(&a, &files, "lib/render.ex");
        assert!(e.contains("lib/user_json.ex"), "a foreign protocol's impl is called implicitly: {e:?}");
    }

    #[test]
    fn defimpl_protocol_name_is_alias_expanded() {
        let a = app();
        let e = a.extract("lib/i.ex", "alias MyApp.Proto\ndefimpl Proto, for: MyApp.Thing do\nend\n");
        assert!(e.provides.contains(&"impl:MyApp.Proto".to_string()), "{:?}", e.provides);
        let files = [
            ("lib/proto.ex", "defprotocol MyApp.Proto do\n  def f(x)\nend\n"),
            ("lib/i.ex", "alias MyApp.Proto\ndefimpl Proto, for: MyApp.Thing do\nend\n"),
            ("test/p_test.exs", "defmodule PTest do\n  use ExUnit.Case\n  test \"p\", do: MyApp.Proto.f(1)\nend\n"),
        ];
        assert!(edges(&a, &files, "test/p_test.exs").contains("lib/i.ex"));
    }

    #[test]
    fn controller_reaches_its_view_and_templates() {
        let a = app();
        let files = [
            ("lib/w/page_controller.ex", "defmodule W.PageController do\n  use W, :controller\n  def index(conn, _), do: render(conn, :index)\nend\n"),
            ("lib/w/page_html.ex", "defmodule W.PageHTML do\n  use W, :html\n  embed_templates \"page_html/*\"\nend\n"),
            ("lib/w/page_json.ex", "defmodule W.PageJSON do\nend\n"),
            ("lib/w/page_view.ex", "defmodule W.PageView do\nend\n"),
        ];
        let e = edges(&a, &files, "lib/w/page_controller.ex");
        for f in ["lib/w/page_html.ex", "lib/w/page_json.ex", "lib/w/page_view.ex"] {
            assert!(e.contains(f), "{f}: {e:?}");
        }
        let v = a.extract("lib/w/live.ex", "defmodule W.L do\n  use Phoenix.LiveView\nend\n");
        assert!(v.reads.iter().any(|g| g.ends_with("**/*.heex")), "colocated .heex: {:?}", v.reads);
        assert!(!v.reads.iter().any(|g| g.ends_with("**/*.json")));
    }

    #[test]
    fn unparsed_test_paths_or_pattern_treat_every_exs_as_a_test() {
        for mix in ["def project, do: [test_paths: test_paths()]", "def project, do: [test_pattern: pattern()]", "def project, do: [test_paths: [\"a\" <> b]]"] {
            let a = Elixir::from_texts("", &[(String::new(), mix.into())]);
            assert!(a.extract("anywhere/x.exs", "x").is_test, "{mix}");
        }
        let a = Elixir::from_texts("", &[(String::new(), "def project, do: [test_paths: [\"spec\"]]".into())]);
        assert!(!a.extract("anywhere/x.exs", "x").is_test);
    }

    #[test]
    fn erlang_and_native_sources_are_full_run_triggers() {
        let t = app().full_run_triggers();
        let hit = |p: &str| t.iter().any(|g| trimtest_core::glob::matches(g, p));
        for p in ["src/a.erl", "apps/x/src/a.erl", "include/a.hrl", "c_src/nif.c", "apps/x/c_src/nif.h"] {
            assert!(hit(p), "{p}");
        }
    }

    #[test]
    fn opaque_and_io_patterns_ignore_comments_and_strings() {
        let a = app();
        let quiet = a.extract("lib/q.ex", "defmodule Q do\n  # we do not apply File.read here\n  @doc \"Does not apply; File.read is not used\"\n  def f, do: 1\nend\n");
        assert!(!quiet.imports.contains(&"@all".to_string()) && quiet.reads.is_empty(), "{quiet:?}");
        let live = a.extract("lib/l.ex", "defmodule L do\n  def f(m), do: \"x#{apply(m, :a, [])}\"\nend\n");
        assert!(live.imports.contains(&"@all".to_string()), "interpolated code still counts");
    }
}
