//! The paths a PowerShell script names, worked out from `$PSScriptRoot`, `Join-Path`, variables and strings.
//!
//! A path is known from the top of the repository, or it floats: only its end is known (`Join-Path $given 'x.ps1'`), so it
//! means every file that ends like it. What can't be told widens a path, it never drops one.
use super::lex::{tokens, Kind, Part, Token};
use std::collections::{BTreeMap, BTreeSet};
use trimtest_core::adapter::parent;

/// Stands for text in a path that could not be told.
const GAP: char = '\u{1}';
/// Brackets and strings in strings that are deeper than this are not read, and may mean anything.
const MAX_DEPTH: usize = 60;
const MAX_NESTED: usize = 4;
/// More values than this for one expression are one unknown. The files among them count as used.
const MAX_VALUES: usize = 12;
/// Only the end of a longer path is looked at.
const MAX_PARTS: usize = 100;
/// A replacement that makes a text longer than this is not carried out.
const MAX_TEXT: usize = 4_000;

#[derive(Clone, Debug, PartialEq)]
struct Place {
    /// Its start is not known.
    floats: bool,
    parts: Vec<String>,
    /// A string as the script has it. Most of those are no paths.
    literal: bool,
    /// The string starts with a separator, so it goes on below what comes before it.
    rooted: bool,
    /// The string starts with `.` or `..` as a directory.
    dotted: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Path(Place),
    /// Not a file of the repository: below the temporary directory, a script block.
    Outside,
}

use Value::{Outside, Path};

fn unknown() -> Value {
    Path(Place { floats: true, parts: vec![], literal: false, rooted: false, dotted: false })
}

fn at(path: &str) -> Value {
    Path(Place { floats: false, parts: split(path), literal: false, rooted: false, dotted: false })
}

fn split(text: &str) -> Vec<String> {
    let parts: Vec<&str> = text.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
    parts[parts.len() - parts.len().min(MAX_PARTS)..].iter().map(|p| p.to_string()).collect()
}

fn literal(text: &str) -> Value {
    let drive = text.as_bytes().get(1) == Some(&b':') && text.as_bytes()[0].is_ascii_alphabetic();
    if drive || text.starts_with('~') || text.starts_with("\\\\") || text.to_lowercase().starts_with("testdrive:") {
        return Outside;
    }
    if text.contains("://") || text.contains(['<', '>', '"', '|', '\n']) {
        return Path(Place { floats: true, parts: vec![], literal: true, rooted: text.starts_with(['/', '\\']), dotted: false });
    }
    let dotted = matches!(text.split(['/', '\\']).next(), Some("." | ".."));
    Path(Place { floats: true, parts: split(text), literal: true, rooted: text.starts_with(['/', '\\']), dotted })
}

/// The directory that a script is started in. Mostly the top of the repository, but nothing says so.
fn current() -> Vec<Value> {
    vec![at(""), unknown()]
}

/// Strings that stand where only a path can: `src` is one there too, and `.` is a directory.
fn as_paths(values: &[Value]) -> Vec<Value> {
    let path = |v: &Value| match v {
        Path(p) if p.literal && p.dotted && p.parts.iter().all(|x| x == "..") => at(""),
        Path(p) if p.literal && !p.parts.is_empty() => Path(Place { literal: false, ..p.clone() }),
        v => v.clone(),
    };
    values.iter().map(path).collect()
}

/// `parts` below `base`, with each `..` resolved.
fn below(base: &Value, parts: &[String]) -> Value {
    let Path(b) = base else { return Outside };
    let mut out = b.clone();
    out.literal &= !parts.iter().any(|p| p.contains(GAP));
    for p in parts {
        // The directory above one that is not known may be that one's, or any below it.
        let open = out.parts.last().is_some_and(|l| l == &GAP.to_string());
        match p.as_str() {
            ".." if open => {}
            ".." if out.parts.last().is_some_and(|l| l != "..") => {
                out.parts.pop();
            }
            ".." if out.literal => out.parts.push(p.clone()),
            ".." if out.floats => {}
            ".." => return Outside,
            _ => out.parts.push(p.clone()),
        }
    }
    Path(out)
}

fn join(base: &[Value], child: &[Value]) -> Vec<Value> {
    if base.len() * child.len() > MAX_VALUES && child.len() > 1 {
        // Anything below the base.
        return join(base, &[unknown()]);
    }
    let mut out = Vec::new();
    for b in base {
        for c in child {
            out.push(match c {
                Path(c) if c.literal => below(b, &c.parts),
                Path(c) if c.floats && c.parts.is_empty() => below(b, &[GAP.to_string()]),
                // What floats may be a path below the base, or one of its own.
                Path(c) if c.floats => below(b, &[vec![GAP.to_string()], c.parts.clone()].concat()),
                c => c.clone(),
            });
        }
    }
    out
}

fn distinct(mut values: Vec<Value>) -> Vec<Value> {
    let mut seen: Vec<Value> = Vec::new();
    values.retain(|v| !seen.contains(v) && (seen.push(v.clone()), true).1);
    values
}

/// Names to look for in some directory, and not below the current one.
fn literals(values: &[Value]) -> Vec<Value> {
    values.iter().map(|v| if let Path(p) = v { Path(Place { literal: true, ..p.clone() }) } else { v.clone() }).collect()
}

fn up(values: &[Value]) -> Vec<Value> {
    values.iter().map(|v| below(v, &["..".to_string()])).collect()
}

/// Paths with another end: `$PSCommandPath.Replace('.Tests.ps1', '.ps1')`.
fn changed(values: &[Value]) -> Vec<Value> {
    let change = |v: &Value| match v {
        Path(p) if p.literal => literal(&GAP.to_string()),
        Path(p) if !p.parts.is_empty() => below(&below(v, &["..".to_string()]), &[GAP.to_string()]),
        Path(_) => unknown(),
        Outside => Outside,
    };
    values.iter().map(change).collect()
}

