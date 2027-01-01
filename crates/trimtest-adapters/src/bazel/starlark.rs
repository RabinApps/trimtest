//! Just enough Starlark to read BUILD and `.bzl` files without running them: which functions are called at the top level,
//! with which strings, and which functions a macro uses.
use std::collections::{BTreeMap, BTreeSet};

/// Brackets nested deeper than this are no BUILD file.
const MAX_DEPTH: usize = 200;
/// How many calls the comprehensions of one file may be written out to.
const MAX_ROUNDS: usize = 50_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Str(String),
    /// Punctuation, and numbers as `0`.
    Punct(char),
}

/// The tokens of each top-level statement. A statement starts at the left margin outside every bracket, so a `def` holds its body.
pub fn statements(src: &str) -> Vec<Vec<Tok>> {
    let c: Vec<char> = src.chars().collect();
    let mut out: Vec<Vec<Tok>> = Vec::new();
    let (mut i, mut depth, mut line_start) = (0, 0usize, true);
    while i < c.len() {
        let ch = c[i];
        let fresh = std::mem::replace(&mut line_start, false) && depth == 0;
        match ch {
            '\n' => {
                line_start = true;
                i += 1;
                continue;
            }
            '#' => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '\\' if c.get(i + 1) == Some(&'\n') => {
                i += 2;
                continue;
            }
            _ if ch.is_whitespace() => {
                i += 1;
                continue;
            }
            _ => {}
        }
        if depth > MAX_DEPTH {
            break;
        }
        if fresh || out.is_empty() {
            out.push(Vec::new());
        }
        let prefix = c[i..].iter().take_while(|x| matches!(x, 'r' | 'b' | 'R' | 'B')).count();
        let tok = if prefix <= 2 && matches!(c.get(i + prefix), Some('"' | '\'')) {
            let (text, end) = string(&c, i + prefix, prefix > 0);
            i = end;
            Tok::Str(text)
        } else if ch.is_alphabetic() || ch == '_' {
            let start = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            Tok::Ident(c[start..i].iter().collect())
        } else if ch.is_ascii_digit() {
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '.') {
                i += 1;
            }
            Tok::Punct('0')
        } else {
            match ch {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            i += 1;
            Tok::Punct(ch)
        };
        out.last_mut().expect("pushed above").push(tok);
    }
    out
}

/// The string literal whose opening quote is at `at`, and where it ends.
fn string(c: &[char], at: usize, raw: bool) -> (String, usize) {
    let quote = c[at];
    let triple = c.get(at + 1) == Some(&quote) && c.get(at + 2) == Some(&quote);
    let width = if triple { 3 } else { 1 };
    let mut i = at + width;
    let mut text = String::new();
    while i < c.len() {
        if c[i] == '\\' && i + 1 < c.len() {
            if raw || !matches!(c[i + 1], '"' | '\'' | '\\') {
                text.push('\\');
            }
            text.push(c[i + 1]);
            i += 2;
        } else if c[i] == quote && (!triple || (c.get(i + 1) == Some(&quote) && c.get(i + 2) == Some(&quote))) {
            return (text, i + width);
        } else if c[i] == '\n' && !triple {
            return (text, i);
        } else {
            text.push(c[i]);
            i += 1;
        }
    }
    (text, i)
}

/// Everything an expression may evaluate to that matters here. All branches of a `select` count.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Value {
    /// Strings. One that is put together at run time has `*` for what is not known: `"%s_test.cc" % name`.
    pub strings: BTreeSet<String>,
    /// `glob` calls: what they include and exclude.
    pub globs: Vec<(Vec<String>, Vec<String>)>,
    /// Names it mentions: variables and functions.
    pub names: BTreeSet<String>,
}

impl Value {
    pub fn add(&mut self, other: &Value) {
        self.strings.extend(other.strings.iter().cloned());
        self.globs.extend(other.globs.iter().filter(|g| !self.globs.contains(g)).cloned().collect::<Vec<_>>());
        self.names.extend(other.names.iter().cloned());
    }

