//! PHP: PHPUnit and Pest. Static tier only, in the zig.rs style.
//!
//! Edges follow fully qualified class names: every `class`/`interface`/`trait`/`enum` a file declares is
//! provided as `namespace\Name`, and every name a file mentions is expanded through its `namespace` and `use`
//! statements (unqualified names in a namespace mean `namespace\Name`, so same-namespace classes need no `use`).
//! Names in strings and docblocks (`'App\\Foo'`, `@covers \App\Foo`) count too. Functions and constants are
//! matched the same way. Dynamic class names (`new $x`, `$x::m()`, `call_user_func`, reflection, computed
//! `include`) become the `trimtest:any` edge (`ANY_SPEC`): the core makes the file depend on every non-test file. Framework apps (Laravel, Symfony,
//! ...) resolve classes through containers, config and routes, so their tests depend on every non-test file
//! (`@framework`). A project is taken as a framework app when it requires any runtime package, since a package
//! that is not recognised may call back into the project. `vendor/` is never owned, so a vendored class resolves
//! to nothing.
use crate::util::re;
use crate::util::*;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use trimtest_core::adapter::{join, normalize, parent, under_root, ANY_SPEC};
use trimtest_core::{hash_str, Adapter, Command, CoverageRun, Covered, Extracted, Index};

pub struct Php {
    pub root: String,
    pub abs: PathBuf,
    pub pest: bool,
    /// Laravel, Symfony, ...: classes are resolved through the container, config and routes.
    pub framework: bool,
    /// Explicit `[runner]` prefix (replaces the discovered binary).
    pub prefix: Vec<String>,
    /// Extra full-run triggers: the phpunit bootstrap file and composer `autoload.files` (repo-relative).
    pub extra_triggers: Vec<String>,
    /// Which files the phpunit XML files name as tests, read once when the adapter is detected.
    pub(crate) rules: Arc<TestRules>,
}

/// Loaded into every PHP process of a measured run (`auto_prepend_file`, set through `PHP_INI_SCAN_DIR` so it
/// reaches PHPUnit's child processes and any wrapper script too). At shutdown each process lists the files it
/// loaded. A coverage driver (pcov, xdebug) reports only lines that run, which cannot tell a class loaded for
/// its constants or an empty interface from a file never loaded; the list of loaded files can, needs no
/// driver, and is sound: a file that was never loaded cannot have changed the test's result.
const INCLUDE_HOOK: &str = r##"<?php
register_shutdown_function(function () {
    $d = getenv('TRIMTEST_PHP_DIR');
    if ($d) {
        @file_put_contents($d . '/inc-' . getmypid() . '.txt', implode("\n", get_included_files()));
    }
});
"##;

fn skipped(rel: &str) -> bool {
    rel.split('/').any(|c| c == "vendor")
}