/// The first path of a list such as `$dir/modules;$env:PSModulePath`. What stands between two paths may be unknown.
fn first_of_list(v: &Value) -> Vec<Value> {
    let Path(p) = v else { return vec![] };
    let cut = |by: &[char]| {
        let n = p.parts.iter().position(|x| x.contains(by))?;
        let mut first = p.clone();
        first.parts.truncate(n + 1);
        let end = first.parts[n].find(by)?;
        first.parts[n].truncate(end);
        (end > 0).then_some(Path(first))
    };
    vec![cut(&[';', ':']).unwrap_or_else(|| v.clone())].into_iter().chain(cut(&[GAP])).collect()
}

/// Every directory above `v`.
fn all_above(v: &Value) -> Vec<Value> {
    match v {
        Path(p) if !p.floats => (0..p.parts.len()).map(|n| at(&p.parts[..n].join("/"))).collect(),
        _ => vec![],
    }
}

/// The text that a pattern stands for, with `/` for each separator. None for one that stands for several.
fn pattern_text(pattern: &str) -> Option<String> {
    let (mut out, mut chars) = (String::new(), pattern.trim_start_matches('^').trim_end_matches('$').chars());
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                '\\' => out.push('/'),
                c if c.is_alphanumeric() => return None,
                c => out.push(c),
            },
            '(' | ')' | '[' | ']' | '{' | '+' | '*' | '?' | '|' | '^' | '$' => return None,
            c => out.push(c),
        }
    }
    Some(out)
}

/// Paths after one text in them was replaced with another: what that gives if both are known, and what else it may give.
fn replaced(values: &[Value], old: Option<String>, new: Option<String>) -> Vec<Value> {
    let mut out = changed(values);
    let (Some(old), Some(new)) = (old.filter(|o| !o.is_empty()), new) else {
        out.push(unknown());
        return out;
    };
    let old = old.to_lowercase();
    for v in values {
        let Path(p) = v else { continue };
        let text = format!("/{}", p.parts.join("/"));
        let low = text.to_lowercase();
        if low.len() != text.len() || !low.contains(&old) {
            continue;
        }
        let (mut next, mut from) = (String::new(), 0);
        for (at, found) in low.match_indices(&old) {
            next.push_str(text.get(from..at).unwrap_or_default());
            next.push_str(&new);
            from = at + found.len();
            if next.len() > MAX_TEXT {
                return vec![unknown()];
            }
        }
        next.push_str(text.get(from..).unwrap_or_default());
        out.insert(0, Path(Place { parts: split(&next), ..p.clone() }));
    }
    distinct(out)
}

/// A piece of a text that is put together.
enum Piece {
    Text(String),
    Values(Vec<Value>),
}

/// What a script uses: globs of files from the top of the repository.
#[derive(Default, Debug, PartialEq)]
pub struct Uses {
    pub globs: BTreeSet<String>,
    /// It loads a script whose name can't be told.
    pub any_script: bool,
}

pub const SCRIPTS: [&str; 3] = ["ps1", "psm1", "psd1"];

fn is_script(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| SCRIPTS.contains(&e.to_lowercase().as_str()))
}

/// Programs that build or test what lies in the repository, whatever file they are given.
fn builds(command: &str) -> bool {
    #[rustfmt::skip]
    const PROGRAMS: &[&str] = &[
        "dotnet", "msbuild", "nuget", "vstest.console", "cargo", "npm", "pnpm", "yarn", "npx", "bun", "deno", "tsc", "make", "nmake", "ninja", "cmake", "ctest", "meson", "go", "gradle", "gradlew",
        "mvn", "mvnw", "sbt", "swift", "xcodebuild", "flutter", "dart", "bazel", "bazelisk", "invoke-build", "invoke-psake", "pytest", "tox", "nox", "uv", "poetry", "bundle", "rake", "just",
        "pre-commit", "terraform", "tofu", "terragrunt", "packer", "docker", "docker-compose", "podman", "helm", "kustomize",
    ];
    PROGRAMS.contains(&command.trim_end_matches(".exe").trim_end_matches(".cmd").trim_end_matches(".bat"))
}

/// Does this text start such a program: `dotnet`, `"$tools/dotnet.exe"`, `dotnet build -c Release`?
fn starts_builder(v: &Value) -> bool {
    let Path(p) = v else { return false };
    let command = p.parts.join("/").to_lowercase();
    command.split_whitespace().next().and_then(|c| c.rsplit('/').next()).is_some_and(builds)
}

/// Commands that start the program or the command line they are given.
fn starts_others(command: &str) -> bool {
    matches!(command.trim_end_matches(".exe"), "start-process" | "saps" | "start" | "invoke-expression" | "iex" | "cmd" | "bash" | "sh" | "wsl" | "pwsh" | "powershell" | "sudo" | "exec")
}

/// Commands whose arguments are files or directories.
fn takes_files(command: &str) -> bool {
    const COMMANDS: &[&str] = &[
        "get-childitem",
        "gci",
        "ls",
        "dir",
        "get-item",
        "gi",
        "get-content",
        "gc",
        "cat",
        "type",
        "test-path",
        "resolve-path",
        "convert-path",
        "copy-item",
        "copy",
        "cp",
        "cpi",
        "move-item",
        "mv",
        "rename-item",
        "select-string",
        "sls",
        "import-csv",
        "import-clixml",
        "import-powershelldatafile",
        "import-localizeddata",
        "test-modulemanifest",
        "test-scriptfileinfo",
        "get-filehash",
        "compress-archive",
        "expand-archive",
        "invoke-scriptanalyzer",
        "invoke-pester",
        "get-acl",
        "unblock-file",
        "python",
        "python3",
        "py",
        "node",
        "ruby",
        "perl",
        "php",
        "bash",
        "sh",
        "pwsh",
        "powershell",
    ];
    COMMANDS.contains(&command.trim_end_matches(".exe"))
}

/// Parameters that take a file or a directory in whatever command.
fn is_path_parameter(name: &str) -> bool {
    matches!(name, "-path" | "-literalpath" | "-lp" | "-pspath" | "-filepath" | "-file" | "-inputfile" | "-inputpath" | "-scriptpath" | "-workingdirectory")
}

/// Keys of a module manifest that name files beside it.
fn names_files(key: &str) -> bool {
    matches!(key, "rootmodule" | "moduletoprocess" | "nestedmodules" | "scriptstoprocess" | "formatstoprocess" | "typestoprocess" | "requiredassemblies" | "filelist" | "powershelldatafile")
}

