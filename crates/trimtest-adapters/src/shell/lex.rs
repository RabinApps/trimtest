//! A tolerant reader of shell scripts (sh, bash, zsh, ksh, bats): the commands of a script, with their words, the
//! variables and substitutions in them, and here-documents. It does not check syntax. What it cannot read to the end
//! (an unclosed quote) sets [`Script::broken`], and the caller must then assume that the script can use any file.
use std::collections::BTreeSet;

/// A piece of a word.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// Literal text, quoted or not. An unquoted glob is text too.
    Text(String),
    Var {
        name: String,
        /// The value is edited before use (`${x%/*}`, `${#x}`, `${!x}`).
        edited: bool,
        /// What stands after `:-`, `:=` or `:+`, or else the words of the edit.
        other: Option<Word>,
    },
    /// The output of commands: `$(..)`, `` `..` ``, `<(..)`, or a subshell.
    Run(Vec<Cmd>),
    /// Array elements: `(a b c)` after `name=`.
    List(Vec<Word>),
    /// Something only known at run time: arithmetic, an extended glob.
    Any,
}

pub type Word = Vec<Part>;

/// One simple command. Keywords (`if`, `do`, `{`) are left out; `for` and `case` stay as the first word.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cmd {
    /// Variables set here: `A=b`, `local a=b`, `for a in b c`.
    pub sets: Vec<(String, Word)>,
    pub words: Vec<Word>,
    /// Redirected input: `< file`, `<<< text` and here-documents.
    pub inputs: Vec<Word>,
    /// Its output goes to a file.
    pub writes: bool,
    /// A function (or `@test`) defined here, with what it does. The rest is empty then.
    pub body: Option<(String, Vec<Cmd>)>,
    /// A place where branches part or meet. The rest is empty then.
    pub flow: Option<Flow>,
}

/// Where the branches of `if`, `case` and loops start and end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Flow {
    Open,
    /// The same for the commands of a loop.
    Loop,
    /// The next branch; `last` after `else`, when one of the branches always runs.
    Next {
        last: bool,
    },
    Close,
}

#[derive(Debug, Default)]
pub struct Script {
    pub cmds: Vec<Cmd>,
    /// Functions defined anywhere in the script.
    pub funcs: BTreeSet<String>,
    /// The end came inside a quote or a bracket, so what was read may be wrong.
    pub broken: bool,
}

/// Nesting deeper than this is given up on.
const MAX_DEPTH: usize = 60;
const KEYWORDS: &[&str] = &["if", "then", "elif", "else", "fi", "while", "until", "do", "done", "{", "}", "!", "time", "esac", "coproc", "always"];
/// Commands that are expected to work, so that what follows after `&&` runs.
const SURE: &[&str] = &["cd", "pushd", "mkdir", "mktemp", "cp", "mv", "ln", "touch", "chmod", "echo", "printf", "export", "local", "set", "true", ":", "sleep", "pwd", "dirname"];
const DECLARE: &[&str] = &["export", "local", "declare", "typeset", "readonly", "integer"];

pub fn parse(src: &str) -> Script {
    at_depth(src, 0)
}

fn at_depth(src: &str, depth: usize) -> Script {
    let mut lx = Lexer { b: src.as_bytes(), i: 0, here: Vec::new(), funcs: BTreeSet::new(), broken: depth > MAX_DEPTH, depth };
    let cmds = if lx.broken { Vec::new() } else { lx.list(End::File) };
    Script { cmds, funcs: lx.funcs, broken: lx.broken }
}

/// The text of a word that is nothing but literal text.
pub fn literal(w: &Word) -> Option<String> {
    let mut out = String::new();
    for p in w {
        match p {
            Part::Text(t) => out.push_str(t),
            _ => return None,
        }
    }
    Some(out)
}

/// Does this command work whenever the script does? `[ -n "$CI" ]` may well not.
fn is_sure(c: &Cmd) -> bool {
    if c.body.is_some() || c.flow.is_some() {
        return false;
    }
    match c.words.first() {
        Some(w) => literal(w)
            .is_some_and(|t| SURE.contains(&t.as_str()) || t == "git" && c.words.get(1).and_then(literal).is_some_and(|s| matches!(s.as_str(), "init" | "clone" | "add" | "commit" | "config"))),
        None => c.sets.iter().all(|(_, w)| w.iter().all(|p| !matches!(p, Part::Run(r) if !r.iter().all(is_sure)))),
    }
}

/// What closes a list of commands.
#[derive(Clone, Copy, PartialEq)]
enum End {
    File,
    Paren,
    Brace,
}

struct Here {
    end: String,
    tabs: bool,
    quoted: bool,
    /// The words of the command it belongs to, as far as they were read.
    words: Vec<Word>,
    writes: bool,
}