/// Detect a PHP test project in `dir`.
pub fn detect(root: &Path, dir: &str, names: &[String], cfg: &trimtest_core::config::Config) -> Option<Php> {
    let has = |n: &str| names.iter().any(|x| x == n);
    let xml: Vec<&String> = names.iter().filter(|n| phpunit_xml(n)).collect();
    let composer: serde_json::Value = if has("composer.json") { serde_json::from_str(&crate::read(root, dir, "composer.json")).unwrap_or_default() } else { serde_json::Value::Null };
    let mut deps: Vec<String> = Vec::new();
    for k in ["require", "require-dev"] {
        if let Some(o) = composer[k].as_object() {
            deps.extend(o.keys().cloned());
        }
    }
    let dep = |ns: &[&str]| deps.iter().any(|d| ns.contains(&d.as_str()));
    let pest = dep(&["pestphp/pest"]) || names.iter().any(|n| n == "Pest.php");
    if !(dep(&["phpunit/phpunit", "pestphp/pest"]) || !xml.is_empty()) {
        return None;
    }
    // Any runtime package may be a framework this list does not name: widen rather than miss its callbacks.
    let platform = |k: &str| k == "php" || k == "hhvm" || k.starts_with("ext-") || k.starts_with("lib-") || k.starts_with("composer-");
    let runtime = composer["require"].as_object().is_some_and(|o| o.keys().any(|k| !platform(k)));
    // The known frameworks count in `require` and `require-dev` alike: integration tests may use one from dev only.
    let framework = runtime
        || has("artisan")
        || dep(&[
            "laravel/framework",
            "symfony/framework-bundle",
            "symfony/symfony",
            "codeigniter4/framework",
            "cakephp/cakephp",
            "yiisoft/yii2",
            "slim/slim",
            "laminas/laminas-mvc",
            "drupal/core",
            "roots/wordpress",
        ]);
    let mut extra: Vec<String> = Vec::new();
    // phpunit.xml `bootstrap="..."` (either quote style) runs before every test.
    let bs = Regex::new(r#"bootstrap\s*=\s*(?:"([^"]+)"|'([^']+)')"#).unwrap();
    for x in &xml {
        for c in bs.captures_iter(&crate::read(root, dir, x)) {
            let v = c.get(1).or(c.get(2)).map_or("", |m| m.as_str());
            if let Some(p) = normalize(&join(dir, v)) {
                extra.push(p);
            }
        }
    }
    // composer `autoload.files` are loaded for every process.
    for sect in ["autoload", "autoload-dev"] {
        if let Some(a) = composer[sect]["files"].as_array() {
            for f in a.iter().filter_map(|f| f.as_str()) {
                if let Some(p) = normalize(&join(dir, f)) {
                    extra.push(p);
                }
            }
        }
    }
    let prefix = cfg.runner.get("php").or_else(|| cfg.runner.get("phpunit")).or_else(|| cfg.runner.get("pest")).map(|v| trimtest_core::proc::split_runner_prefix(v)).unwrap_or_default();
    let rules = Arc::new(read_rules(&root.join(dir), dir));
    Some(Php { root: dir.to_string(), abs: root.join(dir), pest, framework, prefix, extra_triggers: extra, rules })
}

// ---------------------------------------------------------------------------------------------- lexing

/// What `php_lex` keeps: fingerprints keep everything but plain comments; the code view keeps nothing but code.
#[derive(Clone, Copy)]
struct Keep {
    strings: bool,
    docs: bool,
    html: bool,
}

const FP: Keep = Keep { strings: true, docs: true, html: true };
const CODE: Keep = Keep { strings: false, docs: false, html: false };
/// Code and string literals (for `include` paths).
const STR: Keep = Keep { strings: true, docs: false, html: false };

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// Walk PHP source: inline HTML, `//` and `#` comments (but not `#[` attributes), `/* */` and `/** */`,
/// single/double-quoted strings, backticks and heredoc/nowdoc.
fn php_lex(src: &str, keep: Keep) -> String {
    let b = src.as_bytes();
    let n = b.len();
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let mut i = 0;
    let mut html = true;
    let space = |out: &mut Vec<u8>| {
        if out.last().is_some_and(|c| *c != b' ') {
            out.push(b' ');
        }
    };
    while i < n {
        if html {
            let rest = &src[i..];
            let open = ["<?php", "<?="].iter().filter_map(|t| rest.find(t).map(|p| (p, t.len()))).min();
            match open {
                Some((p, l)) => {
                    if keep.html {
                        out.extend_from_slice(&b[i..i + p + l]);
                    }
                    i += p + l;
                    html = false;
                }
                None => {
                    if keep.html {
                        out.extend_from_slice(&b[i..]);
                    }
                    i = n;
                }
            }
            continue;
        }
        let c = b[i];
        if c.is_ascii_whitespace() {
            space(&mut out);
            i += 1;
        } else if c == b'?' && b.get(i + 1) == Some(&b'>') {
            out.extend_from_slice(b"?>");
            i += 2;
            html = true;
        } else if (c == b'/' && b.get(i + 1) == Some(&b'/')) || (c == b'#' && b.get(i + 1) != Some(&b'[')) {
            // up to the end of the line, or `?>`
            while i < n && b[i] != b'\n' && !(b[i] == b'?' && b.get(i + 1) == Some(&b'>')) {
                i += 1;
            }
            space(&mut out);
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let end = src[i + 2..].find("*/").map(|p| i + 2 + p + 2).unwrap_or(n);
            let doc = b.get(i + 2) == Some(&b'*') && end > i + 4;
            if doc && keep.docs {
                out.extend_from_slice(&b[i..end]);
            } else {
                space(&mut out);
            }
            i = end;
        } else if c == b'\'' || c == b'"' || c == b'`' {
            let mut j = i + 1;
            while j < n && b[j] != c {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            let end = (j + 1).min(n);
            if keep.strings {
                out.extend_from_slice(&b[i..end]);
            } else {
                out.extend_from_slice(b"\"\"");
            }
            i = end;
        } else if c == b'<' && src[i..].starts_with("<<<") {
            match heredoc_end(src, i) {
                Some(end) => {
                    if keep.strings {
                        out.extend_from_slice(&b[i..end]);
                    } else {
                        out.extend_from_slice(b"\"\"");
                    }
                    i = end;
                }
                None => {
                    out.push(c);
                    i += 1;
                }
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).trim_end().to_string()
}

/// End offset of the heredoc/nowdoc starting at `<<<` (just past its closing identifier).
fn heredoc_end(src: &str, start: usize) -> Option<usize> {
    let rest = &src[start + 3..];
    let head_end = rest.find('\n')?;
    let head = rest[..head_end].trim();
    let id = head.trim_matches(|c| c == '\'' || c == '"');
    if id.is_empty() || !id.bytes().all(is_word) || id.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let mut pos = start + 3 + head_end + 1;
    loop {
        let line_end = src[pos..].find('\n').map(|e| pos + e).unwrap_or(src.len());
        let line = &src[pos..line_end];
        let t = line.trim_start();
        if let Some(after) = t.strip_prefix(id) {
            if after.bytes().next().is_none_or(|c| !is_word(c)) {
                return Some(pos + (line.len() - t.len()) + id.len());
            }
        }
        if line_end >= src.len() {
            return Some(src.len());
        }
        pos = line_end + 1;
    }
}

pub fn fp_php(src: &str) -> String {
    hash_str(&php_lex(src, FP))
}

// -------------------------------------------------------------------------------------------- extraction

fn phpunit_xml(name: &str) -> bool {
    name.starts_with("phpunit") && (name.ends_with(".xml") || name.ends_with(".xml.dist") || name.ends_with(".dist.xml"))
}

/// Which files PHPUnit runs as tests, read from the phpunit XML files beside the project.
#[derive(Default)]
pub(crate) struct TestRules {
    /// `(repo-relative directory, file-name suffix)` from a testsuite's `<directory suffix="...">`.
    suffixes: Vec<(String, String)>,
    /// `<file>` entries of a testsuite: exact repo-relative paths.
    files: BTreeSet<String>,
    /// A phpunit XML file exists whose test suites cannot be read: any PHP file may be a test.
    unreadable: bool,
}

impl TestRules {
    /// Path-only test rule: the PHPUnit default `Test.php` and the common `Tests.php` and `_test.php`, plus what
    /// the project's phpunit.xml names.
    fn named(&self, rel: &str) -> bool {
        let n = file_name(rel);
        n.ends_with("Test.php")
            || n.ends_with("Tests.php")
            || n.ends_with("_test.php")
            || self.files.contains(rel)
            || self.suffixes.iter().any(|(dir, suffix)| under_root(dir, rel) && n.ends_with(suffix.as_str()))
    }
}

/// Reads the `<testsuite>` blocks of each phpunit XML file in `abs`. Only testsuites name tests: `<source>` and
/// coverage directories are not run. Anything it cannot read in a testsuite (a `%`/`$` parameter, an unquoted or
/// odd `suffix`, an element it does not match) marks the rules unreadable.
fn read_rules(abs: &Path, root: &str) -> TestRules {
    static SUITE: OnceLock<Regex> = OnceLock::new();
    static ELEM: OnceLock<Regex> = OnceLock::new();
    static OPEN: OnceLock<Regex> = OnceLock::new();
    static SUFFIX: OnceLock<Regex> = OnceLock::new();
    let suite = re(&SUITE, r"(?s)<testsuite\b[^>]*>(.*?)</testsuite\s*>");
    let elem = re(&ELEM, r#"<(directory|file)(\s[^>]*)?>([^<]*)</(?:directory|file)\s*>"#);
    let open = re(&OPEN, r"<(?:directory|file)\b");
    let suffix = re(&SUFFIX, r#"\bsuffix\s*=\s*(?:"([^"]*)"|'([^']*)')"#);
    let dynamic = |s: &str| s.contains(['%', '$']);
    let mut rules = TestRules::default();
    let Ok(entries) = std::fs::read_dir(abs) else {
        return rules;
    };
    let mut names: Vec<String> = entries.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| phpunit_xml(n)).collect();
    names.sort();
    for n in names {
        let Ok(xml) = std::fs::read_to_string(abs.join(&n)) else {
            rules.unreadable = true;
            continue;
        };
        for s in suite.captures_iter(&xml) {
            let body = s.get(1).map_or("", |m| m.as_str());
            let mut seen = 0;
            for e in elem.captures_iter(body) {
                seen += 1;
                let text = e[3].trim();
                let path = if dynamic(text) { None } else { normalize(&join(root, text)) };
                let Some(path) = path else {
                    rules.unreadable = true;
                    continue;
                };
                if &e[1] == "file" {
                    rules.files.insert(path);
                    continue;
                }
                let attrs = e.get(2).map_or("", |m| m.as_str());
                if attrs.contains("prefix") {
                    rules.unreadable = true;
                }
                match suffix.captures(attrs) {
                    Some(v) => {
                        let value = v.get(1).or(v.get(2)).map_or("", |m| m.as_str());
                        if dynamic(value) {
                            rules.unreadable = true;
                        } else {
                            rules.suffixes.push((path, value.to_string()));
                        }
                    }
                    None if attrs.contains("suffix") || attrs.contains("prefix") => rules.unreadable = true,
                    // `prefix` names files this adapter does not match by name.
                    None => {}
                }
            }
            if open.find_iter(body).count() != seen {
                rules.unreadable = true;
            }
        }
    }
    rules
}

/// Constant key: lower-cased namespace, case-sensitive name.
fn const_key(full: &str) -> String {
    match full.rsplit_once('\\') {
        Some((ns, n)) => format!("{}\\{n}", lower(ns)),
        None => full.to_string(),
    }
}

fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// `use A\B, C as D`, `use A\{B, C as D}`, with an optional `function`/`const` kind.
fn parse_use(kind: &str, text: &str, out: &mut Vec<(String, String, char)>) {
    let k = match kind.trim() {
        "function" => 'f',
        "const" => 'c',
        _ => 'k',
    };
    let text = text.trim();
    let one = |item: &str, prefix: &str, kind: char, out: &mut Vec<(String, String, char)>| {
        let item = item.trim();
        let (mut kind, mut item) = (kind, item);
        for (w, kk) in [("function ", 'f'), ("const ", 'c')] {
            if let Some(r) = item.strip_prefix(w) {
                kind = kk;
                item = r.trim();
            }
        }
        let (name, alias) = match item.split_once(" as ") {
            Some((n, a)) => (n.trim(), Some(a.trim())),
            None => (item, None),
        };
        let full = format!("{prefix}{}", name.trim_start_matches('\\'));
        let alias = alias.map(String::from).unwrap_or_else(|| full.rsplit('\\').next().unwrap_or("").to_string());
        if !alias.is_empty() {
            out.push((alias, full, kind));
        }
    };
    if let Some((prefix, group)) = text.split_once('{') {
        let prefix = prefix.trim().trim_start_matches('\\');
        for item in group.trim_end_matches('}').split(',') {
            if !item.trim().is_empty() {
                one(item, prefix, k, out);
            }
        }
    } else {
        for item in text.split(',') {
            one(item, "", k, out);
        }
    }
}

/// Fully qualified, lower-cased class name for a name as written in a file with these `namespace`/`use` rules.
fn class_fq(names: &Names, t: &str) -> String {
    let ns_prefix = |n: &str| if names.ns.is_empty() { lower(n) } else { lower(&format!("{}\\{n}", names.ns)) };
    let first = t.trim_start_matches('\\').split('\\').next().unwrap_or("");
    if let Some(r) = t.strip_prefix('\\') {
        lower(r)
    } else if let Some(r) = t.strip_prefix("namespace\\") {
        ns_prefix(r)
    } else if let Some(full) = names.classes.get(&lower(first)) {
        match t.split_once('\\') {
            Some((_, rest)) => format!("{full}\\{}", lower(rest)),
            None => full.clone(),
        }
    } else {
        ns_prefix(t)
    }
}

struct Names {
    ns: String,
    classes: BTreeMap<String, String>,
    funcs: BTreeMap<String, String>,
    consts: BTreeMap<String, String>,
}

fn extract_php(rel: &str, src: &str, rules: &TestRules, framework: bool) -> Extracted {
    static EVT: OnceLock<Regex> = OnceLock::new();
    static DYN: OnceLock<Regex> = OnceLock::new();
    static INC: OnceLock<Regex> = OnceLock::new();
    static STRNAME: OnceLock<Regex> = OnceLock::new();
    static TESTY: OnceLock<Regex> = OnceLock::new();
    // One pass over the code: namespace, use, declarations, then every other identifier.
    let evt = re(
        &EVT,
        r"(?x)
        (?P<ns>\bnamespace\s+(?P<nsname>[A-Za-z_][\w\\]*)\s*[;{] | \bnamespace\s*\{)
      | (?P<use>\buse\s+(?P<usekind>function\s+|const\s+)?(?P<usetext>[A-Za-z_\\][\w\\]*(?:\s*\{[^}]*\})?(?:\s+as\s+\w+)?(?:\s*,\s*(?:function\s+|const\s+)?[A-Za-z_\\][\w\\]*(?:\s+as\s+\w+)?)*)\s*[;{])
      | (?P<decl>\b(?:abstract\s+)?(?:final\s+|readonly\s+)*(?P<dk>class|interface|trait|enum)\s+(?P<dn>[A-Za-z_]\w*))
      | (?P<fdecl>\bfunction\s+&?\s*(?P<fn>[A-Za-z_]\w*)\s*\()
      | (?P<cdecl>\bconst\s+(?P<cn>[A-Za-z_]\w*)\s*=)
      | (?P<id>\\?[A-Za-z_][\w]*(?:\\[A-Za-z_]\w*)*)
      | (?P<brace>[{}])",
    );
    let dynamic = re(
        &DYN,
        r"\bnew\s+\$|\bnew\s*\(|\$\w+\s*::|\bcall_user_func(?:_array)?\b|\bforward_static_call(?:_array)?\b|\bReflection(?:Class|Object|Method|Function|Enum|NamedType)\b|\bspl_autoload_register\b|\bclass_alias\b|\b(?:class|interface|trait|enum)_exists\b|\$\$\w",
    );
    let inc = re(&INC, r"(?m)(?:^|[^>:\w$])(require_once|include_once|require|include)\b\s*\(?([^;]*)");
    let strname = re(&STRNAME, r"[A-Za-z_]\w*(?:\\{1,2}[A-Za-z_]\w*)+");
    static TESTM: OnceLock<Regex> = OnceLock::new();
    let test_method = re(&TESTM, r"\bfunction\s+test\w+");
    let testy = re(&TESTY, r"TestCase|PHPUnit|@test\b|#\[\s*Test\b|\b(?:it|test|describe)\s*\(|\bdataset\s*\(");

    let code = php_lex(src, CODE);
    let withstr = php_lex(src, STR);
    let mut imports: BTreeSet<String> = BTreeSet::new();
    let mut provides: BTreeSet<String> = BTreeSet::new();
    let mut names = Names { ns: String::new(), classes: BTreeMap::new(), funcs: BTreeMap::new(), consts: BTreeMap::new() };
    let (mut depth, mut class_depths): (usize, Vec<usize>) = (0, Vec::new());
    let mut pending_class = false;
    let mut declared: Vec<bool> = Vec::new(); // abstractness of each declared class
    let ns_prefix = |ns: &str, n: &str| if ns.is_empty() { lower(n) } else { lower(&format!("{ns}\\{n}")) };
    let kw: BTreeSet<&str> = [
        "self",
        "parent",
        "static",
        "namespace",
        "true",
        "false",
        "null",
        "array",
        "int",
        "string",
        "bool",
        "float",
        "void",
        "mixed",
        "iterable",
        "callable",
        "object",
        "never",
        "new",
        "extends",
        "implements",
        "instanceof",
        "insteadof",
        "return",
        "function",
        "fn",
        "if",
        "else",
        "elseif",
        "foreach",
        "for",
        "while",
        "do",
        "switch",
        "case",
        "default",
        "break",
        "continue",
        "try",
        "catch",
        "finally",
        "throw",
        "echo",
        "print",
        "use",
        "as",
        "var",
        "public",
        "protected",
        "private",
        "abstract",
        "final",
        "const",
        "global",
        "isset",
        "unset",
        "empty",
        "list",
        "match",
        "and",
        "or",
        "xor",
        "yield",
        "clone",
        "declare",
        "exit",
        "die",
        "class",
        "interface",
        "trait",
        "enum",
        "readonly",
    ]
    .into_iter()
    .collect();
    for m in evt.captures_iter(&code) {
        let whole = m.get(0).unwrap();
        if let Some(b) = m.name("brace") {
            if b.as_str() == "{" {
                depth += 1;
                if pending_class {
                    class_depths.push(depth);
                    pending_class = false;
                }
            } else {
                if class_depths.last() == Some(&depth) {
                    class_depths.pop();
                }
                depth = depth.saturating_sub(1);
            }
            continue;
        }
        let in_class = !class_depths.is_empty();
        if m.name("ns").is_some() {
            names =
                Names { ns: m.name("nsname").map(|n| n.as_str().trim_start_matches('\\').to_string()).unwrap_or_default(), classes: BTreeMap::new(), funcs: BTreeMap::new(), consts: BTreeMap::new() };
            if whole.as_str().ends_with('{') {
                depth += 1;
            }
            continue;
        }
        if m.name("use").is_some() {
            if whole.as_str().ends_with('{') && !whole.as_str().contains('}') {
                // `use Trait { ... }` block opener inside a class
                depth += 1;
            }
            if in_class {
                // `use SomeTrait, Other { ... }` inside a class: each name is a class mention.
                let list = m.name("usetext").unwrap().as_str();
                let list = list.split('{').next().unwrap_or("");
                for item in list.split(',') {
                    let name = item.split_whitespace().next().unwrap_or("");
                    if !name.is_empty() && name != "function" && name != "const" {
                        imports.insert(class_fq(&names, name));
                    }
                }
                continue;
            }
            let mut items = Vec::new();
            parse_use(m.name("usekind").map(|k| k.as_str()).unwrap_or(""), m.name("usetext").unwrap().as_str(), &mut items);
            for (alias, full, kind) in items {
                match kind {
                    'f' => {
                        imports.insert(format!("fn:{}", lower(&full)));
                        names.funcs.insert(lower(&alias), lower(&full));
                    }
                    'c' => {
                        imports.insert(format!("const:{}", const_key(&full)));
                        names.consts.insert(alias, const_key(&full));
                    }
                    _ => {
                        imports.insert(lower(&full));
                        names.classes.insert(lower(&alias), lower(&full));
                    }
                }
            }
            continue;
        }
        if let Some(dn) = m.name("dn") {
            let prev = code[..whole.start()].trim_end();
            if prev.ends_with("::") || prev.ends_with("->") || matches!(dn.as_str(), "extends" | "implements") {
                // `Foo::class`, or an anonymous `new class extends X`
                if !prev.ends_with("::") && !prev.ends_with("->") {
                    pending_class = true;
                }
                continue;
            }
            provides.insert(ns_prefix(&names.ns, dn.as_str()));
            declared.push(whole.as_str().trim_start().starts_with("abstract"));
            pending_class = true;
            continue;
        }
        if let Some(f) = m.name("fn") {
            if !in_class {
                provides.insert(format!("fn:{}", ns_prefix(&names.ns, f.as_str())));
            }
            continue;
        }
        if let Some(cn) = m.name("cn") {
            if !in_class {
                provides.insert(format!("const:{}", if names.ns.is_empty() { cn.as_str().to_string() } else { format!("{}\\{}", lower(&names.ns), cn.as_str()) }));
            }
            continue;
        }
        let Some(id) = m.name("id") else { continue };
        let t = id.as_str();
        let before = code[..id.start()].trim_end();
        let after = code[id.end()..].trim_start();
        let member = before.ends_with("->") || before.ends_with("?->") || before.ends_with("::") || before.ends_with('$');
        if member || (!t.contains('\\') && kw.contains(lower(t).as_str())) {
            continue;
        }
        let prev_word = before.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("");
        let is_call = after.starts_with('(') && !matches!(prev_word, "function" | "new" | "fn");
        let last = t.rsplit('\\').next().unwrap_or("");
        // Function / constant mentions
        if is_call && !t.starts_with('\\') && !t.contains('\\') {
            let l = lower(t);
            match names.funcs.get(&l) {
                Some(full) => {
                    imports.insert(format!("fn:{full}"));
                }
                None => {
                    imports.insert(format!("fn:{}", ns_prefix(&names.ns, t)));
                    if !names.ns.is_empty() {
                        imports.insert(format!("fn:{l}"));
                    }
                }
            }
            continue;
        }
        if is_call && t.starts_with('\\') && !t[1..].contains('\\') {
            imports.insert(format!("fn:{}", lower(&t[1..])));
            continue;
        }
        if !is_call && !t.contains('\\') && t.len() > 1 && t.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_') && !after.starts_with("::") {
            if let Some(full) = names.consts.get(t) {
                imports.insert(format!("const:{full}"));
            } else {
                imports.insert(format!("const:{}", if names.ns.is_empty() { t.to_string() } else { format!("{}\\{}", lower(&names.ns), t) }));
                if !names.ns.is_empty() {
                    imports.insert(format!("const:{t}"));
                }
            }
            continue;
        }
        // Class mentions: capitalised, qualified, or in a position only a class can take.
        let classy = last.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            || t.contains('\\')
            || after.starts_with("::")
            || matches!(prev_word, "new" | "extends" | "implements" | "instanceof" | "insteadof");
        if !classy {
            continue;
        }
        let fq = class_fq(&names, t);
        if is_call {
            imports.insert(format!("fn:{fq}"));
        }
        imports.insert(fq);
    }
    // Names inside strings, comments and docblocks (`'App\\Foo'`, `@covers \App\Foo`).
    for m in strname.find_iter(src) {
        imports.insert(lower(&m.as_str().replace("\\\\", "\\")));
    }
    // Dynamic constructs.
    let mut dyn_found = dynamic.is_match(&code);
    for c in inc.captures_iter(&withstr) {
        // Only a statement keyword: not the word inside a message string (`'please include me'`).
        let kwpos = c.get(1).unwrap().start();
        let before = withstr[..kwpos].trim_end();
        let prev_word = before.rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_')).next().unwrap_or("");
        let stmt_start = before.is_empty()
            || !before.ends_with(|ch: char| ch.is_alphanumeric() || ch == '_' || ch == '\'' || ch == '"')
            || matches!(prev_word, "else" | "do" | "return" | "or" | "and" | "xor" | "print" | "echo" | "case" | "yield" | "php");
        if !stmt_start {
            continue;
        }
        let arg = c[2].trim();
        if arg.contains("vendor/autoload") {
            continue;
        }
        match include_target(rel, arg) {
            Some(spec) => {
                imports.insert(spec);
            }
            None => dyn_found = true,
        }
    }
    if dyn_found {
        // The core widens this to every non-test file, judged by `is_test`, so a support file (a fixture under a
        // configured `.php` suffix) stays in the dependencies. Matching by file name alone would drop it.
        imports.insert(ANY_SPEC.into());
    }
    let is_abstract_only = !declared.is_empty() && declared.iter().all(|a| *a);
    // A named file that declares a concrete class is a test whatever its base class: projects extend their own.
    let concrete = declared.iter().any(|a| !*a);
    let is_test = rules.named(rel) && !is_abstract_only && (testy.is_match(&code) || concrete || test_method.is_match(&code));
    if is_test {
        imports.insert("@framework".into());
        if framework {
            // `@framework` filters by file name, which drops a support file under a configured suffix. The core's
            // `ANY_SPEC` keeps every non-test file, so a framework test depends on the fixtures it might load.
            imports.insert(ANY_SPEC.into());
        }
    }
    // Path suffixes for `include 'x.php'` that PHP resolves through include_path.
    let stem: Vec<&str> = rel.split('/').collect();
    for i in 0..stem.len() {
        provides.insert(format!("path:{}", stem[i..].join("/")));
    }
    Extracted { imports: imports.into_iter().collect(), provides: provides.into_iter().collect(), is_test, reads: vec![] }
}

/// Spec for `include`/`require` with a plain path: `inc:<repo path>` (relative to `__DIR__`) or `path:<suffix>`;
/// `None` when the argument is computed.
fn include_target(from: &str, arg: &str) -> Option<String> {
    static DIRREL: OnceLock<Regex> = OnceLock::new();
    static BARE: OnceLock<Regex> = OnceLock::new();
    let dirrel = re(&DIRREL, r#"^(?:__DIR__|dirname\(\s*__FILE__\s*\))\s*\.\s*(['"])([^'"$\\{]*)['"]\s*\)?\s*$"#);
    let bare = re(&BARE, r#"^(['"])([^'"$\\{]*)['"]\s*\)?\s*$"#);
    let arg = arg.trim().trim_start_matches('(').trim();
    if let Some(c) = dirrel.captures(arg) {
        let p = normalize(&join(parent(from), c[2].trim_start_matches('/')))?;
        return Some(format!("inc:{p}"));
    }
    if let Some(c) = bare.captures(arg) {
        let v = c[2].trim_start_matches("./");
        if v.starts_with('/') {
            return Some("inc:".to_string());
        }
        return Some(format!("path:{}", normalize(v)?));
    }
    None
}

/// Did the JUnit report of a measured run record at least one test that was not skipped? A missing report means the
/// run was killed or never finished.
fn ran_something(junit: &Path) -> bool {
    static N: OnceLock<Regex> = OnceLock::new();
    let Ok(xml) = std::fs::read_to_string(junit) else { return false };
    let attr = |tag: &str, name: &str| -> u64 { re(&N, r#"(\w+)="(\d+)""#).captures_iter(tag).find(|c| &c[1] == name).and_then(|c| c[2].parse().ok()).unwrap_or(0) };
    // The outermost `<testsuite ...>` carries the totals.
    let Some(start) = xml.find("<testsuite ") else { return false };
    let tag = &xml[start..xml[start..].find('>').map_or(xml.len(), |e| start + e)];
    let (tests, skipped) = (attr(tag, "tests"), attr(tag, "skipped"));
    tests > skipped
}

impl Php {
    fn rules(&self) -> Arc<TestRules> {
        self.rules.clone()
    }
    fn non_test(&self, idx: &Index) -> Vec<String> {
        let rules = self.rules();
        idx.files.iter().filter(|f| !rules.named(f)).cloned().collect()
    }
    fn binary(&self, name: &str) -> Vec<String> {
        if !self.prefix.is_empty() {
            return self.prefix.clone();
        }
        if self.abs.join("vendor/bin").join(name).exists() {
            return vec![format!("vendor/bin/{name}")];
        }
        vec![name.to_string()]
    }
}

impl Adapter for Php {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "php".into()
        } else {
            format!("php@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        matches!(ext(rel), "php" | "inc" | "phtml" | "module") && under_root(&self.root, rel) && !skipped(rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_php(src)
    }
    fn discovery_key(&self) -> String {
        // The phpunit XML rules decide which files are tests, so they decide every extraction.
        let r = self.rules();
        format!("{:?}", (&r.suffixes, &r.files, r.unreadable, self.framework))
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        extract_php(rel, src, &self.rules(), self.framework)
    }
    fn resolve(&self, _from: &str, spec: &str, idx: &Index) -> Vec<String> {
        match spec {
            "@framework" if self.framework => self.non_test(idx),
            "@framework" => vec![],
            _ => {
                if let Some(p) = spec.strip_prefix("inc:") {
                    return if idx.has(p) { vec![p.to_string()] } else { vec![] };
                }
                idx.provided(spec)
            }
        }
    }
    fn path_dependencies(&self, repo: &std::path::Path) -> Vec<String> {
        crate::pathdeps::closure([self.root.clone()], |d| crate::pathdeps::composer(repo, d))
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let mut t: Vec<String> = [
            "composer.json",
            "composer.lock",
            "phpunit.xml",
            "phpunit.xml.dist",
            "phpunit.dist.xml",
            "phpunit.*.xml",
            "phpunit-*.xml",
            "phpunit-*.xml.dist",
            "pest.xml",
            ".env.testing",
            ".env.test",
            ".env",
            ".php-version",
            ".tool-versions",
            "php.ini",
            ".user.ini",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        t.extend(self.extra_triggers.iter().cloned());
        if self.rules().unreadable {
            // The test files cannot be named, so any PHP change runs everything.
            t.push(join(&self.root, "**/*.php"));
        }
        if self.framework {
            // Read by the framework at boot (config, routes, views, migrations), never `use`d by a test.
            for d in ["config", "routes", "resources", "lang", "database", "bootstrap", "templates", "translations", "migrations", "public"] {
                t.push(format!("{}/**", join(&self.root, d)));
            }
        }
        t
    }
    fn scope_dir(&self, rel: &str) -> Option<String> {
        // Pest's `uses(...)->in(...)` file configures every test beside and below it.
        if file_name(rel) == "Pest.php" {
            return Some(parent(rel).to_string());
        }
        // A framework loads its classes by scanning (containers, routes, config), so a `.php` file that appears,
        // vanishes or moves since the recording changes what any test may load: the core widens every test of the
        // project for such a file, while an existing one stays decided by the recording.
        (self.framework && self.owns(rel) && !self.rules().named(rel)).then(|| self.root.clone())
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let bin = if self.pest { self.binary("pest") } else { self.binary("phpunit") };
        let mk = |extra: Vec<String>| {
            let mut argv = bin.clone();
            argv.extend(extra);
            Command { cwd: self.root.clone(), argv }
        };
        if all {
            return vec![mk(vec![])];
        }
        // PHPUnit takes a single path: one process per test file.
        rel_args(&self.root, tests).into_iter().map(|t| mk(vec![safe_arg(&t)])).collect()
    }

    fn spawns_processes(&self, src: &str) -> bool {
        // Other PHP processes report themselves (the hook rides on the environment); other programs cannot.
        static RE: OnceLock<Regex> = OnceLock::new();
        re(&RE, r#"\b(?:exec|shell_exec|system|passthru|proc_open|popen|pcntl_fork|pcntl_exec)\s*\(|Symfony\\Component\\Process|\bProcess::|new\s+Process\b|`[^`\n]*`"#).is_match(src)
    }
    fn records_test_file(&self) -> bool {
        true
    }
    fn tool_version(&self, abs_root: &Path) -> String {
        crate::util::tool_output(&["php", "--version"], &abs_root.join(&self.root))
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        // The hook rides in on `php`'s own ini scanning: a custom runner prefix (docker, ssh, ...) may run another PHP.
        if !self.prefix.is_empty() && self.prefix.first().map(|p| p != "php").unwrap_or(true) {
            return None;
        }
        let ini_dir = scratch.join("ini");
        let dir = scratch.join("php");
        let hook = scratch.join("trimtest_inc.php");
        std::fs::create_dir_all(&ini_dir).ok()?;
        std::fs::write(&hook, INCLUDE_HOOK).ok()?;
        let hook_s = hook.to_string_lossy().replace('\\', "/");
        if hook_s.contains('"') {
            return None;
        }
        std::fs::write(ini_dir.join("trimtest.ini"), format!("auto_prepend_file=\"{hook_s}\"\n")).ok()?;
        // Our directory first, then PHP's own (the empty entry): the project's php.ini keeps applying.
        let mut scan: Vec<PathBuf> = vec![ini_dir];
        match std::env::var_os("PHP_INI_SCAN_DIR") {
            Some(existing) if !existing.is_empty() => scan.extend(std::env::split_paths(&existing)),
            _ => scan.push(PathBuf::new()),
        }
        let scan = std::env::join_paths(scan).ok()?;
        let env = vec![("PHP_INI_SCAN_DIR".to_string(), scan.to_string_lossy().to_string()), ("TRIMTEST_PHP_DIR".to_string(), dir.to_string_lossy().to_string())];
        // A JUnit report proves the run finished and ran something: a killed, empty or all-skipped run is no recording.
        let junit = scratch.join("junit.xml");
        let junit_s = junit.to_string_lossy().to_string();
        let steps = self
            .run_commands(&[test.to_string()], false)
            .into_iter()
            .map(|mut c| {
                c.argv.extend(["--log-junit".to_string(), junit_s.clone()]);
                (c, env.clone())
            })
            .collect();
        let (d1, d2, root, j1, j2) = (dir.clone(), dir, abs_root.to_path_buf(), junit.clone(), junit);
        Some(CoverageRun {
            before: Box::new(move || {
                let _ = std::fs::remove_dir_all(&d1);
                let _ = std::fs::create_dir_all(&d1);
                let _ = std::fs::remove_file(&j1);
            }),
            steps,
            parse: Box::new(move || {
                let mut cov = Covered::default();
                if !ran_something(&j2) {
                    cov.unmapped = true;
                    return Ok(cov);
                }
                let outs = crate::cov::hook_outputs(&d2, "inc-", ".txt");
                if outs.is_empty() {
                    // The hook never ran (php_ini disabled, an unusual launcher): nothing was measured.
                    cov.unmapped = true;
                    return Ok(cov);
                }
                for (_, text) in &outs {
                    for path in text.lines().filter(|l| !l.is_empty()) {
                        if let Some(rel) = crate::cov::to_repo_rel(&root, &root, path) {
                            if !skipped(&rel) {
                                cov.files.insert(rel);
                            }
                        }
                    }
                }
                // Templates and data files are read, not included; Blade views compile into a cache elsewhere.
                cov.opaque = (*crate::cov::untraceable_files(&root, "php", &["php", "inc", "phtml", "module"], &|rel, _| rel.ends_with(".blade.php"))).clone();
                Ok(cov)
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn php(framework: bool) -> Php {
        Php { root: String::new(), abs: PathBuf::from("/nonexistent"), pest: false, framework, prefix: vec![], extra_triggers: vec![], rules: Default::default() }
    }

    fn idx(files: &[(&str, &str)]) -> Index {
        let p = php(false);
        let mut i = Index::default();
        for (f, src) in files {
            i.files.insert(f.to_string());
            for s in p.extract(f, src).provides {
                i.provides.entry(s).or_default().push(f.to_string());
            }
        }
        i
    }

    const CLS: &str = "<?php\nnamespace App\\Models;\nclass User {}\n";

    #[test]
    fn extract_marks_tests_and_provides_classes() {
        let p = php(false);
        let e = p.extract("src/User.php", CLS);
        assert!(!e.is_test && e.provides.contains(&"app\\models\\user".to_string()), "{:?}", e.provides);
        let t = p.extract("tests/UserTest.php", "<?php\nuse PHPUnit\\Framework\\TestCase;\nclass UserTest extends TestCase {}\n");
        assert!(t.is_test);
        let pest = p.extract("tests/Feature/ThingTest.php", "<?php\ntest('x', function () { expect(1)->toBe(1); });\n");
        assert!(pest.is_test, "Pest closures count");
        assert!(!p.extract("tests/TestCase.php", "<?php\nabstract class TestCase extends \\PHPUnit\\Framework\\TestCase {}\n").is_test);
        assert!(!p.extract("tests/BaseTest.php", "<?php\nabstract class BaseTest extends TestCase {}\n").is_test, "abstract base is not run");
        assert!(!p.extract("src/Helper.php", "<?php\nfunction it() {}\n").is_test);
    }

    #[test]
    fn use_statements_and_same_namespace_names_resolve() {
        let p = php(false);
        let i = idx(&[("src/User.php", CLS), ("src/Repo.php", "<?php\nnamespace App\\Models;\nclass Repo {}\n"), ("src/Other.php", "<?php\nnamespace App\\Other;\nclass Thing {}\n")]);
        let imp = |src: &str| -> BTreeSet<String> {
            let e = p.extract("tests/XTest.php", src);
            e.imports.iter().flat_map(|s| p.resolve("tests/XTest.php", s, &i)).collect()
        };
        let one = |f: &str| -> BTreeSet<String> { [f.to_string()].into_iter().collect() };
        assert_eq!(imp("<?php\nuse App\\Models\\User;\nclass XTest extends TestCase { function t() { new User(); } }\n"), one("src/User.php"));
        // no `use`: same namespace
        assert_eq!(imp("<?php\nnamespace App\\Models;\nclass XTest { function t() { new Repo(); } }\n"), one("src/Repo.php"));
        // alias and group use
        assert_eq!(imp("<?php\nuse App\\Models\\{User as U};\n$a = new U();\n"), one("src/User.php"));
        // partially qualified through an imported namespace
        assert_eq!(imp("<?php\nuse App\\Models;\n$a = new Models\\Repo();\n"), one("src/Repo.php"));
        // fully qualified, case-insensitive
        assert_eq!(imp("<?php\n$a = new \\app\\other\\THING();\n"), one("src/Other.php"));
        // string and docblock references
        assert_eq!(imp("<?php\n/** @covers \\App\\Models\\User */\nclass XTest {}\n"), one("src/User.php"));
        assert_eq!(imp("<?php\n$c = 'App\\\\Models\\\\Repo';\n"), one("src/Repo.php"));
        // trait use inside a class is a mention, not a global import
        assert!(imp("<?php\nnamespace App\\Models;\nclass Z { use Repo; }\n") == one("src/Repo.php"));
        // vendor / unknown classes resolve to nothing
        assert!(imp("<?php\nuse Vendor\\Lib\\Thing;\nnew Thing();\n").is_empty());
    }

    #[test]
    fn functions_and_constants_link_across_files() {
        let p = php(false);
        let i = idx(&[("src/helpers.php", "<?php\nnamespace App;\nif (!function_exists('App\\tool')) {\nfunction tool() {}\n}\nconst LIMIT = 3;\n")]);
        let r = |src: &str| -> Vec<String> { p.extract("tests/ATest.php", src).imports.iter().flat_map(|s| p.resolve("tests/ATest.php", s, &i)).collect() };
        assert_eq!(r("<?php\nnamespace App;\ntool();\n"), vec!["src/helpers.php"]);
        assert_eq!(r("<?php\nuse function App\\tool;\ntool();\n"), vec!["src/helpers.php"]);
        assert_eq!(r("<?php\nnamespace App;\necho LIMIT;\n"), vec!["src/helpers.php"]);
        assert!(r("<?php\n$o->tool();\n").is_empty(), "a method call is not a function call");
    }

    #[test]
    fn dynamic_class_names_and_includes_are_opaque() {
        let p = php(false);
        for src in [
            "<?php\n$o = new $class();\n",
            "<?php\n$class::make();\n",
            "<?php\ncall_user_func([$a, 'b']);\n",
            "<?php\n$r = new ReflectionClass($x);\n",
            "<?php\nrequire $path;\n",
            "<?php\nrequire __DIR__ . \"/$name.php\";\n",
            "<?php\nclass_exists($c);\n",
        ] {
            assert!(p.extract("src/D.php", src).imports.contains(&ANY_SPEC.to_string()), "{src}");
        }
        for src in ["<?php\nnew Foo();\n", "<?php\nrequire_once __DIR__ . '/../vendor/autoload.php';\n", "<?php\n// new $x();\n$s = '$class::x';\n"] {
            assert!(!p.extract("src/D.php", src).imports.contains(&ANY_SPEC.to_string()), "{src}");
        }
        // The adapter names no files for the spec: the core adds every non-test file (see `select::scan`).
        let i = idx(&[("src/a.php", "<?php\n"), ("tests/ATest.php", "<?php\n")]);
        assert!(p.resolve("src/D.php", ANY_SPEC, &i).is_empty());
    }

    #[test]
    fn include_with_literal_path_resolves() {
        let p = php(false);
        let i = idx(&[("tests/fixtures/data.php", "<?php\nreturn [];\n"), ("lib/util.php", "<?php\n")]);
        let r = |src: &str| -> Vec<String> { p.extract("tests/ATest.php", src).imports.iter().flat_map(|s| p.resolve("tests/ATest.php", s, &i)).collect() };
        assert_eq!(r("<?php\n$d = require __DIR__ . '/fixtures/data.php';\n"), vec!["tests/fixtures/data.php"]);
        assert_eq!(r("<?php\nrequire_once 'lib/util.php';\n"), vec!["lib/util.php"]);
        assert_eq!(r("<?php\nrequire_once dirname(__FILE__) . '/../lib/util.php';\n"), vec!["lib/util.php"]);
    }

    /// A framework test's `@framework` dependency is the path-only `non_test` filter, which drops a fixture under a
    /// configured suffix. The framework test must also depend on every non-test file, as the core judges by `is_test`.
    #[test]
    fn a_framework_test_also_depends_on_support_files_under_a_configured_suffix() {
        let src = "<?php\nclass UserTest extends TestCase { function t() { $this->get('/'); } }\n";
        let framework = php(true).extract("tests/UserTest.php", src).imports;
        assert!(framework.contains(&ANY_SPEC.to_string()), "a framework test must depend on non-test files too: {framework:?}");
        // Without a framework, a test does not depend on the whole project, so the widening stays off.
        assert!(!php(false).extract("tests/UserTest.php", src).imports.contains(&ANY_SPEC.to_string()));
    }

    #[test]
    fn framework_tests_depend_on_everything() {
        let i = idx(&[("app/Models/User.php", CLS), ("tests/UserTest.php", "<?php\n")]);
        let e = php(true).extract("tests/UserTest.php", "<?php\nclass UserTest extends TestCase { function t() { $this->get('/'); } }\n");
        assert!(e.imports.contains(&"@framework".to_string()));
        assert_eq!(php(true).resolve("tests/UserTest.php", "@framework", &i), vec!["app/Models/User.php"]);
        assert!(php(false).resolve("tests/UserTest.php", "@framework", &i).is_empty());
    }

    #[test]
    fn fingerprint_ignores_comments_keeps_docblocks_strings_and_html() {
        let a = "<?php\n// c\n# d\n/* e */\nfunction f() {\n    return  1; // x\n}\n";
        let b = "<?php function f() { return 1; }";
        assert_eq!(fp_php(a), fp_php(b));
        assert_ne!(fp_php("<?php return 1;"), fp_php("<?php return 2;"));
        assert_ne!(fp_php("<?php /** @dataProvider a */ function t() {}"), fp_php("<?php /** @dataProvider b */ function t() {}"), "annotations are read from docblocks");
        assert_ne!(fp_php("<?php $s = 'a  // b';"), fp_php("<?php $s = 'a  // c';"), "// inside a string is not a comment");
        assert_ne!(fp_php("<?php #[Test] function t() {}"), fp_php("<?php function t() {}"), "attributes are code");
        assert_ne!(fp_php("<h1>a</h1><?php x();"), fp_php("<h1>b</h1><?php x();"), "inline HTML is output");
        assert_ne!(fp_php("<?php $s = <<<EOT\n// a\nEOT;\n"), fp_php("<?php $s = <<<EOT\n// b\nEOT;\n"), "heredoc bodies are data");
    }

    #[test]
    fn full_run_triggers_have_lock_config_and_bootstrap() {
        let mut p = php(false);
        p.extra_triggers = vec!["tests/bootstrap.php".into()];
        let t = p.full_run_triggers();
        for f in ["composer.json", "composer.lock", "phpunit.xml", "phpunit.xml.dist", "tests/bootstrap.php"] {
            assert!(t.iter().any(|x| x == f), "{f}");
        }
        assert!(!t.iter().any(|x| x == "config/**"));
        assert!(php(true).full_run_triggers().iter().any(|x| x == "config/**"));
        assert_eq!(php(false).scope_dir("tests/Pest.php"), Some("tests".into()));
        assert_eq!(php(false).scope_dir("tests/FooTest.php"), None);
    }

    #[test]
    fn run_commands_one_process_per_file_and_all() {
        let p = php(false);
        let c = p.run_commands(&["tests/ATest.php".into(), "tests/BTest.php".into()], false);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].argv, vec!["phpunit", "tests/ATest.php"]);
        assert_eq!(p.run_commands(&[], true)[0].argv, vec!["phpunit"]);
        let mut pest = php(false);
        pest.pest = true;
        pest.root = "svc".into();
        let c = pest.run_commands(&["svc/tests/ATest.php".into()], false);
        assert_eq!((c[0].cwd.as_str(), c[0].argv.clone()), ("svc", vec!["pest".to_string(), "tests/ATest.php".to_string()]));
        let mut custom = php(false);
        custom.prefix = vec!["php".into(), "artisan".into(), "test".into()];
        assert_eq!(custom.run_commands(&[], true)[0].argv, vec!["php", "artisan", "test"]);
    }

    #[test]
    fn the_recorded_tier_prepends_an_include_logger_through_the_ini_scan_dir() {
        let (d, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let run = php(false).coverage("tests/UserTest.php", d.path(), scratch.path()).expect("measured");
        assert_eq!(run.steps.len(), 1);
        let (cmd, env) = &run.steps[0];
        assert!(cmd.argv.iter().any(|a| a.contains("phpunit")), "{:?}", cmd.argv);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
        assert!(get("PHP_INI_SCAN_DIR").contains("ini"), "{env:?}");
        assert!(!get("TRIMTEST_PHP_DIR").is_empty());
        let ini = std::fs::read_to_string(scratch.path().join("ini/trimtest.ini")).unwrap();
        assert!(ini.contains("auto_prepend_file=") && ini.contains("trimtest_inc.php"), "{ini}");
        assert!(std::fs::read_to_string(scratch.path().join("trimtest_inc.php")).unwrap().contains("get_included_files"));
        // A launcher that is not plain `php` (docker, ssh) may run a different PHP: not measured.
        let mut p = php(false);
        p.prefix = vec!["docker".into(), "exec".into(), "app".into(), "phpunit".into()];
        assert!(p.coverage("tests/UserTest.php", d.path(), scratch.path()).is_none());
    }

    #[test]
    fn loaded_files_are_the_measurement_and_the_hook_failing_to_run_is_untraceable() {
        let (d, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::write(d.path().join("src/A.php"), "<?php\n").unwrap();
        let run = php(false).coverage("tests/UserTest.php", d.path(), scratch.path()).unwrap();
        (run.before)();
        assert!((run.parse)().unwrap().unmapped);
        let abs = |f: &str| d.path().join(f).display().to_string();
        std::fs::write(scratch.path().join("php/inc-5.txt"), format!("{}\n{}\n/usr/share/php/x.php", abs("src/A.php"), abs("vendor/p/q.php"))).unwrap();
        std::fs::write(scratch.path().join("junit.xml"), r#"<testsuites><testsuite tests="1" skipped="0"/></testsuites>"#).unwrap();
        let c = (run.parse)().unwrap();
        assert!(!c.unmapped && c.files.iter().eq(["src/A.php".to_string()].iter()), "{:?}", c.files);
    }

    /// A project in a temp dir: `files` are top-level files; `detect` is run on them.
    fn detect_in(files: &[(&str, &str)]) -> (tempfile::TempDir, Php) {
        let d = tempfile::tempdir().unwrap();
        let mut names = Vec::new();
        for (f, body) in files {
            std::fs::write(d.path().join(f), body).unwrap();
            names.push(f.to_string());
        }
        let p = detect(d.path(), "", &names, &trimtest_core::config::Config::default()).expect("php project");
        (d, p)
    }

    #[test]
    fn phpunit_directory_suffix_names_the_test_files() {
        let (_d, p) = detect_in(&[
            ("composer.json", r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#),
            ("phpunit.xml", r#"<phpunit><testsuites><testsuite name="a"><directory suffix="Check.php">tests</directory></testsuite></testsuites></phpunit>"#),
        ]);
        let case = "<?php\nclass UserCheck extends TestCase { function t() {} }\n";
        assert!(p.extract("tests/UserCheck.php", case).is_test, "a `suffix` in phpunit.xml names the test files");
        assert!(p.extract("tests/Sub/UserCheck.php", case).is_test, "the suffix applies below the directory");
        assert!(!p.extract("src/UserCheck.php", case).is_test, "the suffix applies only inside the suite directory");
    }

    #[test]
    fn a_rewritten_phpunit_xml_is_read_again_in_the_same_process() {
        let d = tempfile::tempdir().unwrap();
        let cfg = trimtest_core::config::Config::default();
        let names = ["composer.json", "phpunit.xml"].map(String::from);
        let case = "<?php\nclass UserCheck extends TestCase { function t() {} }\n";
        std::fs::write(d.path().join("composer.json"), r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#).unwrap();
        let xml = |suffix: &str| format!(r#"<phpunit><testsuites><testsuite name="a"><directory suffix="{suffix}">tests</directory></testsuite></testsuites></phpunit>"#);
        std::fs::write(d.path().join("phpunit.xml"), xml("Check.php")).unwrap();
        let first = detect(d.path(), "", &names, &cfg).expect("php project");
        assert!(first.extract("tests/UserCheck.php", case).is_test);
        std::fs::write(d.path().join("phpunit.xml"), xml("Spec.php")).unwrap();
        let second = detect(d.path(), "", &names, &cfg).expect("php project");
        assert!(!second.extract("tests/UserCheck.php", case).is_test, "the rewritten suffix replaces the old one");
        assert!(second.extract("tests/UserSpec.php", "<?php\nclass UserSpec extends TestCase {}\n").is_test);
    }

    #[test]
    fn two_project_roots_in_one_process_keep_their_own_suffixes() {
        let case = "<?php\nclass UserCheck extends TestCase { function t() {} }\n";
        let (_a, pa) = detect_in(&[
            ("composer.json", r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#),
            ("phpunit.xml", r#"<phpunit><testsuites><testsuite name="a"><directory suffix="Check.php">tests</directory></testsuite></testsuites></phpunit>"#),
        ]);
        let (_b, pb) = detect_in(&[
            ("composer.json", r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#),
            ("phpunit.xml", r#"<phpunit><testsuites><testsuite name="a"><directory suffix="Spec.php">tests</directory></testsuite></testsuites></phpunit>"#),
        ]);
        assert!(pa.extract("tests/UserCheck.php", case).is_test);
        assert!(!pb.extract("tests/UserCheck.php", case).is_test, "the second root must not inherit the first root's suffix");
    }

    #[test]
    fn phpunit_file_entries_are_tests_whatever_their_name() {
        let (_d, p) = detect_in(&[
            ("composer.json", r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#),
            ("phpunit.xml", "<phpunit><testsuites><testsuite name=\"a\"><file>tests/Special.php</file></testsuite></testsuites></phpunit>"),
        ]);
        assert!(p.extract("tests/Special.php", "<?php\nclass Special extends TestCase {}\n").is_test, "a <file> entry runs");
    }

    /// Whether the project is a framework app decides which files a framework test depends on, so a composer change
    /// that adds or removes the framework must rebuild the cached extractions.
    #[test]
    fn discovery_key_follows_the_framework_flag() {
        let check = r#"<phpunit><testsuites><testsuite name="a"><directory suffix="Check.php">tests</directory></testsuite></testsuites></phpunit>"#;
        let with = r#"{"require":{"laravel/framework":"^11"}}"#;
        let without = r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#;
        let (_a, framework) = detect_in(&[("composer.json", with), ("phpunit.xml", check)]);
        let (_b, plain) = detect_in(&[("composer.json", without), ("phpunit.xml", check)]);
        assert_ne!(framework.discovery_key(), plain.discovery_key(), "a framework flip must invalidate cached PHP extractions");
    }

    #[test]
    fn discovery_key_follows_the_phpunit_rules() {
        let check = r#"<phpunit><testsuites><testsuite name="a"><directory suffix="Check.php">tests</directory></testsuite></testsuites></phpunit>"#;
        let spec = r#"<phpunit><testsuites><testsuite name="a"><directory suffix="Spec.php">tests</directory></testsuite></testsuites></phpunit>"#;
        let composer = r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#;
        let (_a, pa) = detect_in(&[("composer.json", composer), ("phpunit.xml", check)]);
        let (_b, pb) = detect_in(&[("composer.json", composer), ("phpunit.xml", spec)]);
        let (_c, pc) = detect_in(&[("composer.json", composer), ("phpunit.xml", check)]);
        assert_ne!(pa.discovery_key(), pb.discovery_key(), "a changed suffix changes what is a test, so cached extractions must be discarded");
        assert_eq!(pa.discovery_key(), pc.discovery_key(), "the same rules give the same key");
        assert!(!pa.discovery_key().is_empty(), "a suffix rule decides extraction, so the key is not empty");
    }

    #[test]
    fn unreadable_phpunit_suffix_widens_to_every_php_file() {
        let (_d, p) = detect_in(&[
            ("composer.json", r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#),
            ("phpunit.xml", r#"<phpunit><testsuites><testsuite name="a"><directory suffix="%SUFFIX%">tests</directory></testsuite></testsuites></phpunit>"#),
        ]);
        assert!(p.full_run_triggers().iter().any(|t| trimtest_core::glob::matches_trigger(t, "src/Deep/User.php")), "a suffix that cannot be read runs everything on any PHP change");
    }

    #[test]
    fn a_framework_is_any_runtime_dependency_not_only_a_known_one() {
        let (_d, p) = detect_in(&[("composer.json", r#"{"require":{"php":"^8.2","mezzio/mezzio":"^3"},"require-dev":{"phpunit/phpunit":"^11"}}"#), ("phpunit.xml", "<phpunit/>")]);
        assert!(p.framework, "mezzio is not on the list, so it cannot be ruled out as a framework");
        let (_d, p) = detect_in(&[("composer.json", r#"{"require":{"php":"^8.2","ext-json":"*"},"require-dev":{"phpunit/phpunit":"^11"}}"#), ("phpunit.xml", "<phpunit/>")]);
        assert!(!p.framework, "platform requirements and dev tools alone are not a framework");
    }

    #[test]
    fn a_known_framework_in_require_dev_still_makes_a_framework() {
        let (_d, p) = detect_in(&[("composer.json", r#"{"require":{"php":"^8.2"},"require-dev":{"phpunit/phpunit":"^11","symfony/framework-bundle":"^7"}}"#), ("phpunit.xml", "<phpunit/>")]);
        assert!(p.framework, "a framework listed only in require-dev (integration tests) must still count");
    }

    #[test]
    fn a_fixture_loaded_by_a_computed_path_stays_in_the_widened_dependencies() {
        let d = tempfile::tempdir().unwrap();
        let files = [
            ("composer.json", r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#),
            ("phpunit.xml", r#"<phpunit><testsuites><testsuite name="a"><directory suffix=".php">tests</directory></testsuite></testsuites></phpunit>"#),
            ("tests/ATest.php", "<?php\nclass ATest extends TestCase {\n    function t($name) { return require __DIR__ . '/fixtures/' . $name . '.php'; }\n}\n"),
            ("tests/fixtures/data.php", "<?php\nreturn [];\n"),
        ];
        for (f, body) in files {
            let path = d.path().join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        let p = detect(d.path(), "", &["composer.json".to_string(), "phpunit.xml".to_string()], &trimtest_core::config::Config::default()).expect("php project");
        let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(p)];
        let cfg = trimtest_core::config::Config::default();
        let sc = trimtest_core::select::scan(d.path(), &adapters, &cfg, None).unwrap();
        // `.php` is a configured suffix, so the fixture is "named" but is not a test: the widened dependency must keep it.
        let base = trimtest_core::select::Baseline::Git { changed: vec!["tests/fixtures/data.php".into()], deleted: vec![], ancestors: vec![], label: "fixture".into(), merge_base: String::new() };
        let sel = trimtest_core::select::select(&sc, &adapters, &cfg, &base, &[], None, trimtest_core::select::Tier::Static).unwrap();
        assert!(sel.adapters[0].selected.iter().any(|t| t.test == "tests/ATest.php"), "a fixture loaded by a computed path must select the test that loads it: {:?}", sel.adapters[0].selected);
    }

    #[test]
    fn phpunit_bootstrap_is_read_in_both_quote_styles() {
        let (_d, p) = detect_in(&[("composer.json", r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#), ("phpunit.xml", "<phpunit bootstrap='tests/single.php'/>")]);
        assert!(p.extra_triggers.iter().any(|t| t == "tests/single.php"), "{:?}", p.extra_triggers);
        let (_d, p) = detect_in(&[("composer.json", r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#), ("phpunit.xml", r#"<phpunit bootstrap="tests/double.php"/>"#)]);
        assert!(p.extra_triggers.iter().any(|t| t == "tests/double.php"), "{:?}", p.extra_triggers);
    }

    #[test]
    fn processes_started_by_a_php_test_are_spotted_in_its_source() {
        let p = php(false);
        assert!(p.spawns_processes("<?php shell_exec('ls');") && p.spawns_processes("<?php $x = new Process(['ls']);") && p.spawns_processes("<?php `ls`;"));
        assert!(!p.spawns_processes("<?php $this->assertSame(1, 1); // exec is a word"));
    }

    #[test]
    fn a_test_named_file_with_a_custom_base_class_is_a_test() {
        let p = php(false);
        let e = p.extract("tests/UserTest.php", "<?php\nclass UserTest extends AppBase { public function testLogin() {} }\n");
        assert!(e.is_test, "a custom base class must not hide a test");
        let e = p.extract("tests/UserTest.php", "<?php\nclass UserTest extends AppBase { /** @test */ public function logs_in() {} }\n");
        assert!(e.is_test);
        assert!(!p.extract("tests/fixtures/data.php", "<?php\nreturn [];\n").is_test);
    }

    #[test]
    fn inc_phtml_and_module_files_are_owned() {
        let p = php(false);
        for f in ["src/a.inc", "views/a.phtml", "mod/x.module", "src/a.php"] {
            assert!(p.owns(f), "{f}");
        }
        assert!(!p.owns("vendor/x/a.inc") && !p.owns("src/a.txt"));
    }

    #[test]
    fn dashed_phpunit_config_names_trigger_a_full_run() {
        let t = php(false).full_run_triggers();
        assert!(t.iter().any(|g| trimtest_core::glob::matches_trigger(g, "phpunit-ci.xml")), "{t:?}");
        assert!(phpunit_xml("phpunit-ci.xml"));
    }

    #[test]
    fn a_directory_prefix_rule_is_unreadable() {
        let (_d, p) = detect_in(&[
            ("composer.json", r#"{"require-dev":{"phpunit/phpunit":"^11"}}"#),
            ("phpunit.xml", r#"<phpunit><testsuites><testsuite name="a"><directory prefix="Check">tests</directory></testsuite></testsuites></phpunit>"#),
        ]);
        assert!(p.rules.unreadable, "a `prefix` names tests this adapter cannot match");
    }

    #[test]
    fn a_skipped_truncated_or_empty_run_is_not_a_recording() {
        let (d, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(d.path().join("src")).unwrap();
        std::fs::write(d.path().join("src/A.php"), "<?php\n").unwrap();
        let run = php(false).coverage("tests/UserTest.php", d.path(), scratch.path()).unwrap();
        assert!(run.steps[0].0.argv.iter().any(|a| a == "--log-junit"), "{:?}", run.steps[0].0.argv);
        let inc = format!("{}\n", d.path().join("src/A.php").display());
        let parse = |junit: Option<&str>| {
            (run.before)();
            std::fs::write(scratch.path().join("php/inc-5.txt"), &inc).unwrap();
            if let Some(j) = junit {
                std::fs::write(scratch.path().join("junit.xml"), j).unwrap();
            }
            (run.parse)().unwrap().unmapped
        };
        assert!(parse(None), "no junit report: the run was cut short");
        assert!(parse(Some(r#"<testsuites><testsuite tests="0" skipped="0"/></testsuites>"#)), "zero tests");
        assert!(parse(Some(r#"<testsuites><testsuite tests="2" skipped="2"/></testsuites>"#)), "all skipped");
        assert!(!parse(Some(r#"<testsuites><testsuite tests="2" skipped="1"/></testsuites>"#)));
    }

    #[test]
    fn a_framework_php_file_is_a_scope_file_for_the_whole_project() {
        assert_eq!(php(true).scope_dir("app/Models/User.php"), Some(String::new()), "added/deleted framework files widen recorded tests");
        let mut sub = php(true);
        sub.root = "svc".into();
        assert_eq!(sub.scope_dir("svc/app/User.php"), Some("svc".into()));
        assert_eq!(php(false).scope_dir("app/Models/User.php"), None, "without a framework classes resolve by name");
        assert_eq!(php(true).scope_dir("tests/UserTest.php"), None, "a test file is not a scope file");
        assert_eq!(php(true).scope_dir("vendor/x/A.php"), None);
        assert_eq!(php(true).scope_dir("tests/Pest.php"), Some("tests".into()));
    }
}