/// Commands whose arguments are messages, or places that they write to or go to.
fn says_or_writes(command: &str) -> bool {
    const OTHERS: &[&str] =
        &["throw", "remove-item", "new-item", "set-content", "add-content", "clear-content", "out-file", "export-csv", "export-clixml", "push-location", "set-location", "cd", "should"];
    command.starts_with("write-") || OTHERS.contains(&command)
}

/// An argument of a command, with the parameter before it. That may be a switch which takes no argument.
struct Arg {
    parameter: String,
    values: Vec<Value>,
}

fn all(args: &[Arg]) -> Vec<Value> {
    args.iter().flat_map(|a| a.values.iter().cloned()).collect()
}

/// Takes the argument of the first parameter that starts with one of `names`.
fn take(args: &mut Vec<Arg>, names: &[&str]) -> Option<Vec<Value>> {
    let at = args.iter().position(|a| names.iter().any(|n| a.parameter.starts_with(n)))?;
    Some(args.remove(at).values)
}

/// For each token the index after the bracket that closes it, or the end.
fn closes(tokens: &[Token]) -> Vec<usize> {
    let (mut out, mut open) = (vec![tokens.len(); tokens.len()], Vec::new());
    for (k, t) in tokens.iter().enumerate() {
        match t.kind {
            Kind::Sym('(' | '[' | '{') => open.push(k),
            Kind::Sym(')' | ']' | '}') => {
                if let Some(o) = open.pop() {
                    out[o] = k + 1;
                }
            }
            _ => {}
        }
    }
    out
}

struct Reader<'a> {
    tokens: &'a [Token],
    closes: &'a [usize],
    /// Is this a module manifest?
    manifest: bool,
    /// Open brackets around this place, and strings around this code.
    depth: usize,
    nested: usize,
    vars: BTreeMap<String, Vec<Value>>,
    /// Is this the last round, with every assignment known?
    last: bool,
    uses: Uses,
    /// Turns a path into the glob that matches it.
    spell: &'a dyn Fn(&str) -> String,
}

/// What the script at `rel` uses. `spell` gives each part of a path the spelling that the repository has.
pub fn uses(rel: &str, src: &str, spell: &dyn Fn(&str) -> String) -> Uses {
    let list = tokens(src);
    let given =
        [("psscriptroot", at(parent(rel))), ("pscommandpath", at(rel)), ("testdrive", Outside), ("home", Outside), ("null", Outside), ("true", Outside), ("false", Outside), ("pshome", Outside)];
    let mut vars: BTreeMap<String, Vec<Value>> = given.into_iter().map(|(k, v)| (k.to_string(), vec![v])).collect();
    vars.insert("myinvocation".into(), vec![at(rel)]);
    vars.insert("pwd".into(), current());
    let (closes, manifest) = (closes(&list), rel.to_lowercase().ends_with(".psd1"));
    // Functions use variables that the script sets further down, so assignments are read before anything else.
    for last in [false, false, true] {
        let mut r = Reader { tokens: &list, closes: &closes, manifest, depth: 0, nested: 0, vars: std::mem::take(&mut vars), last, uses: Uses::default(), spell };
        let mut i = 0;
        while i < list.len() {
            i = r.statement(i).max(i + 1);
        }
        if last {
            return r.uses;
        }
        vars = r.vars;
    }
    unreachable!()
}