struct Lexer<'a> {
    b: &'a [u8],
    i: usize,
    here: Vec<Here>,
    funcs: BTreeSet<String>,
    broken: bool,
    depth: usize,
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && !s.as_bytes()[0].is_ascii_digit() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// Word pieces under construction. Text is kept as bytes until it ends, so multibyte characters stay whole.
#[derive(Default)]
struct Build {
    parts: Word,
    text: Vec<u8>,
    /// Something was read, if only an empty string.
    some: bool,
}

impl Build {
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.parts.push(Part::Text(String::from_utf8_lossy(&std::mem::take(&mut self.text)).into_owned()));
        }
    }
    fn push(&mut self, p: Part) {
        self.flush();
        self.some = true;
        self.parts.push(p);
    }
    fn byte(&mut self, c: u8) {
        self.some = true;
        self.text.push(c);
    }
    fn done(mut self) -> Word {
        self.flush();
        self.parts
    }
}

/// Split `NAME=value`, `NAME+=value` or `NAME[i]=value` at the front of a word.
fn assignment(w: &Word) -> Option<(String, Word)> {
    let Some(Part::Text(first)) = w.first() else { return None };
    let end = first.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(first.len());
    let (name, rest) = first.split_at(end);
    if !is_name(name) {
        return None;
    }
    if let Some(v) = rest.strip_prefix('=').or_else(|| rest.strip_prefix("+=")) {
        let mut value: Word = if v.is_empty() { vec![] } else { vec![Part::Text(v.to_string())] };
        value.extend(w[1..].iter().cloned());
        return Some((name.to_string(), value));
    }
    if !rest.starts_with('[') {
        return None;
    }
    // The index may hold variables, so its end can be in a later piece.
    for (k, p) in w.iter().enumerate() {
        let Part::Text(t) = p else { continue };
        let t = if k == 0 { rest } else { t.as_str() };
        if let Some((at, len)) = t.find("]=").map(|a| (a, 2)).or_else(|| t.find("]+=").map(|a| (a, 3))) {
            let v = &t[at + len..];
            let mut value: Word = if v.is_empty() { vec![] } else { vec![Part::Text(v.to_string())] };
            value.extend(w[k + 1..].iter().cloned());
            return Some((name.to_string(), value));
        }
    }
    None
}

/// An array element without its key: `[key]=value`.
fn element(mut w: Word) -> Word {
    if !matches!(w.first(), Some(Part::Text(t)) if t.starts_with('[')) {
        return w;
    }
    for k in 0..w.len() {
        let Part::Text(t) = &w[k] else { continue };
        if let Some((_, v)) = t.split_once("]=") {
            let v = Part::Text(v.to_string());
            w.splice(..=k, [v]);
            break;
        }
    }
    w
}