    pub fn read(toks: &[Tok]) -> Value {
        let mut v = Value::default();
        let mut i = 0;
        while i < toks.len() {
            match &toks[i] {
                Tok::Ident(n) if n == "glob" && toks.get(i + 1) == Some(&Tok::Punct('(')) => {
                    let end = closing(toks, i + 1);
                    let (mut include, mut exclude) = (Value::default(), Value::default());
                    for (at, (key, arg)) in arguments(&toks[i + 2..end]).into_iter().enumerate() {
                        match key.as_deref() {
                            Some("exclude") => exclude.add(&Value::read(arg)),
                            None if at == 1 => exclude.add(&Value::read(arg)),
                            None | Some("include") => include.add(&Value::read(arg)),
                            _ => {}
                        }
                    }
                    v.names.extend(include.names.iter().chain(&exclude.names).cloned());
                    // An exclude put together at run time may leave out less than it seems to.
                    let known = exclude.strings.iter().filter(|_| exclude.names.is_empty());
                    v.globs.push((include.strings.iter().cloned().collect(), known.cloned().collect()));
                    i = end + 1;
                }
                Tok::Ident(n) => {
                    // `key = value` inside a call names an argument, not a variable.
                    let is_key = toks.get(i + 1) == Some(&Tok::Punct('=')) && toks.get(i + 2) != Some(&Tok::Punct('='));
                    if !is_key {
                        v.names.insert(n.clone());
                    }
                    i += 1;
                }
                Tok::Str(s) => {
                    let (mut text, start) = (s.clone(), i);
                    while let Some(Tok::Str(more)) = toks.get(i + 1) {
                        text.push_str(more);
                        i += 1;
                    }
                    i += 1;
                    i = fill(toks, i, &mut text);
                    let formatted = toks.get(i) == Some(&Tok::Punct('%')) || (toks.get(i) == Some(&Tok::Punct('.')) && toks.get(i + 1) == Some(&Tok::Ident("format".into())));
                    if formatted {
                        text = pattern(&text);
                    }
                    if toks.get(i) == Some(&Tok::Punct('+')) && !matches!(toks.get(i + 1), Some(Tok::Punct('['))) {
                        text.push('*');
                    }
                    if start > 0 && toks[start - 1] == Tok::Punct('+') && !(start > 1 && toks[start - 2] == Tok::Punct(']')) {
                        text.insert(0, '*');
                    }
                    v.strings.insert(text);
                }
                Tok::Punct(_) => i += 1,
            }
        }
        v
    }
}

/// Put strings that follow into `text`: `"%s_test" % "a"`, `"{}_test".format("a")`, `"a" + "_test"`. Returns where to go on.
fn fill(toks: &[Tok], mut i: usize, text: &mut String) -> usize {
    loop {
        let (open, marks) = match toks.get(i..).unwrap_or_default() {
            [Tok::Punct('+'), Tok::Str(more), ..] => {
                text.push_str(more);
                i += 2;
                continue;
            }
            [Tok::Punct('%'), Tok::Str(one), ..] if text.matches("%s").count() == 1 => {
                *text = text.replacen("%s", one, 1);
                i += 2;
                continue;
            }
            [Tok::Punct('%'), Tok::Punct('('), ..] => (i + 1, "%s"),
            [Tok::Punct('.'), Tok::Ident(f), Tok::Punct('('), ..] if f == "format" => (i + 2, "{}"),
            _ => return i,
        };
        let end = closing(toks, open);
        let inner = toks.get(open + 1..end).unwrap_or_default();
        let given: Option<Vec<&String>> = inner.split(|t| *t == Tok::Punct(',')).filter(|a| !a.is_empty()).map(|a| if let [Tok::Str(s)] = a { Some(s) } else { None }).collect();
        match given {
            Some(given) if given.len() == text.matches(marks).count() => {
                for g in given {
                    *text = text.replacen(marks, g, 1);
                }
                i = end + 1;
            }
            _ => return i,
        }
    }
}