impl Reader<'_> {
    fn kind(&self, i: usize) -> Option<&Kind> {
        self.tokens.get(i).map(|t| &t.kind)
    }
    fn is(&self, i: usize, c: char) -> bool {
        self.kind(i) == Some(&Kind::Sym(c))
    }
    /// The next token from `i` on that is no line break.
    fn line(&self, mut i: usize) -> usize {
        while self.kind(i) == Some(&Kind::Newline) {
            i += 1;
        }
        i
    }
    /// The text of the string at `i`, if it has no variables.
    fn plain(&self, i: usize) -> Option<&str> {
        match self.kind(i)? {
            Kind::Str(p) | Kind::Word(p) => match p.as_slice() {
                [] => Some(""),
                [Part::Text(t)] => Some(t),
                _ => None,
            },
            _ => None,
        }
    }
    /// The same after the comma that follows the value at `i`. Nothing there is an empty text.
    fn plain_after(&self, i: usize) -> Option<String> {
        if self.is(i + 1, ',') { self.plain(self.line(i + 2)) } else { Some("") }.map(|t| t.replace('\\', "/"))
    }
    fn glued(&self, i: usize) -> bool {
        self.tokens.get(i).is_some_and(|t| t.glued)
    }
    /// The text of an unquoted word without variables, in lower case.
    fn word(&self, i: usize) -> Option<String> {
        match self.kind(i) {
            Some(Kind::Word(p)) => match p.as_slice() {
                [Part::Text(t)] => Some(t.to_lowercase()),
                _ => None,
            },
            _ => None,
        }
    }

    fn emit(&mut self, values: &[Value]) {
        if !self.last {
            return;
        }
        for v in values {
            let Path(p) = v else { continue };
            let parts: Vec<&String> = p.parts.iter().skip_while(|x| p.floats && *x == "..").collect();
            let name = parts.last().map(|s| s.as_str()).unwrap_or_default();
            if p.literal && parts.len() < 2 && !is_script(name) && !(p.dotted && !parts.is_empty()) {
                // A sentence may still name files.
                continue;
            }
            // `"$a\\$b"` names nothing, and neither does the `\\s` of a pattern.
            let named = |x: &&String| x.split(|c: char| !c.is_alphabetic()).any(|w| w.len() > 1);
            if p.floats && !parts.iter().any(named) {
                continue;
            }
            let glob: Vec<String> = parts.iter().map(|x| if x.chars().eq([GAP]) { "**".to_string() } else { (self.spell)(x).replace(GAP, "*") }).collect();
            let glob = format!("{}{}", if p.floats { "**/" } else { "" }, glob.join("/"));
            if glob.is_empty() || glob.ends_with("**") {
                self.uses.globs.insert(if glob.is_empty() { "**".into() } else { glob });
            } else {
                // It may be a directory.
                self.uses.globs.insert(format!("{glob}/**"));
                if !is_script(name) {
                    // `Import-Module ./Thing` and `& ./build` leave out the extension.
                    let script = format!("{glob}.{{{}}}", SCRIPTS.join(","));
                    self.uses.globs.insert(if script.contains('/') { script } else { format!("./{script}") });
                }
                self.uses.globs.insert(if glob.contains('/') { glob } else { format!("./{glob}") });
            }
        }
    }

    /// The values of a string or word, and every path that only a part of it holds.
    fn text(&mut self, parts: &[Part]) -> Vec<Value> {
        let whole: String = parts.iter().map(|p| if let Part::Text(t) = p { t.as_str() } else { "" }).collect();
        if whole.trim().contains(char::is_whitespace) {
            self.words(parts);
        }
        if whole.contains('\n') {
            return vec![unknown()];
        }
        let mut pieces = Vec::new();
        for part in parts {
            pieces.push(match part {
                Part::Text(t) => Piece::Text(t.clone()),
                Part::Var(v) => Piece::Values(self.var(v)),
                Part::Code(c) => Piece::Values(self.inner(c)),
            });
        }
        self.put_together(&pieces)
    }

    fn put_together(&mut self, pieces: &[Piece]) -> Vec<Value> {
        // What comes before the text so far, and that text.
        let mut so_far: Vec<(Option<Value>, String)> = vec![(None, String::new())];
        for (n, piece) in pieces.iter().enumerate() {
            let values = match piece {
                Piece::Text(t) => {
                    so_far.iter_mut().for_each(|(_, s)| s.push_str(t));
                    continue;
                }
                Piece::Values(v) => v,
            };
            if so_far.len() * values.len() > MAX_VALUES {
                // Anything may stand here.
                self.emit(values);
                so_far.iter_mut().for_each(|(_, s)| s.push(GAP));
                continue;
            }
            let mut next = Vec::new();
            for (base, s) in &so_far {
                for v in values {
                    next.push(match v {
                        Path(p) if p.literal => (base.clone(), format!("{s}{}", p.parts.join("/"))),
                        v if n == 0 => (Some(v.clone()), String::new()),
                        // A path from the top goes on with nothing: this is a list, as in `$a;$b`.
                        Path(p) if !p.floats && !s.contains(char::is_whitespace) => {
                            if let Some(before) = base.as_ref().filter(|_| s.starts_with(['/', '\\'])) {
                                self.emit(&first_of_list(&below(before, &split(s))));
                            }
                            (Some(v.clone()), String::new())
                        }
                        // A path inside a longer text, such as a command line.
                        v => {
                            self.emit(std::slice::from_ref(v));
                            (base.clone(), format!("{s}{GAP}"))
                        }
                    });
                }
            }
            so_far = next;
        }
        let value = |(base, s): (Option<Value>, String)| match base {
            None => literal(&s),
            Some(b) if s.is_empty() => b,
            Some(b) if s.starts_with(['/', '\\']) => below(&b, &split(&s)),
            // `"$name.ps1"`: the text goes on with the last part of the path.
            Some(Path(mut p)) => {
                let mut rest = split(&s);
                let last = p.parts.pop().unwrap_or_else(|| GAP.to_string());
                rest[0] = format!("{last}{}", rest[0]);
                below(&Path(p), &rest)
            }
            Some(Outside) => Outside,
        };
        distinct(so_far.into_iter().filter(|(b, s)| b.is_none() || s.is_empty() || !split(s).is_empty()).map(value).collect())
    }

    /// `format -f items`
    fn format(&mut self, format: &[Value], items: &[Vec<Value>]) -> Vec<Value> {
        let mut out = Vec::new();
        for f in format {
            let Path(p) = f else { continue };
            // `"$PSScriptRoot/{0}.ps1"`: the path before the first place to fill.
            let start = if p.literal { 0 } else { p.parts.iter().position(|x| x.contains('{')).unwrap_or(p.parts.len()) };
            let mut pieces = if p.literal { vec![] } else { vec![Piece::Values(vec![Path(Place { parts: p.parts[..start].to_vec(), ..p.clone() })])] };
            let text = format!("{}{}", if p.literal && !p.rooted || start == p.parts.len() { "" } else { "/" }, p.parts[start..].join("/"));
            for (n, t) in text.split('{').enumerate() {
                // `{0:d2}`
                let (place, rest) = if n == 0 { (None, t) } else { t.split_once('}').map_or((None, t), |(p, rest)| (Some(p), rest)) };
                if let Some(p) = place {
                    let item = p.split([':', ',']).next().and_then(|n| n.trim().parse::<usize>().ok()).and_then(|n| items.get(n));
                    // One item may be a list with all of them.
                    pieces.push(Piece::Values(item.cloned().unwrap_or_else(|| [items.concat(), vec![unknown()]].concat())));
                }
                if !rest.is_empty() {
                    pieces.push(Piece::Text(rest.to_string()));
                }
            }
            out.extend(self.put_together(&pieces));
        }
        self.limit(out)
    }

    /// `parts -join '/'`. Two equal parts are one here, so only what comes after the last `..` is sure.
    fn joined(&mut self, parts: &[Value], by: &[Value]) -> Vec<Value> {
        let slash = by.iter().any(|v| matches!(v, Path(p) if p.literal && p.rooted && p.parts.is_empty()));
        if !slash {
            self.emit(parts);
            return vec![unknown()];
        }
        let below = parts.iter().rposition(|v| matches!(v, Path(p) if p.literal && p.parts.iter().any(|x| x == ".."))).map_or(0, |n| n + 1);
        let names = parts[below..].iter().flat_map(|v| match v {
            Path(p) if p.literal => p.parts.clone(),
            _ => vec![GAP.to_string()],
        });
        vec![Path(Place { floats: true, parts: names.collect(), literal: false, rooted: false, dotted: false })]
    }

    /// Too many values are one that is not known, and the files among them are used.
    fn limit(&mut self, values: Vec<Value>) -> Vec<Value> {
        let values = distinct(values);
        if values.len() > MAX_VALUES {
            self.emit(&values);
            return vec![unknown()];
        }
        values
    }

    /// The words of a longer text that look like paths.
    fn words(&mut self, parts: &[Part]) {
        let mut word: Vec<Part> = Vec::new();
        for p in parts {
            let Part::Text(t) = p else {
                word.push(p.clone());
                continue;
            };
            for (n, piece) in t.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '(' | ')' | ',' | ';' | '=')).enumerate() {
                if n > 0 {
                    let values = self.text(&std::mem::take(&mut word));
                    self.emit(&values);
                }
                if !piece.is_empty() {
                    word.push(Part::Text(piece.to_string()));
                }
            }
        }
        let values = self.text(&word);
        self.emit(&values);
    }

    /// The variable at `i` is a file or directory. If this script never sets it, the one that loads this script or is loaded
    /// by it does, so it may be any.
    fn given(&mut self, i: usize) {
        if let Some(Kind::Var(name)) = self.kind(i) {
            let automatic = matches!(name.as_str(), "_" | "psitem" | "args" | "input" | "matches" | "error" | "this");
            self.uses.any_script |= self.last && !automatic && !name.contains(':') && !self.vars.contains_key(name) && !self.glued(i + 1);
        }
    }

    /// For code that is not read.
    fn anything(&mut self) -> Vec<Value> {
        self.uses.globs.insert("**".into());
        self.uses.any_script = true;
        vec![unknown()]
    }

    /// The value of the code in `$(...)`.
    fn inner(&mut self, code: &str) -> Vec<Value> {
        if self.nested >= MAX_NESTED {
            return self.anything();
        }
        let list = tokens(code);
        let closes = closes(&list);
        let mut r = Reader { tokens: &list, closes: &closes, manifest: false, depth: 0, nested: self.nested + 1, vars: self.vars.clone(), last: self.last, uses: Uses::default(), spell: self.spell };
        let v = r.pipeline(0, true).0;
        self.uses.globs.append(&mut r.uses.globs);
        self.uses.any_script |= r.uses.any_script;
        v
    }

    fn var(&self, name: &str) -> Vec<Value> {
        if let Some(v) = self.vars.get(name) {
            return v.clone();
        }
        match name.strip_prefix("env:") {
            Some(
                "temp" | "tmp" | "tmpdir" | "home" | "userprofile" | "appdata" | "localappdata" | "programdata" | "programfiles" | "systemroot" | "windir" | "runner_temp" | "systemdrive" | "path",
            ) => vec![Outside],
            Some("github_workspace" | "build_sourcesdirectory" | "appveyor_build_folder" | "system_defaultworkingdirectory") => vec![at("")],
            _ => vec![unknown()],
        }
    }

    fn set(&mut self, name: String, values: Vec<Value>) {
        if matches!(name.as_str(), "null" | "psscriptroot") {
            return;
        }
        // Other scripts may use these: the one that loads this one, or that gets this environment.
        let environment = name.starts_with("env:");
        let scripts: Vec<Value> = values.iter().filter(|v| matches!(v, Path(p) if environment || p.parts.last().is_some_and(|n| is_script(n)))).flat_map(first_of_list).collect();
        self.emit(&scripts);
        let mut known = self.vars.remove(&name).unwrap_or_default();
        known.extend(values);
        let known = self.limit(known);
        self.vars.insert(name, known);
    }

    /// Whoever calls a script or function may give its parameters, in the brackets at `i`, other values than their defaults.
    fn parameters(&mut self, i: usize) {
        let (mut k, end, mut starts) = (i + 1, self.close(i), true);
        while k < end {
            match self.kind(k).cloned() {
                Some(Kind::Var(name)) if starts => {
                    self.set(name, vec![unknown()]);
                    starts = false;
                }
                Some(Kind::Sym(',')) => starts = true,
                // An attribute or a type stands before the name.
                Some(Kind::Sym('(' | '{' | '[')) => {
                    k = self.close(k);
                    continue;
                }
                Some(Kind::Newline) => {}
                _ => starts = false,
            }
            k += 1;
        }
    }

    /// Reads one statement and says where the next begins.
    fn statement(&mut self, mut i: usize) -> usize {
        while matches!(self.kind(i), Some(Kind::Newline | Kind::Sym(';' | '{' | '}' | ')' | ']' | ',' | '|'))) {
            i += 1;
        }
        // `[string]$x = ...`
        let start = i;
        while self.is(i, '[') {
            i = self.close(i);
        }
        if let Some(Kind::Var(name)) = self.kind(i).cloned() {
            let plus = self.word(i + 1).is_some_and(|w| w == "+") && self.is(i + 2, '=') && self.glued(i + 2);
            if self.is(i + 1, '=') || plus {
                let (mut values, next) = self.pipeline(i + if plus { 3 } else { 2 }, false);
                // `while (...) { $root = Split-Path $root }` may go up to the top.
                let itself = (i + 2..next).any(|k| self.kind(k) == Some(&Kind::Var(name.clone())));
                let known = self.vars.get(&name).filter(|_| itself).cloned().unwrap_or_default();
                let above: Vec<Value> = known.iter().filter(|k| up(std::slice::from_ref(k)).iter().any(|u| u != *k && values.contains(u))).flat_map(all_above).collect();
                values.extend(above);
                self.set(name, values);
                return next;
            }
        }
        if self.word(start).is_some_and(|w| w == "foreach") && self.is(start + 1, '(') {
            if let (Some(Kind::Var(name)), Some("in")) = (self.kind(start + 2).cloned(), self.word(start + 3).as_deref()) {
                let (values, next) = self.pipeline(start + 4, true);
                self.emit(&values);
                self.set(name, values);
                return next + 1;
            }
        }
        if self.word(start).is_some_and(|w| w == "param") && self.is(start + 1, '(') {
            self.parameters(start + 1);
        }
        if self.word(start).is_some_and(|w| w == "function" || w == "filter") && self.is(start + 2, '(') {
            self.parameters(start + 2);
            return start + 2;
        }
        if matches!(self.word(start).as_deref(), Some("param" | "if" | "elseif" | "while" | "switch" | "until" | "for" | "return" | "else" | "try" | "finally" | "catch" | "in")) {
            return start + 1;
        }
        if self.is(start, '(') {
            // `(...)` may hold assignments, as in `param (` and `if (`.
            return start + 1;
        }
        let (values, next) = self.pipeline(start, false);
        self.emit(&values);
        next
    }

    /// The index after the bracket that closes the one at `i`.
    fn close(&self, i: usize) -> usize {
        self.closes[i]
    }

    fn ends(&self, i: usize, inside: bool) -> bool {
        match self.kind(i) {
            None | Some(Kind::Sym(')' | ';' | '{' | '}' | ']')) => true,
            Some(Kind::Newline) => !inside,
            _ => false,
        }
    }

    /// Commands joined by `|`, up to the end of the statement or, `inside` brackets, to the one that closes them.
    fn pipeline(&mut self, mut i: usize, inside: bool) -> (Vec<Value>, usize) {
        let mut piped: Option<Vec<Value>> = None;
        loop {
            while inside && self.kind(i) == Some(&Kind::Newline) {
                i += 1;
            }
            let (values, next) = self.command(i, inside, piped.take());
            i = next;
            if self.is(i, '|') {
                i += 1;
                while self.kind(i) == Some(&Kind::Newline) || self.is(i, '|') {
                    i += 1;
                }
                piped = Some(values);
                continue;
            }
            // More statements in `$( ... )`: what the last one gives counts.
            if inside && (self.is(i, ';') || self.kind(i) == Some(&Kind::Newline)) {
                self.emit(&values);
                i += 1;
                continue;
            }
            return (values, i);
        }
    }

    fn command(&mut self, mut i: usize, inside: bool, piped: Option<Vec<Value>>) -> (Vec<Value>, usize) {
        if self.ends(i, inside) {
            return (piped.unwrap_or_else(|| vec![unknown()]), i);
        }
        let runs = self.is(i, '.') || self.is(i, '&');
        let sources = self.is(i, '.');
        if runs {
            i += 1;
            if self.ends(i, inside) {
                return (vec![unknown()], i);
            }
            if self.word(i).is_some_and(|w| builds(&w)) {
                return self.command(i, inside, piped);
            }
            let (values, next) = self.expression(i);
            if self.last && values.iter().any(starts_builder) {
                self.uses.globs.insert("**".into());
            }
            if sources && self.last && values.iter().any(|v| *v == unknown()) && self.kind(i) != Some(&Kind::Var("_".into())) {
                self.uses.any_script = true;
            }
            self.given(i);
            self.emit(&values);
            let (args, next) = self.arguments(next, inside);
            self.emit(&all(&args));
            return (vec![unknown()], next);
        }
        let Some(name) = self.word(i).filter(|w| w.starts_with(|c: char| c.is_alphabetic()) && !self.is(i + 1, '=')) else {
            return self.operation(i, inside, piped);
        };
        let scripted = is_script(&name) || name.contains(['/', '\\']);
        let quiet = says_or_writes(&name);
        if scripted {
            let (v, _) = self.expression(i);
            self.emit(&v);
        }
        if self.last && builds(&name) {
            self.uses.globs.insert("**".into());
        }
        let (mut args, next) = self.arguments(i + 1, inside);
        let switches: Vec<String> = (i + 1..next).filter_map(|k| self.word(k)).filter(|w| w.starts_with('-')).collect();
        let filters = matches!(name.as_str(), "where-object" | "?" | "foreach-object" | "%");
        let given = piped.clone().unwrap_or_default();
        args.splice(0..0, piped.filter(|_| !filters).map(|values| Arg { parameter: String::new(), values }));
        if starts_others(&name) && self.last && args.iter().flat_map(|a| &a.values).any(starts_builder) {
            self.uses.globs.insert("**".into());
        }
        let files = takes_files(&name);
        if files {
            (i + 1..next).for_each(|k| self.given(k));
        }
        for a in args.iter_mut().filter(|a| files || is_path_parameter(&a.parameter)) {
            a.values = as_paths(&a.values);
        }
        let values = match name.as_str() {
            "join-path" if args.len() > 1 => {
                let child = take(&mut args, &["-c"]);
                let base = take(&mut args, &["-p"]).unwrap_or_else(|| args.remove(0).values);
                child.into_iter().chain(args.into_iter().map(|a| a.values)).fold(base, |base, child| join(&base, &child))
            }
            "split-path" if switches.iter().any(|s| s.starts_with("-l") && !s.starts_with("-lit") || s.starts_with("-e")) => match args.first() {
                // The name alone, which a script joins to something again.
                Some(a) => a.values.iter().map(|v| if let Path(Place { parts, .. }) = v { literal(parts.last().map_or(&GAP.to_string(), |x| x)) } else { Outside }).collect(),
                None => vec![unknown()],
            },
            "split-path" => up(args.first().map_or(&[unknown()][..], |a| &a.values)),
            "resolve-path" | "convert-path" | "get-item" if !args.is_empty() => args.remove(0).values,
            "get-location" | "pwd" => current(),
            "git" if switches.iter().any(|s| s == "--show-toplevel") => vec![at("")],
            // They look through the whole repository.
            "git" if args.first().is_some_and(|a| a.values.iter().any(|v| matches!(v, Path(p) if matches!(p.parts.join("/").as_str(), "ls-files" | "grep" | "archive")))) => {
                self.emit(&[at("")]);
                vec![unknown()]
            }
            "get-childitem" | "gci" | "ls" | "dir" => {
                // Switches: what follows them is the directory.
                args.iter_mut().filter(|a| matches!(a.parameter.as_str(), "-file" | "-directory" | "-hidden" | "-name") || a.parameter.starts_with("-r")).for_each(|a| a.parameter.clear());
                let only = take(&mut args, &["-fi", "-in"]);
                take(&mut args, &["-ex"]);
                // Without a directory it is the current one, whatever a script made that.
                let mut found = if args.is_empty() { current() } else { args.remove(0).values };
                if let Some(only) = only {
                    // `-Filter *.ps1`: these names alone, at any depth.
                    found = join(&join(&found, &[unknown()]), &literals(&only));
                }
                if args.is_empty() && found == current() && !switches.iter().any(|s| s.starts_with("-r")) {
                    found = vec![unknown()];
                }
                self.emit(&found);
                self.emit(&all(&args));
                found
            }
            "import-localizeddata" => {
                // `en-US/My.psd1` beside `My.psm1`, unless it names another file or directory.
                let script = self.var("pscommandpath");
                let own = script.iter().filter_map(|v| if let Path(p) = v { p.parts.last() } else { None }).filter_map(|n| n.rsplit_once('.')).map(|(n, _)| literal(&format!("{n}.psd1")));
                let own = join(&join(&up(&script), &[unknown()]), &own.collect::<Vec<_>>());
                self.emit(&own);
                self.emit(&all(&args));
                vec![unknown()]
            }
            "new-temporaryfile" => vec![Outside],
            "should" => {
                // What is checked may be a file. What it is compared with is none.
                let checked = take(&mut args, &["-act"]).unwrap_or_default();
                self.emit(&checked);
                self.emit(&given);
                vec![unknown()]
            }
            "new-item" | "ni" => {
                // What a link leads to.
                let target = take(&mut args, &["-v", "-ta"]).unwrap_or_default();
                self.emit(&target);
                vec![unknown()]
            }
            _ if quiet => vec![unknown()],
            "import-module" | "ipmo" | "using" => {
                let module = |v: &Value| match v {
                    Path(p) if p.literal && p.parts.len() == 1 && !p.dotted && !is_script(&p.parts[0]) => {
                        vec![literal(&format!("{}.psm1", p.parts[0])), literal(&format!("{}.psd1", p.parts[0]))]
                    }
                    v => vec![v.clone()],
                };
                let loaded = args.first().map(|a| a.values.clone()).unwrap_or_default();
                self.uses.any_script |= self.last && name != "using" && loaded.contains(&unknown());
                let named: Vec<Value> = all(&args).iter().flat_map(module).collect();
                self.emit(&named);
                vec![unknown()]
            }
            _ => {
                self.emit(&all(&args));
                vec![unknown()]
            }
        };
        (self.limit(values), next)
    }

    /// The values of each argument of a command.
    fn arguments(&mut self, mut i: usize, inside: bool) -> (Vec<Arg>, usize) {
        let mut out: Vec<Arg> = Vec::new();
        let mut parameter = String::new();
        let mut list = false;
        while !self.ends(i, inside) && !self.is(i, '|') {
            if self.kind(i) == Some(&Kind::Newline) && !list {
                break;
            }
            if self.kind(i) == Some(&Kind::Newline) || self.is(i, '=') || self.is(i, '&') {
                i += 1;
                continue;
            }
            if self.is(i, '.') {
                out.push(Arg { parameter: std::mem::take(&mut parameter), values: vec![literal(".")] });
                i += 1;
                continue;
            }
            if self.is(i, ',') {
                list = true;
                i += 1;
                continue;
            }
            if let Some(w) = self.word(i).filter(|w| w.starts_with('-')) {
                match w.split_once(':') {
                    // `-Path:../x.ps1`, in the spelling the script has.
                    Some((p, value)) if !value.is_empty() => {
                        let Some(Kind::Word(whole)) = self.kind(i) else { unreachable!("a word") };
                        let Some(Part::Text(text)) = whole.first() else { unreachable!("of one text") };
                        out.push(Arg { parameter: p.to_string(), values: vec![literal(&text[text.find(':').map_or(0, |n| n + 1)..])] });
                        i += 1;
                        continue;
                    }
                    Some((p, _)) => parameter = p.to_string(),
                    None if w.contains(['/', '\\']) => {}
                    None => parameter = w.clone(),
                }
                if !w.contains(['/', '\\']) {
                    i += 1;
                    continue;
                }
            }
            let (values, next) = self.expression(i);
            i = next.max(i + 1);
            match out.last_mut().filter(|_| list) {
                Some(a) => a.values.extend(values),
                None => out.push(Arg { parameter: std::mem::take(&mut parameter), values }),
            }
            list = false;
        }
        (out, i)
    }

    /// An expression with operators. `+` joins texts, `,` makes a list, and any other gives something that is no path.
    fn operation(&mut self, i: usize, inside: bool, piped: Option<Vec<Value>>) -> (Vec<Value>, usize) {
        // `-not $x`, `!$x`
        let negated = self.word(i).is_some_and(|w| w.starts_with('-') && !w.contains(['/', '\\']) || w == "!");
        let (mut values, mut i) = self.expression(i + usize::from(negated));
        if negated {
            values = vec![unknown()];
        }
        if let Some(p) = piped {
            values.extend(p);
        }
        while !self.ends(i, inside) && !self.is(i, '|') {
            if self.is(i, ',') || self.kind(i) == Some(&Kind::Newline) {
                i += 1;
                while self.kind(i) == Some(&Kind::Newline) {
                    i += 1;
                }
                if self.ends(i, inside) {
                    break;
                }
                let (more, next) = self.expression(i);
                values.extend(more);
                i = next.max(i + 1);
                continue;
            }
            // `Key = ...`, `$thing.Property = ...`: a whole command may follow.
            if self.is(i, '=') {
                if self.depth >= MAX_DEPTH {
                    return (self.anything(), i + 1);
                }
                self.depth += 1;
                let (mut right, next) = self.command(i + 1, inside, None);
                self.depth -= 1;
                if self.manifest && self.word(i - 1).is_some_and(|k| names_files(&k)) {
                    right = as_paths(&right);
                }
                self.emit(&right);
                return (vec![unknown()], next.max(i + 1));
            }
            let plus = self.word(i).is_some_and(|w| w == "+");
            let operator = self.word(i).filter(|w| w.starts_with('-'));
            if plus || operator.is_some() {
                i = self.line(i + 1);
            }
            if self.ends(i, inside) {
                break;
            }
            let first = i;
            let (right, next) = self.expression(i);
            i = next.max(i + 1);
            if plus {
                values = self.plus(&values, &right);
                continue;
            }
            let Some(operator) = operator else {
                self.emit(&right);
                values = vec![unknown()];
                continue;
            };
            // A list binds tighter than an operator.
            let mut items = vec![right];
            while self.is(i, ',') && !self.ends(self.line(i + 1), inside) {
                let item = self.line(i + 1);
                let (more, next) = self.expression(item);
                items.push(more);
                i = next.max(item + 1);
            }
            values = match operator.as_str() {
                "-f" => self.format(&values, &items),
                "-join" => self.joined(&values, &items.concat()),
                o if o.ends_with("replace") => {
                    let all = replaced(&values, self.plain(first).and_then(pattern_text), self.plain_after(first));
                    self.limit(all)
                }
                // The others compare texts. They read no file.
                _ => vec![unknown()],
            };
        }
        (self.limit(values), i)
    }

    fn plus(&mut self, left: &[Value], right: &[Value]) -> Vec<Value> {
        // A path at the end of a longer text, such as a command line.
        let inside: Vec<Value> = right.iter().filter(|v| !matches!(v, Path(p) if p.literal)).cloned().collect();
        self.emit(&inside);
        if left.len() * right.len() > MAX_VALUES {
            return left.iter().map(|l| append(l, &unknown())).collect();
        }
        distinct(left.iter().flat_map(|l| right.iter().map(|r| append(l, r))).collect())
    }

    /// One value with what is glued to it: `.Property`, `.Method(...)`, `[0]`.
    fn expression(&mut self, mut i: usize) -> (Vec<Value>, usize) {
        let mut values = match self.kind(i).cloned() {
            Some(Kind::Str(parts) | Kind::Word(parts)) => {
                i += 1;
                self.text(&parts)
            }
            Some(Kind::Var(name)) => {
                i += 1;
                self.var(&name)
            }
            Some(Kind::Sym('(')) if self.depth >= MAX_DEPTH => return (self.anything(), self.close(i)),
            Some(Kind::Sym('(')) => {
                self.depth += 1;
                let (v, end) = self.pipeline(i + 1, true);
                self.depth -= 1;
                // A block in brackets, as in `(x | Where-Object { ... })`: the statements in it are read by themselves.
                if !self.is(end, ')') {
                    return (v, end);
                }
                i = end + 1;
                v
            }
            Some(Kind::Sym('[')) => {
                let end = self.close(i);
                let Some(method) = self.word(end).filter(|w| w.starts_with("::") && self.glued(end)) else {
                    // A cast, or an attribute.
                    return if self.ends(end, false) { (vec![unknown()], end) } else { self.expression(end) };
                };
                i = end + 1;
                let args = self.called(&mut i);
                let first = args.as_ref().and_then(|a| a.first().cloned()).unwrap_or_else(|| vec![unknown()]);
                match method.as_str() {
                    "::combine" | "::join" => args.unwrap_or_default().iter().skip(1).fold(first, |b, c| join(&b, c)),
                    "::getfullpath" => first,
                    "::format" => self.format(&first, args.as_deref().and_then(|a| a.get(1..)).unwrap_or_default()),
                    "::getdirectoryname" => up(&first),
                    "::gettemppath" | "::gettempfilename" | "::create" | "::newguid" | "::getrandomfilename" => vec![Outside],
                    _ => {
                        self.emit(&args.unwrap_or_default().concat());
                        vec![unknown()]
                    }
                }
            }
            _ => return (vec![unknown()], i + 1),
        };
        while self.glued(i) {
            if self.is(i, '[') {
                i = self.close(i);
                continue;
            }
            let Some(member) = self.word(i).filter(|w| w.starts_with('.') && !w.starts_with("..")) else { break };
            i += 1;
            let first = i + 1;
            let args = self.called(&mut i).unwrap_or_default();
            self.emit(&args.concat());
            for m in member.split('.').skip(1) {
                values = match m {
                    "fullname" | "path" | "providerpath" | "mycommand" | "definition" | "tostring" | "trim" | "scriptname" => values,
                    "parent" | "directory" | "directoryname" => up(&values),
                    "replace" => replaced(&values, self.plain(first).map(|t| t.replace('\\', "/")), self.plain_after(first)),
                    _ => vec![unknown()],
                };
            }
        }
        (values, i)
    }

    /// The arguments of a call whose bracket is glued to what came before `i`.
    fn called(&mut self, i: &mut usize) -> Option<Vec<Vec<Value>>> {
        if !self.is(*i, '(') || !self.glued(*i) {
            return None;
        }
        if self.depth >= MAX_DEPTH {
            *i = self.close(*i);
            return Some(vec![self.anything()]);
        }
        self.depth += 1;
        let (mut out, mut k) = (Vec::new(), *i + 1);
        while !self.is(k, ')') && k < self.tokens.len() {
            if matches!(self.kind(k), Some(Kind::Newline | Kind::Sym(','))) {
                k += 1;
                continue;
            }
            if self.ends(k, true) {
                break;
            }
            let (v, next) = self.argument(k);
            out.push(v);
            k = next.max(k + 1);
        }
        self.depth -= 1;
        *i = k + usize::from(self.is(k, ')'));
        Some(out)
    }

    /// An argument of a method: up to the comma.
    fn argument(&mut self, i: usize) -> (Vec<Value>, usize) {
        let (mut values, mut i) = self.expression(i);
        while !self.ends(i, true) && !self.is(i, ',') && self.kind(i) != Some(&Kind::Newline) {
            let plus = self.word(i).is_some_and(|w| w == "+");
            let (right, next) = self.expression(i + usize::from(plus));
            i = next.max(i + 1);
            values = if plus { self.plus(&values, &right) } else { vec![unknown()] };
        }
        (values, i)
    }
}

/// `left + right`, for texts. `right` is a literal, or else not known.
fn append(left: &Value, right: &Value) -> Value {
    let (Path(l), Path(r)) = (left, right) else { return Outside };
    if r.literal && r.rooted {
        return below(left, &r.parts);
    }
    let (mut out, text) = (l.clone(), if r.literal { r.parts.join("/") } else { GAP.to_string() });
    // A floating path without an end may end in anything.
    let last = out.parts.pop().unwrap_or_else(|| if l.literal { String::new() } else { GAP.to_string() });
    out.parts.extend(split(&format!("{last}{text}")));
    if out.parts.len() > MAX_PARTS {
        out.floats = true;
        out.parts.drain(..out.parts.len() - MAX_PARTS / 2);
    }
    Path(out)
}
