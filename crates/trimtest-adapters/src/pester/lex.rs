//! Tokens of a PowerShell script, as far as the paths it names need them.

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
    Var(String),
    /// What a `$(...)` in a string holds.
    Code(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A quoted string. A here-string is one of several lines.
    Str(Vec<Part>),
    /// `$name`, lower case, without the scope.
    Var(String),
    /// An unquoted word: a command, a `-Parameter`, an argument, an operator.
    Word(Vec<Part>),
    /// `( ) { } [ ] ; | , = &` and, before a space, `.`.
    Sym(char),
    Newline,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Kind,
    /// No space between this token and the one before.
    pub glued: bool,
}

/// No name in `${...}` is longer. Without an end, looking for one from each `${` would take forever.
const MAX_NAME: usize = 300;

/// The plain quote that `c` stands for: PowerShell takes typographic quotes too.
fn quote(c: char) -> Option<char> {
    match c {
        '"' | '\u{201c}' | '\u{201d}' | '\u{201e}' => Some('"'),
        '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' => Some('\''),
        _ => None,
    }
}

/// The name after a `$`, and how many characters it takes.
fn variable(c: &[char]) -> Option<(String, usize)> {
    let scoped = |name: &str| {
        let name = name.to_lowercase();
        ["script:", "global:", "local:", "private:", "using:", "variable:"].iter().find_map(|s| name.strip_prefix(s).map(String::from)).unwrap_or(name)
    };
    if c.first() == Some(&'{') {
        let end = c.iter().take(MAX_NAME).position(|x| *x == '}')?;
        return Some((scoped(&c[1..end].iter().collect::<String>()), end + 1));
    }
    if matches!(c.first(), Some('_' | '?' | '^' | '$')) && !c.get(1).is_some_and(|x| x.is_alphanumeric()) {
        return Some((c[0].to_string(), 1));
    }
    let word = |from: usize| c[from..].iter().take_while(|x| x.is_alphanumeric() || **x == '_').count();
    let mut n = word(0);
    if n == 0 {
        return None;
    }
    // `$env:TEMP`, but not the drive in `"$drive:\x"`.
    if c.get(n) == Some(&':') && word(n + 1) > 0 {
        n += 1 + word(n + 1);
    }
    Some((scoped(&c[..n].iter().collect::<String>()), n))
}

/// Length of the code after `$(`, without its closing parenthesis.
fn code(c: &[char]) -> usize {
    let (mut depth, mut open, mut i) = (1, None, 0);
    while i < c.len() {
        match (open, c[i]) {
            (_, '`') => i += 1,
            (Some(q), x) if quote(x) == Some(q) => open = None,
            (Some(_), _) => {}
            (None, x) if quote(x).is_some() => open = quote(x),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    c.len()
}

/// Collects the text of a string or a word with the variables in it.
#[derive(Default)]
struct Parts {
    done: Vec<Part>,
    text: String,
}

impl Parts {
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.done.push(Part::Text(std::mem::take(&mut self.text)));
        }
    }
    fn end(mut self) -> Vec<Part> {
        self.flush();
        self.done
    }
    /// Takes the `$` at the start of `c`, and says how many characters that was.
    fn dollar(&mut self, c: &[char]) -> usize {
        if c.get(1) == Some(&'(') {
            let n = code(&c[2..]);
            self.flush();
            self.done.push(Part::Code(c[2..2 + n].iter().collect()));
            return (n + 3).min(c.len());
        }
        match variable(&c[1..]) {
            Some((name, n)) => {
                self.flush();
                self.done.push(Part::Var(name));
                n + 1
            }
            None => {
                self.text.push('$');
                1
            }
        }
    }
}

/// A string from its opening quote on, and its length.
fn string(c: &[char]) -> (Vec<Part>, usize) {
    let open = quote(c[0]);
    let expands = open == Some('"');
    let (mut p, mut i) = (Parts::default(), 1);
    while i < c.len() {
        match c[i] {
            x if quote(x) == open && c.get(i + 1).is_some_and(|x| quote(*x) == open) => {
                p.text.push(x);
                i += 2;
            }
            x if quote(x) == open => return (p.end(), i + 1),
            '`' if expands => {
                p.text.extend(c.get(i + 1).map(|x| if matches!(x, 'n' | 'r' | 't' | '0') { '\n' } else { *x }));
                i += 2;
            }
            '$' if expands => i += p.dollar(&c[i..]),
            x => {
                p.text.push(x);
                i += 1;
            }
        }
    }
    (p.end(), c.len())
}