/// The values that `for a, b in [("x", "y"), ...]` gives its variables, when all of them are written out.
fn rounds(clause: &[Tok], lists: &BTreeMap<String, Vec<Tok>>) -> Option<Vec<BTreeMap<String, String>>> {
    let at = clause.iter().position(|t| *t == Tok::Ident("in".into()))?;
    let names: Vec<&String> = clause[1..at].iter().filter_map(|t| if let Tok::Ident(n) = t { Some(n) } else { None }).collect();
    let list = match &clause[at + 1..] {
        [Tok::Ident(name)] => lists.get(name)?,
        written => written,
    };
    if list.first() != Some(&Tok::Punct('[')) || closing(list, 0) + 1 != list.len() {
        return None;
    }
    let item = |(_, toks): (Option<String>, &[Tok])| -> Option<BTreeMap<String, String>> {
        let toks = match toks {
            [Tok::Punct('('), inner @ .., Tok::Punct(')')] => inner,
            other => other,
        };
        let values: Option<Vec<String>> = arguments(toks).into_iter().map(|(_, a)| if let [Tok::Str(s)] = a { Some(s.clone()) } else { None }).collect();
        let values = values.filter(|v| v.len() == names.len())?;
        Some(names.iter().map(|n| n.to_string()).zip(values).collect())
    };
    arguments(&list[1..list.len() - 1]).into_iter().map(item).collect()
}

/// `"%s_test"` and `"{}_test"` as `*_test`.
fn pattern(text: &str) -> String {
    let mut out = String::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '%' => {
                if it.next() == Some('%') {
                    out.push('%');
                } else {
                    out.push('*');
                }
            }
            '{' if it.peek() != Some(&'{') => {
                for x in it.by_ref() {
                    if x == '}' {
                        break;
                    }
                }
                out.push('*');
            }
            _ => out.push(c),
        }
    }
    out
}