impl Lexer<'_> {
    fn peek(&self, ahead: usize) -> u8 {
        self.b.get(self.i + ahead).copied().unwrap_or(0)
    }
    fn end(&self) -> bool {
        self.i >= self.b.len()
    }
    fn skip_comment(&mut self) {
        while !self.end() && self.b[self.i] != b'\n' {
            self.i += 1;
        }
    }

    /// Put a finished command into `out`, sorting out what it sets.
    fn finish(&mut self, cmd: &mut Cmd, out: &mut Vec<Cmd>) {
        let mut c = std::mem::take(cmd);
        let first = c.words.first().and_then(literal).unwrap_or_default();
        if DECLARE.contains(&first.as_str()) {
            let words = std::mem::take(&mut c.words);
            for w in words {
                match assignment(&w) {
                    Some(set) => c.sets.push(set),
                    None => c.words.push(w),
                }
            }
        } else if matches!(first.as_str(), "for" | "select") && c.words.len() > 1 {
            let name = literal(&c.words[1]).unwrap_or_default();
            let from = if c.words.get(2).and_then(literal).as_deref() == Some("in") { 3 } else { 2 };
            let list: Vec<Word> = c.words.iter().skip(from).cloned().collect();
            // Without a list the loop runs over the arguments of the script or function.
            let value = if from == 3 { vec![Part::List(list)] } else { vec![Part::Any] };
            c.sets.push((name, value));
        }
        if !c.sets.is_empty() || !c.words.is_empty() || !c.inputs.is_empty() {
            out.push(c);
        }
    }

    /// The commands up to the end, or up to the `)` that closes this list.
    fn list(&mut self, until: End) -> Vec<Cmd> {
        let paren = until == End::Paren;
        // Groups `{ .. }` open in this list, and the function whose body comes next.
        let (mut groups, mut named) = (0usize, None::<String>);
        let mut out = Vec::new();
        let mut cmd = Cmd::default();
        let mut cases = 0usize;
        // For each group, `if`, loop or `case` that is open: does the command run only if those before it, joined by
        // `&&` or `||`, went a certain way? That stands as a branch of its own in `out`.
        let mut maybe = vec![false];
        let flow = |f: Flow| Cmd { flow: Some(f), ..Cmd::default() };
        fn settle(maybe: &mut [bool], out: &mut Vec<Cmd>) {
            if maybe.last_mut().is_some_and(std::mem::take) {
                out.push(Cmd { flow: Some(Flow::Close), ..Cmd::default() });
            }
        }
        // `&&` at the end of a line goes on with the next one.
        let mut joined = false;
        // `((n > 0))` or `!`, which leave no command, came just before.
        let mut doubt = false;
        // How much was open when a `while` began whose `do` is still to come.
        let mut waits: Vec<usize> = Vec::new();
        loop {
            if self.end() {
                self.broken |= until != End::File;
                break;
            }
            // Inside `[[ .. ]]` the operators and brackets belong to the test.
            let test = cmd.words.first().is_some_and(|w| literal(w).as_deref() == Some("[[")) && cmd.words.last().is_none_or(|w| literal(w).as_deref() != Some("]]"));
            match self.b[self.i] {
                b'\n' => {
                    self.i += 1;
                    if cmd.words.len() == 2 && literal(&cmd.words[0]).as_deref() == Some("function") {
                        named = cmd.words.pop().and_then(|w| literal(&w));
                        self.funcs.extend(named.clone());
                        cmd = Cmd::default();
                    }
                    if !test {
                        joined &= cmd == Cmd::default();
                        self.finish(&mut cmd, &mut out);
                        if !joined {
                            doubt = false;
                            settle(&mut maybe, &mut out);
                        }
                    }
                    self.here_documents(&mut out);
                }
                b' ' | b'\t' | b'\r' => self.i += 1,
                b'\\' if self.peek(1) == b'\n' => self.i += 2,
                b'#' if self.i == 0 || !matches!(self.b[self.i - 1], b'(' | b'$') || self.peek(1) == b' ' => self.skip_comment(),
                b'|' | b'&' | b'(' | b')' | b'<' | b'>' | b';' if test => self.i += 1,
                b';' => {
                    self.finish(&mut cmd, &mut out);
                    settle(&mut maybe, &mut out);
                    (joined, doubt) = (false, false);
                    self.i += 1;
                    if cases > 0 && matches!(self.peek(0), b';' | b'&') {
                        while matches!(self.peek(0), b';' | b'&') {
                            self.i += 1;
                        }
                        out.push(Cmd { flow: Some(Flow::Next { last: false }), ..Cmd::default() });
                        self.case_pattern();
                    }
                }
                b'|' | b'&' if self.peek(1) == self.b[self.i] => {
                    let and = self.b[self.i] == b'&';
                    self.finish(&mut cmd, &mut out);
                    self.i += 2;
                    joined = true;
                    let open = maybe.last().copied().unwrap_or(false);
                    if !and {
                        // After `a && cd b || c` the folder is either.
                        settle(&mut maybe, &mut out);
                    }
                    if !and || !open && (doubt || !out.last().is_some_and(is_sure)) {
                        out.push(flow(Flow::Open));
                        maybe.pop();
                        maybe.push(true);
                    }
                    doubt = false;
                }
                b'|' => {
                    self.finish(&mut cmd, &mut out);
                    self.i += 1;
                }
                b'&' if self.peek(1) == b'>' => self.redirect(&mut cmd),
                b'&' => {
                    self.finish(&mut cmd, &mut out);
                    settle(&mut maybe, &mut out);
                    (joined, doubt) = (false, false);
                    self.i += 1;
                }
                b'<' | b'>' if !(self.peek(1) == b'(') => self.redirect(&mut cmd),
                b')' => {
                    self.i += 1;
                    if paren {
                        break;
                    }
                }
                b'(' => {
                    let before = out.len();
                    let found = self.open_paren(&mut cmd, &mut out);
                    doubt |= out.len() == before;
                    if let Some(f) = found {
                        named = Some(f);
                    } else if let (Some(f), Some(last)) = (named.take(), out.last_mut()) {
                        // `f() ( .. )`.
                        *last = Cmd { body: Some((f, vec![std::mem::take(last)])), ..Cmd::default() };
                    }
                }
                _ => {
                    let start = self.i;
                    let w = self.word(cmd.words.is_empty() || cmd.words.first().and_then(literal).is_some_and(|f| DECLARE.contains(&f.as_str())));
                    if self.i == start {
                        self.i += 1;
                        continue;
                    }
                    let text = literal(&w);
                    // `2>file`: the number belongs to the redirection.
                    if matches!(self.peek(0), b'<' | b'>') && text.as_deref().is_some_and(|t| !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit())) {
                        continue;
                    }
                    if cmd.words.is_empty() {
                        if let Some(set) = assignment(&w) {
                            cmd.sets.push(set);
                            continue;
                        }
                        let t = text.as_deref().unwrap_or("");
                        if t == "esac" {
                            cases = cases.saturating_sub(1);
                        }
                        if t == "{" {
                            match named.take() {
                                Some(f) => {
                                    let body = self.nested(End::Brace);
                                    out.push(Cmd { body: Some((f, body)), ..Cmd::default() });
                                }
                                None => {
                                    groups += 1;
                                    maybe.push(false);
                                }
                            }
                            continue;
                        }
                        if t == "}" {
                            if groups == 0 && until == End::Brace {
                                break;
                            }
                            settle(&mut maybe, &mut out);
                            if groups > 0 {
                                groups -= 1;
                                maybe.pop();
                            }
                        }
                        let part = match t {
                            "if" => Some(Flow::Open),
                            // The condition is run again with every round.
                            "while" | "until" => Some(Flow::Loop),
                            "do" if waits.last() == Some(&maybe.len()) => {
                                waits.pop();
                                settle(&mut maybe, &mut out);
                                None
                            }
                            "do" => Some(Flow::Loop),
                            "elif" | "else" => Some(Flow::Next { last: t == "else" }),
                            "fi" | "done" | "esac" => Some(Flow::Close),
                            _ => None,
                        };
                        if let Some(part) = part {
                            if !matches!(part, Flow::Open | Flow::Loop) {
                                settle(&mut maybe, &mut out);
                            }
                            out.push(flow(part));
                            match part {
                                Flow::Open | Flow::Loop => {
                                    maybe.push(false);
                                    if t != "if" && t != "do" {
                                        waits.push(maybe.len());
                                    }
                                }
                                Flow::Close if maybe.len() > 1 => {
                                    maybe.pop();
                                }
                                _ => {}
                            }
                        }
                        if KEYWORDS.contains(&t) {
                            doubt |= t == "!";
                            continue;
                        }
                    }
                    let first = cmd.words.first().and_then(literal).unwrap_or_default();
                    if text.as_deref() == Some("{") && (first == "@test" || first == "function" && cmd.words.len() == 2) {
                        let name = if first == "@test" { first } else { cmd.words.pop().and_then(|w| literal(&w)).unwrap_or_default() };
                        if name != "@test" {
                            self.funcs.insert(name.clone());
                        }
                        cmd = Cmd::default();
                        let body = self.nested(End::Brace);
                        out.push(Cmd { body: Some((name, body)), ..Cmd::default() });
                        continue;
                    }
                    // zsh: `f() { cmd }`, without a `;`.
                    if self.i == start + 1 && self.b[start] == b'}' && (groups > 0 || until == End::Brace) {
                        if groups == 0 {
                            break;
                        }
                        groups -= 1;
                        self.finish(&mut cmd, &mut out);
                        settle(&mut maybe, &mut out);
                        maybe.pop();
                        continue;
                    }
                    cmd.words.push(w);
                    if text.as_deref() == Some("in") && cmd.words.len() == 3 && literal(&cmd.words[0]).as_deref() == Some("case") {
                        self.finish(&mut cmd, &mut out);
                        cases += 1;
                        maybe.push(false);
                        out.push(Cmd { flow: Some(Flow::Open), ..Cmd::default() });
                        self.case_pattern();
                    }
                }
            }
        }
        self.finish(&mut cmd, &mut out);
        settle(&mut maybe, &mut out);
        out
    }

    /// `(` where a command or a word may start: a function definition, arithmetic, or a subshell.
    fn open_paren(&mut self, cmd: &mut Cmd, out: &mut Vec<Cmd>) -> Option<String> {
        let mut j = self.i + 1;
        while matches!(self.b.get(j), Some(b' ' | b'\t')) {
            j += 1;
        }
        if self.b.get(j) == Some(&b')') && !cmd.words.is_empty() {
            let name = cmd.words.last().and_then(literal).unwrap_or_default();
            self.funcs.insert(name.clone());
            *cmd = Cmd::default();
            self.i = j + 1;
            return Some(name);
        }
        if self.peek(1) == b'(' {
            if let Some(end) = self.arithmetic(self.i) {
                self.i = end;
                return None;
            }
        }
        self.finish(cmd, out);
        self.i += 1;
        let inner = self.nested(End::Paren);
        out.push(Cmd { words: vec![vec![Part::Run(inner)]], ..Cmd::default() });
        None
    }

    fn nested(&mut self, until: End) -> Vec<Cmd> {
        if self.depth >= MAX_DEPTH {
            self.broken = true;
            self.i = self.b.len();
            return Vec::new();
        }
        self.depth += 1;
        let inner = self.list(until);
        self.depth -= 1;
        inner
    }

    /// The position after `((..))` that opens at `from`, when it really closes with `))`.
    fn arithmetic(&self, from: usize) -> Option<usize> {
        let mut depth = 0;
        for j in from..self.b.len() {
            match self.b[j] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return (self.b[j - 1] == b')').then_some(j + 1);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Skip the pattern of a `case` branch, up to its `)`. Stops before `esac`.
    fn case_pattern(&mut self) {
        loop {
            match self.peek(0) {
                b' ' | b'\t' | b'\n' | b'\r' => self.i += 1,
                b'#' => self.skip_comment(),
                _ => break,
            }
            if self.end() {
                return;
            }
        }
        if self.b[self.i..].starts_with(b"esac") && !self.b.get(self.i + 4).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
            return;
        }
        if self.peek(0) == b'(' {
            self.i += 1;
        }
        let mut depth = 0;
        while !self.end() {
            match self.b[self.i] {
                b'\\' => self.i += 1,
                b'\'' => {
                    self.single();
                    continue;
                }
                b'"' => {
                    self.i += 1;
                    self.double(Some(b'"'), &mut Build::default());
                    continue;
                }
                b'(' => depth += 1,
                b')' if depth == 0 => {
                    self.i += 1;
                    return;
                }
                b')' => depth -= 1,
                _ => {}
            }
            self.i += 1;
        }
        self.broken = true;
    }

    fn redirect(&mut self, cmd: &mut Cmd) {
        let input = self.peek(0) == b'<';
        if self.b[self.i..].starts_with(b"<<") && self.peek(2) != b'<' {
            self.i += 2;
            let tabs = self.peek(0) == b'-';
            self.i += usize::from(tabs);
            while matches!(self.peek(0), b' ' | b'\t') {
                self.i += 1;
            }
            let start = self.i;
            let end = literal(&self.word(false)).unwrap_or_default();
            let quoted = self.b[start..self.i].iter().any(|c| matches!(c, b'\'' | b'"' | b'\\'));
            if !end.is_empty() {
                self.here.push(Here { end, tabs, quoted, words: cmd.words.clone(), writes: cmd.writes });
            }
            return;
        }
        while matches!(self.peek(0), b'<' | b'>' | b'&' | b'|') {
            self.i += 1;
            if self.peek(0) == b'(' {
                return;
            }
        }
        while matches!(self.peek(0), b' ' | b'\t') {
            self.i += 1;
        }
        let w = self.word(false);
        // What a command writes is not something it uses.
        if input && !w.is_empty() {
            cmd.inputs.push(w);
        } else if !input {
            cmd.writes |= !literal(&w).is_some_and(|t| t == "/dev/null" || t == "-" || t.bytes().all(|c| c.is_ascii_digit()));
        }
    }

    /// Read the bodies of the here-documents announced on the line that just ended.
    fn here_documents(&mut self, out: &mut Vec<Cmd>) {
        for h in std::mem::take(&mut self.here) {
            let start = self.i;
            let mut body_end = self.b.len();
            let mut closed = false;
            while !self.end() {
                let line = self.i;
                let stop = self.b[line..].iter().position(|c| *c == b'\n').map_or(self.b.len(), |n| line + n);
                self.i = (stop + 1).min(self.b.len());
                let mut text = &self.b[line..stop];
                while h.tabs && text.first() == Some(&b'\t') {
                    text = &text[1..];
                }
                if text == h.end.as_bytes() {
                    body_end = line;
                    closed = true;
                    break;
                }
            }
            self.broken |= !closed;
            let body = &self.b[start..body_end];
            let word = if h.quoted {
                vec![Part::Text(String::from_utf8_lossy(body).into_owned())]
            } else {
                let mut inner = Lexer { b: body, i: 0, here: Vec::new(), funcs: BTreeSet::new(), broken: false, depth: self.depth + 1 };
                let mut build = Build::default();
                inner.double(None, &mut build);
                self.broken |= inner.broken;
                build.done()
            };
            out.push(Cmd { words: h.words, inputs: vec![word], writes: h.writes, ..Cmd::default() });
        }
    }

    /// One word. `assign`: an array may follow `name=` here.
    fn word(&mut self, assign: bool) -> Word {
        let mut w = Build::default();
        while !self.end() {
            let c = self.b[self.i];
            match c {
                b' ' | b'\t' | b'\n' | b'\r' | b';' | b'|' | b'&' | b')' => break,
                b'<' | b'>' if self.peek(1) == b'(' && !w.some => {
                    self.i += 2;
                    let inner = self.nested(End::Paren);
                    w.push(Part::Run(inner));
                }
                b'<' | b'>' => break,
                b'(' => {
                    if assign && w.parts.is_empty() && w.text.ends_with(b"=") {
                        self.i += 1;
                        let list = self.array();
                        w.push(Part::List(list));
                        continue;
                    }
                    // `name()`; anything else that follows a word directly is an extended glob.
                    let after = self.b[self.i + 1..].iter().find(|c| !matches!(c, b' ' | b'\t'));
                    if !w.some || after == Some(&b')') {
                        break;
                    }
                    let mut depth = 0;
                    while !self.end() {
                        match self.b[self.i] {
                            b'(' => depth += 1,
                            b')' => depth -= 1,
                            _ => {}
                        }
                        self.i += 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    self.broken |= depth != 0;
                    w.push(Part::Any);
                }
                b'\\' => {
                    if self.peek(1) == b'\n' {
                        self.i += 2;
                        continue;
                    }
                    if self.i + 1 < self.b.len() {
                        w.byte(self.b[self.i + 1]);
                    }
                    self.i += 2;
                }
                b'\'' => {
                    let t = self.single();
                    w.some = true;
                    w.text.extend(t);
                }
                b'"' => {
                    self.i += 1;
                    w.some = true;
                    self.double(Some(b'"'), &mut w);
                }
                b'$' => self.dollar(&mut w, false),
                b'`' => self.backtick(&mut w),
                _ => {
                    w.byte(c);
                    self.i += 1;
                }
            }
        }
        self.i = self.i.min(self.b.len());
        w.done()
    }

    /// The elements of an array, up to its `)`.
    fn array(&mut self) -> Vec<Word> {
        let mut out = Vec::new();
        while !self.end() {
            match self.b[self.i] {
                b')' => {
                    self.i += 1;
                    return out;
                }
                b' ' | b'\t' | b'\n' | b'\r' => self.i += 1,
                b'#' => self.skip_comment(),
                _ => {
                    let start = self.i;
                    let w = self.word(false);
                    if self.i == start {
                        self.i += 1;
                    } else {
                        out.push(element(w));
                    }
                }
            }
        }
        self.broken = true;
        out
    }

    /// The text of `'..'`; the position is on the opening quote.
    fn single(&mut self) -> Vec<u8> {
        let start = self.i + 1;
        match self.b.get(start..).and_then(|r| r.iter().position(|c| *c == b'\'')) {
            Some(n) => {
                self.i = start + n + 1;
                self.b[start..start + n].to_vec()
            }
            None => {
                self.broken = true;
                self.i = self.b.len();
                self.b.get(start..).unwrap_or_default().to_vec()
            }
        }
    }

    /// Text in which only `$`, `` ` `` and `\` are special, up to `close` or to the end.
    fn double(&mut self, close: Option<u8>, w: &mut Build) {
        while !self.end() {
            let c = self.b[self.i];
            if Some(c) == close {
                self.i += 1;
                return;
            }
            match c {
                b'\\' if matches!(self.peek(1), b'$' | b'`' | b'"' | b'\\') => {
                    w.byte(self.peek(1));
                    self.i += 2;
                }
                b'\\' if self.peek(1) == b'\n' => self.i += 2,
                b'$' => self.dollar(w, true),
                b'`' => self.backtick(w),
                _ => {
                    w.byte(c);
                    self.i += 1;
                }
            }
        }
        self.broken |= close.is_some();
    }

    fn backtick(&mut self, w: &mut Build) {
        let mut inner = Vec::new();
        self.i += 1;
        while !self.end() && self.b[self.i] != b'`' {
            if self.b[self.i] == b'\\' && matches!(self.peek(1), b'`' | b'\\' | b'$') {
                self.i += 1;
            }
            inner.extend(self.b.get(self.i));
            self.i += 1;
        }
        self.broken |= self.end();
        self.i = (self.i + 1).min(self.b.len());
        let s = at_depth(&String::from_utf8_lossy(&inner), self.depth + 1);
        self.broken |= s.broken;
        w.push(Part::Run(s.cmds));
    }

    fn dollar(&mut self, w: &mut Build, quoted: bool) {
        match self.peek(1) {
            b'(' => {
                if self.peek(2) == b'(' {
                    if let Some(end) = self.arithmetic(self.i + 1) {
                        self.i = end;
                        w.push(Part::Any);
                        return;
                    }
                }
                self.i += 2;
                let inner = self.nested(End::Paren);
                w.push(Part::Run(inner));
            }
            b'{' => self.braced(w),
            b'\'' if !quoted => {
                self.i += 2;
                while !self.end() && self.b[self.i] != b'\'' {
                    if self.b[self.i] == b'\\' {
                        self.i += 1;
                    }
                    if let Some(c) = self.b.get(self.i) {
                        w.byte(*c);
                    }
                    self.i += 1;
                }
                self.broken |= self.end();
                self.i = (self.i + 1).min(self.b.len());
            }
            b'"' if !quoted => self.i += 1,
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = self.i + 1;
                let mut j = start;
                while self.b.get(j).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
                    j += 1;
                }
                self.i = j;
                w.push(Part::Var { name: String::from_utf8_lossy(&self.b[start..j]).into_owned(), edited: false, other: None });
            }
            c if c.is_ascii_digit() || b"@*#?$!-".contains(&c) && c != 0 => {
                self.i += 2;
                w.push(Part::Var { name: (c as char).to_string(), edited: false, other: None });
            }
            _ => {
                w.byte(b'$');
                self.i += 1;
            }
        }
    }

    /// `${..}`.
    fn braced(&mut self, w: &mut Build) {
        let start = self.i + 2;
        let Some(end) = self.brace_end(start) else {
            self.broken = true;
            self.i = self.b.len();
            return;
        };
        let inner = &self.b[start..end];
        self.i = end + 1;
        let n = match inner.first() {
            Some(c) if c.is_ascii_alphabetic() || *c == b'_' => inner.iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count(),
            Some(c) if c.is_ascii_digit() => inner.iter().take_while(|c| c.is_ascii_digit()).count(),
            Some(b'@' | b'*') => 1,
            _ => 0,
        };
        let name = String::from_utf8_lossy(&inner[..n]).into_owned();
        let mut rest = &inner[n..];
        // `${a[@]}`, `${BASH_SOURCE[0]}`: any element.
        if rest.first() == Some(&b'[') {
            if let Some(close) = rest.iter().position(|c| *c == b']') {
                rest = &rest[close + 1..];
            }
        }
        let default = rest.strip_prefix(b":").unwrap_or(rest);
        let (edited, text) = match default.first() {
            None if rest.is_empty() => (n == 0, &rest[..0]),
            Some(b'-' | b'=' | b'+') => (false, &default[1..]),
            Some(b'?') => (false, &rest[..0]),
            _ => (true, rest),
        };
        let other = (!text.is_empty()).then(|| {
            let mut lx = Lexer { b: text, i: 0, here: Vec::new(), funcs: BTreeSet::new(), broken: self.depth > MAX_DEPTH, depth: self.depth + 1 };
            let mut build = Build::default();
            if !lx.broken {
                lx.double(None, &mut build);
            }
            self.broken |= lx.broken;
            // Quotes inside the braces are only marks.
            build.done().into_iter().map(|p| if let Part::Text(t) = p { Part::Text(t.replace(['"', '\''], "")) } else { p }).collect()
        });
        w.push(Part::Var { name, edited, other });
    }

    /// Where the `}` is that closes the brace opened just before `from`.
    fn brace_end(&self, from: usize) -> Option<usize> {
        let (mut j, mut depth, mut double) = (from, 0usize, false);
        while j < self.b.len() {
            match self.b[j] {
                b'\\' => j += 1,
                b'\'' if !double => {
                    // An apostrophe that never closes before the brace is text: `"${x:-don't}"`.
                    if let Some(n) = self.b[j + 1..].iter().take_while(|c| **c != b'\n').position(|c| *c == b'\'') {
                        j += n + 1;
                    }
                }
                b'"' => double = !double,
                b'{' if j > 0 && self.b[j - 1] == b'$' => depth += 1,
                b'}' if depth == 0 => return Some(j),
                b'}' => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Commands as text, with `$name` for a variable, `$()` for a substitution and `?` for the rest.
    fn show(cmds: &[Cmd]) -> Vec<String> {
        fn word(w: &Word) -> String {
            w.iter()
                .map(|p| match p {
                    Part::Text(t) => t.clone(),
                    Part::Var { name, edited, .. } => format!("${name}{}", if *edited { "~" } else { "" }),
                    Part::Run(c) => format!("$({})", show(c).join("; ")),
                    Part::List(l) => format!("({})", l.iter().map(word).collect::<Vec<_>>().join(" ")),
                    Part::Any => "?".into(),
                })
                .collect()
        }
        cmds.iter()
            .filter(|c| c.flow.is_none())
            .map(|c| {
                let mut v: Vec<String> = c.sets.iter().map(|(n, w)| format!("{n}={}", word(w))).collect();
                v.extend(c.words.iter().map(word));
                v.extend(c.inputs.iter().map(|w| format!("<{}", word(w))));
                v.extend(c.body.iter().map(|(n, b)| format!("{n}: {}", show(b).join("; "))));
                v.join(" ")
            })
            .collect()
    }

    fn cmds(src: &str) -> Vec<String> {
        let s = parse(src);
        assert!(!s.broken, "{src}");
        show(&s.cmds)
    }

    #[test]
    fn commands_words_and_comments() {
        assert_eq!(cmds("a 'b c' \"d $e\" # x\nf|g&&h; i # j"), ["a b c d $e", "f", "g", "h", "i"]);
        assert_eq!(cmds("if a; then b; else c; fi\nwhile ! d; do e; done"), ["a", "b", "c", "d", "e"]);
        assert_eq!(cmds("a \\\n  b\necho a#b"), ["a b", "echo a#b"]);
    }

    #[test]
    fn assignments_arrays_and_loops() {
        assert_eq!(cmds("A=1 B=\"$C/x\" cmd y"), ["A=1 B=$C/x cmd y"]);
        assert_eq!(cmds("local a=\"b\" c\nx+=(one \"two $t\" # note\n three)"), ["a=b local c", "x=(one two $t three)"]);
        assert_eq!(cmds("for f in a.sh \"$d\"/*.sh; do run \"$f\"; done"), ["f=(a.sh $d/*.sh) for f in a.sh $d/*.sh", "run $f"]);
        assert_eq!(cmds("m[$i]=x/y"), ["m=x/y"]);
    }

    #[test]
    fn substitutions_nest() {
        assert_eq!(cmds("D=\"$(cd \"$(dirname \"$0\")/..\" && pwd)\""), ["D=$(cd $(dirname $0)/..; pwd)"]);
        assert_eq!(cmds("x=`echo \\`a\\``"), ["x=$(echo $(a))"]);
        assert_eq!(cmds("diff <(a b) c"), ["diff $(a b) c"]);
        assert_eq!(cmds("a $((1 + (2))) ${#x} ${y%/*} ${z:-k/v}"), ["a ? $~ $y~ $z"]);
        assert_eq!(cmds("(cd x; y)\n(( i++ ))\nz"), ["$(cd x; y)", "z"]);
    }

    #[test]
    fn case_patterns_are_not_commands() {
        let src = "case \"$1\" in\n  -h|--help) usage ;;\n  *.tar.gz) untar \"$1\" ;;\n  (x) y;;\n  *) case $2 in a) b;; esac ;;\nesac\nafter";
        assert_eq!(cmds(src), ["case $1 in", "usage", "untar $1", "y", "case $2 in", "b", "after"]);
        assert_eq!(cmds("x=$(case a in b) c;; esac)\nd"), ["x=$(case a in; c)", "d"]);
    }

    #[test]
    fn functions_bats_and_conditions() {
        let s = parse("setup() {\n  a\n}\nfunction f { b; }\nfunction g() { c; { cc; }; }\nfunction h\n{\n  hh\n}\n@test \"it's (ok)\" {\n  run d\n}\n[[ $x =~ ^(a|b)$ && -f y ]] && e");
        assert!(!s.broken);
        assert_eq!(s.funcs.iter().collect::<Vec<_>>(), ["f", "g", "h", "setup"]);
        assert_eq!(show(&s.cmds), ["setup: a", "f: b", "g: c; cc", "h: hh", "@test: run d", "[[ $x =~ ^?$ -f y ]]", "e"]);
    }

    #[test]
    fn here_documents_and_redirections() {
        let src = "cat > out <<EOF | wc\nread $x/y.sh\nEOF\npython3 - <<'PY'\nopen(\"a\")\nPY\ngrep z < in.txt 2>/dev/null\nread l <<< \"$v\"\n\tcat <<-E\n\tq\n\tE\nend";
        assert_eq!(cmds(src), ["cat", "wc", "cat <read $x/y.sh\n", "python3 -", "python3 - <open(\"a\")\n", "grep z <in.txt", "read l <$v", "cat", "cat <\tq\n", "end"]);
    }

    #[test]
    fn what_never_closes_is_reported() {
        for src in ["f() { a", "echo 'a", "echo \"a", "x=$(a", "a ${b", "cat <<E\nx", "x=(a", "x=`a"] {
            assert!(parse(src).broken, "{src}");
        }
        // Nothing here may panic or run forever.
        for src in ["$", "\\", "${", "$(", "((", "<<", "<<<", "case x in", "case x in a", "é$é'é'", ")", "a(b", "function", "$'a\\", "`", "[[ (", "&>", "<("] {
            let _ = parse(src);
        }
        let _ = parse(&"$(".repeat(5000));
        let _ = parse(&"`".repeat(5001));
        let _ = parse(&"${a:-".repeat(3000));
    }
}