/// A here-string from its `@` on, and its length.
fn here_string(c: &[char]) -> Option<(Vec<Part>, usize)> {
    let open = quote(*c.get(1)?)?;
    let start = 3 + c[2..].iter().take_while(|x| x.is_whitespace() && **x != '\n').count();
    if c.get(start - 1) != Some(&'\n') {
        return None;
    }
    let end = (start..c.len()).find(|i| c[i - 1] == '\n' && quote(c[*i]) == Some(open) && c.get(i + 1) == Some(&'@')).unwrap_or(c.len());
    let (mut p, mut i) = (Parts::default(), start);
    while i < end {
        if c[i] == '$' && open == '"' {
            i += p.dollar(&c[i..end]);
        } else if c[i] == '`' && open == '"' && i + 1 < end {
            p.text.push(c[i + 1]);
            i += 2;
        } else {
            p.text.push(c[i]);
            i += 1;
        }
    }
    Some((p.end(), (end + 2).min(c.len())))
}

pub fn tokens(src: &str) -> Vec<Token> {
    let c: Vec<char> = src.trim_start_matches('\u{feff}').chars().collect();
    let mut out: Vec<Token> = Vec::new();
    let (mut i, mut glued) = (0, false);
    while i < c.len() {
        let next = c.get(i + 1).copied();
        let (kind, n) = match c[i] {
            '\n' => (Kind::Newline, 1),
            x if x.is_whitespace() => {
                i += 1;
                glued = false;
                continue;
            }
            // A backtick at the end of a line continues it.
            '`' if matches!(next, None | Some('\n' | '\r')) => {
                i += 1 + c[i + 1..].iter().take_while(|x| x.is_whitespace()).count();
                glued = false;
                continue;
            }
            '<' if next == Some('#') => {
                i = (i + 2..c.len()).find(|k| c[*k] == '#' && c.get(k + 1) == Some(&'>')).map_or(c.len(), |k| k + 2);
                glued = false;
                continue;
            }
            // One inside a word is part of it, and was taken with it.
            '#' => {
                i += c[i..].iter().take_while(|x| **x != '\n').count();
                continue;
            }
            x if quote(x).is_some() => {
                let (p, n) = string(&c[i..]);
                (Kind::Str(p), n)
            }
            '@' if next.is_some_and(|x| quote(x).is_some()) => match here_string(&c[i..]) {
                Some((p, n)) => (Kind::Str(p), n),
                None => (Kind::Word(vec![Part::Text("@".into())]), 1),
            },
            // `@(...)`, `@{...}` and `$(...)` group like plain brackets.
            '@' | '$' if matches!(next, Some('(' | '{')) && (c[i] == '@' || next == Some('(')) => {
                i += 1;
                continue;
            }
            x @ ('(' | ')' | '{' | '}' | '[' | ']' | ';' | '|' | ',' | '=' | '&') => (Kind::Sym(x), 1),
            '.' if next.is_none_or(|x| x.is_whitespace() || matches!(x, '(' | '$') || quote(x).is_some()) => (Kind::Sym('.'), 1),
            '$' => match variable(&c[i + 1..]) {
                // `$here\x.ps1` is one word, `$here.Path` is not.
                Some((_, n)) if matches!(c.get(i + 1 + n), Some('\\' | '/')) => word(&c[i..]),
                Some((name, n)) => (Kind::Var(name), n + 1),
                None => (Kind::Word(vec![Part::Text("$".into())]), 1),
            },
            _ => word(&c[i..]),
        };
        out.push(Token { glued: glued && kind != Kind::Newline, kind });
        glued = out.last().is_some_and(|t| t.kind != Kind::Newline);
        i += n;
    }
    out
}

fn word(c: &[char]) -> (Kind, usize) {
    let (mut p, mut i) = (Parts::default(), 0);
    while i < c.len() {
        match c[i] {
            x if x.is_whitespace() || matches!(x, '(' | ')' | '{' | '}' | ';' | '|' | ',' | '=' | '&') || quote(x).is_some() => break,
            // A dash as text programs write it.
            '\u{2013}' | '\u{2014}' | '\u{2015}' if i == 0 => {
                p.text.push('-');
                i += 1;
            }
            '[' | ']' if i == 0 || c[i] == ']' => break,
            '`' => {
                p.text.extend(c.get(i + 1));
                i += 2;
            }
            '$' => i += p.dollar(&c[i..]),
            x => {
                p.text.push(x);
                i += 1;
            }
        }
    }
    (Kind::Word(p.end()), i.clamp(1, c.len()))
}