/// The index of the bracket that closes the one at `open`, or the end.
fn closing(toks: &[Tok], open: usize) -> usize {
    let mut depth = 0usize;
    for (i, t) in toks.iter().enumerate().skip(open) {
        match t {
            Tok::Punct('(' | '[' | '{') => depth += 1,
            Tok::Punct(')' | ']' | '}') => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    toks.len()
}

/// Call arguments: the name of a keyword argument, and its tokens.
fn arguments(toks: &[Tok]) -> Vec<(Option<String>, &[Tok])> {
    let mut out = Vec::new();
    let (mut start, mut depth) = (0, 0usize);
    for i in 0..=toks.len() {
        match toks.get(i) {
            Some(Tok::Punct('(' | '[' | '{')) => depth += 1,
            Some(Tok::Punct(')' | ']' | '}')) => depth = depth.saturating_sub(1),
            _ => {}
        }
        let ends = i == toks.len() || (depth == 0 && toks[i] == Tok::Punct(','));
        if !ends {
            continue;
        }
        match &toks[start..i] {
            [] => {}
            [Tok::Ident(k), Tok::Punct('='), rest @ ..] if rest.first() != Some(&Tok::Punct('=')) => out.push((Some(k.clone()), rest)),
            arg => out.push((None, arg)),
        }
        start = i + 1;
    }
    out
}

/// A call at the top level of a BUILD file, or inside a comprehension there.
#[derive(Clone, Debug)]
pub struct Call {
    pub function: String,
    pub args: Vec<(Option<String>, Value)>,
    /// What surrounds the call: the lists that a comprehension goes through.
    pub around: Value,
}

impl Call {
    pub fn arg(&self, key: &str) -> Option<&Value> {
        self.args.iter().find(|(k, _)| k.as_deref() == Some(key)).map(|(_, v)| v)
    }
    /// The name of the target, when it is written out.
    pub fn name(&self) -> Option<&str> {
        let v = self.arg("name").or_else(|| self.args.first().filter(|(k, _)| k.is_none()).map(|(_, v)| v))?;
        let mut strings = v.strings.iter();
        let first = strings.next().filter(|s| !s.contains('*') && !s.is_empty())?;
        (strings.next().is_none() && v.names.is_empty()).then_some(first)
    }
}

/// A call that gives a directory a name, wherever it stands: `local_repository(name = "x", path = "libs/x")`.
#[derive(Clone, Debug, PartialEq)]
pub struct Located {
    pub function: String,
    pub name: String,
    pub path: String,
}

/// What a BUILD or `.bzl` file says.
#[derive(Clone, Debug, Default)]
pub struct File {
    pub calls: Vec<Call>,
    pub located: Vec<Located>,
    /// `load`ed names: what each is called in the file it comes from, and that file's label.
    pub loads: BTreeMap<String, (String, String)>,
    /// Labels of every file that is loaded, also by `use_extension`.
    pub loaded: BTreeSet<String>,
    /// Variables and functions: everything mentioned in them.
    pub defined: BTreeMap<String, Value>,
    /// Variables whose value is a list, as it is written.
    lists: BTreeMap<String, Vec<Tok>>,
    /// Variables with more than one value.
    changed: BTreeSet<String>,
    /// Rounds of comprehensions written out so far.
    rounds: usize,
}

pub fn read(src: &str) -> File {
    let mut f = File::default();
    for st in statements(src) {
        f.located.extend(located(&st));
        match st.as_slice() {
            [Tok::Ident(d), Tok::Ident(name), body @ ..] if d == "def" => f.defined.entry(name.clone()).or_default().add(&Value::read(body)),
            [Tok::Ident(name), Tok::Punct('='), rest @ ..] if rest.first() != Some(&Tok::Punct('=')) => {
                let known = f.defined.len();
                f.defined.entry(name.clone()).or_default().add(&Value::read(rest));
                // Given a value twice, which one a comprehension sees depends on where it stands.
                if f.changed.contains(name) || f.defined.len() == known || rest.first() != Some(&Tok::Punct('[')) {
                    f.lists.remove(name);
                    f.changed.insert(name.clone());
                } else {
                    f.lists.insert(name.clone(), rest.to_vec());
                }
                calls(rest, &Value::default(), &mut f);
            }
            [Tok::Ident(name), Tok::Punct('+'), Tok::Punct('='), rest @ ..] => {
                f.change(name, rest);
            }
            // `LIST.append("a")`, `DICT["a"] = "b"`
            [Tok::Ident(name), Tok::Punct('.'), Tok::Ident(how), rest @ ..] if matches!(how.as_str(), "append" | "extend" | "insert" | "update" | "setdefault") => f.change(name, rest),
            [Tok::Ident(name), Tok::Punct('['), rest @ ..] => f.change(name, rest),
            // `A, B = "a", "b"`
            [Tok::Ident(_), Tok::Punct(','), ..] => {
                let at = st.iter().position(|t| *t == Tok::Punct('=')).unwrap_or(st.len());
                let value = Value::read(&st[at..]);
                for n in &st[..at] {
                    if let Tok::Ident(n) = n {
                        f.defined.entry(n.clone()).or_default().add(&value);
                    }
                }
            }
            rest => calls(rest, &Value::default(), &mut f),
        }
    }
    f
}

impl File {
    fn change(&mut self, name: &str, more: &[Tok]) {
        self.lists.remove(name);
        self.changed.insert(name.to_string());
        self.defined.entry(name.to_string()).or_default().add(&Value::read(more));
    }
}

fn located(toks: &[Tok]) -> Vec<Located> {
    let mut out = Vec::new();
    // The functions whose brackets are open, each with what it was given so far.
    let mut open: Vec<Located> = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        match t {
            Tok::Punct('(' | '[' | '{') => {
                let function = if let Some(Tok::Ident(n)) = i.checked_sub(1).map(|p| &toks[p]) { n.clone() } else { String::new() };
                open.push(Located { function, name: String::new(), path: String::new() });
            }
            Tok::Punct(')' | ']' | '}') => out.extend(open.pop().filter(|l| !l.name.is_empty() && !l.path.is_empty())),
            Tok::Ident(key) => {
                if let (Some([Tok::Punct('='), Tok::Str(s)]), Some(l)) = (toks.get(i + 1..i + 3), open.last_mut()) {
                    match key.as_str() {
                        "name" | "module_name" => l.name = s.clone(),
                        "path" => l.path = s.clone(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn calls(toks: &[Tok], around: &Value, f: &mut File) {
    let mut i = 0;
    while i < toks.len() {
        match (&toks[i], toks.get(i + 1)) {
            (Tok::Ident(name), Some(Tok::Punct('('))) => {
                let end = closing(toks, i + 1);
                let args = arguments(&toks[i + 2..end.max(i + 2)]);
                if name == "load" || name == "use_extension" || name == "use_repo_rule" {
                    load(&args, name == "load", f);
                } else {
                    let args = args.into_iter().map(|(k, a)| (k, Value::read(a))).collect();
                    f.calls.push(Call { function: name.clone(), args, around: around.clone() });
                }
                i = end + 1;
            }
            (Tok::Punct('['), _) => {
                let end = closing(toks, i);
                let inner = &toks[i + 1..end.max(i + 1)];
                let mut around = around.clone();
                let mut depth = 0usize;
                let split = inner.iter().position(|t| {
                    match t {
                        Tok::Punct('(' | '[' | '{') => depth += 1,
                        Tok::Punct(')' | ']' | '}') => depth = depth.saturating_sub(1),
                        _ => {}
                    }
                    depth == 0 && *t == Tok::Ident("for".into())
                });
                let rounds = split.filter(|_| f.rounds < MAX_ROUNDS).and_then(|at| rounds(&inner[at..], &f.lists));
                if let Some(rounds) = rounds {
                    f.rounds += rounds.len();
                    let body = &inner[..split.unwrap_or(0)];
                    for values in rounds {
                        // `key = value` names an argument, so only what is no key is replaced.
                        let is_key = |i: usize| body.get(i + 1) == Some(&Tok::Punct('=')) && body.get(i + 2) != Some(&Tok::Punct('='));
                        let put = |(i, t): (usize, &Tok)| match t {
                            Tok::Ident(n) if !is_key(i) => values.get(n).map_or_else(|| t.clone(), |v| Tok::Str(v.clone())),
                            _ => t.clone(),
                        };
                        let body: Vec<Tok> = body.iter().enumerate().map(put).collect();
                        calls(&body, &around, f);
                    }
                    i = end + 1;
                    continue;
                }
                if let Some(at) = split {
                    around.add(&Value::read(&inner[at..]));
                }
                calls(&inner[..split.unwrap_or(inner.len())], &around, f);
                i = end + 1;
            }
            _ => i += 1,
        }
    }
}

fn load(args: &[(Option<String>, &[Tok])], names: bool, f: &mut File) {
    let text = |a: &[Tok]| match a {
        [Tok::Str(s)] => Some(s.clone()),
        _ => None,
    };
    let Some(label) = args.first().and_then(|(_, a)| text(a)) else { return };
    f.loaded.insert(label.clone());
    if !names {
        return;
    }
    for (key, arg) in &args[1..] {
        if let Some(theirs) = text(arg) {
            f.loads.insert(key.clone().unwrap_or_else(|| theirs.clone()), (theirs, label.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(v: &Value) -> Vec<&str> {
        v.strings.iter().map(String::as_str).collect()
    }

    #[test]
    fn calls_keep_the_strings_of_every_branch() {
        let f = read("load(\":defs.bzl\", \"cc_thing\", mine = \"theirs\")\n\nSRCS = [\n    \"a.cc\",  # one\n]\n\ncc_test(\n    name = \"a_test\",\n    srcs = SRCS + select({\n        \":mac\": [\"mac.cc\"],\n        \"//conditions:default\": [],\n    }),\n    data = glob([\"*.txt\"], exclude = [\"b.txt\"]),\n)\n");
        assert_eq!(f.loads["mine"], ("theirs".to_string(), ":defs.bzl".to_string()));
        assert_eq!(strings(&f.defined["SRCS"]), ["a.cc"]);
        let [c] = f.calls.as_slice() else { panic!("{:?}", f.calls) };
        assert_eq!((c.function.as_str(), c.name()), ("cc_test", Some("a_test")));
        assert_eq!(strings(c.arg("srcs").unwrap()), ["//conditions:default", ":mac", "mac.cc"]);
        assert!(c.arg("srcs").unwrap().names.contains("SRCS"));
        assert_eq!(c.arg("data").unwrap().globs, [(vec!["*.txt".to_string()], vec!["b.txt".to_string()])]);
    }

    #[test]
    fn names_put_together_become_patterns() {
        let f = read("NAMES = glob([\"*\"])\n[cc_test(name = \"%s_test\" % n, srcs = [n + \"_test.cc\", \"{}_x.cc\".format(n)], deps = [\":\" + n]) for n in NAMES]\n");
        let [_, c] = f.calls.as_slice() else { panic!("{:?}", f.calls) };
        assert_eq!(c.name(), None);
        assert_eq!(strings(c.arg("srcs").unwrap()), ["*_test.cc", "*_x.cc"]);
        assert_eq!(strings(c.arg("deps").unwrap()), [":*"]);
        assert!(c.around.names.contains("NAMES"));
    }

    #[test]
    fn a_list_that_is_written_out_gives_one_call_for_each_item() {
        let f = read("[cc_test(name = \"%s_test\" % n, srcs = [n + \"_test.cc\"], deps = [\":{}_{}\".format(n, d)]) for n, d in [(\"a\", \"x\"), (\"b\", \"y\")]]\n");
        assert_eq!(f.calls.iter().map(|c| c.name().unwrap()).collect::<Vec<_>>(), ["a_test", "b_test"]);
        assert_eq!(strings(f.calls[1].arg("srcs").unwrap()), ["b_test.cc"]);
        assert_eq!(strings(f.calls[1].arg("deps").unwrap()), [":b_y"]);
        let f = read("NAMES = [\n    \"a\",\n    \"b\",\n]\n[alias(name = n, actual = \"//x:\" + n) for n in NAMES]\n");
        assert_eq!(f.calls.iter().map(|c| c.name().unwrap()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(strings(f.calls[1].arg("actual").unwrap()), ["//x:b"]);
    }

    #[test]
    fn a_macro_holds_all_it_mentions() {
        let f = read("def t(name, deps = []):\n    \"\"\"Doc.\n\nmore at the margin\n    \"\"\"\n    native.cc_test(name = name, deps = deps + [\"//base:main\"])\n\ndef u():\n    t(\"x\")\n");
        assert!(f.defined["t"].strings.contains("//base:main"));
        assert!(f.defined["u"].names.contains("t"));
        assert!(f.calls.is_empty());
    }

    #[test]
    fn lists_that_change_keep_every_value() {
        let f = read("A = [\"a\"]\nA.append(\"b\")\nB = [\"c\"]\nB = [\"d\"]\nC = {}\nC[\"k\"] = [\"e\"]\nD, E = \"f\", \"g\"\n[cc_test(name = n) for n in A + B]\n[x_test(name = n) for n in B]\n");
        assert_eq!(strings(&f.defined["A"]), ["a", "b"]);
        assert_eq!(strings(&f.defined["B"]), ["c", "d"]);
        assert!(f.defined["C"].strings.contains("e") && f.defined["E"].strings.contains("g"));
        assert_eq!(f.calls.iter().map(|c| c.function.as_str()).collect::<Vec<_>>(), ["cc_test", "x_test"]);
        assert!(f.calls[1].around.names.contains("B"), "not written out with one of the two");
    }

    #[test]
    fn broken_text_does_not_hang_or_panic() {
        let deep = "[".repeat(100_000);
        read(&deep);
        let list = format!("L = [{}]\n", "\"a\",".repeat(100));
        let nested = format!("{list}{}f(name = \"x\"){}\n", "[".repeat(6), " for x in L]".repeat(6));
        assert!(read(&nested).calls.len() < 200_000);
        for src in [
            "A, B",
            "A[",
            "A.append(",
            "cc_test(name = \"a",
            "x = [",
            ")))",
            "\"\"\"",
            "load(",
            "glob(",
            "a\\",
            "r",
            "[f( for x in",
            "[f(x) for x in [",
            "[f(x) for in []]",
            "x = \"a\" % (",
            "\"%s\" %",
        ] {
            read(src);
        }
    }
}
