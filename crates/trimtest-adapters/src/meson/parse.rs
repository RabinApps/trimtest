//! The Meson build language, parsed to a tree. Syntax only; `eval` gives it meaning.

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Str(String),
    /// `f'...'`: `@name@` stands for a variable.
    FStr(String),
    Int(i64),
    Bool(bool),
    Id(String),
    List(Vec<Expr>),
    Dict(Vec<(Expr, Expr)>),
    Call(String, Args),
    Method(Box<Expr>, String, Args),
    Index(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    /// `condition ? yes : no`
    Pick(Box<Expr>, Box<Expr>, Box<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Args {
    pub pos: Vec<Expr>,
    pub named: Vec<(String, Expr)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Expr(Expr),
    Set(String, Expr),
    Add(String, Expr),
    /// The branches in order; `else` is a branch without a condition.
    If(Vec<(Option<Expr>, Vec<Stmt>)>),
    Each(Vec<String>, Expr, Vec<Stmt>),
    Break,
    Continue,
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Str(String),
    FStr(String),
    Int(i64),
    Id(String),
    Sym(&'static str),
    Eol,
}

const SYMBOLS: &[&str] = &["+=", "==", "!=", "<=", ">=", "(", ")", "[", "]", "{", "}", ",", ":", "?", ".", "+", "-", "*", "/", "%", "=", "<", ">"];

/// Nesting beyond this is not a build file anyone wrote, and must not exhaust the stack.
const MAX_DEPTH: usize = 100;
/// The same for a chain (`a + b + c`, `x.f().g()`), which makes one level per link.
const MAX_CHAIN: usize = 1000;

fn escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(q @ ('\\' | '\'')) => out.push(q),
            // An escape this does not decode keeps its text: no file name is written with one.
            Some(other) => out.extend(['\\', other]),
            None => out.push('\\'),
        }
    }
    out
}

fn tokens(src: &str) -> Result<Vec<(Tok, usize)>, String> {
    let b = src.as_bytes();
    let (mut i, mut line, mut depth) = (0, 1, 0usize);
    let mut out: Vec<(Tok, usize)> = Vec::new();
    while i < b.len() {
        let c = b[i];
        match c {
            b'\n' => {
                if depth == 0 {
                    out.push((Tok::Eol, line));
                }
                line += 1;
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            b'#' => i = src[i..].find('\n').map_or(b.len(), |e| i + e),
            b'\\' => {
                let end = src[i..].find('\n').map_or(b.len(), |e| i + e);
                let rest = src[i + 1..end].trim();
                if !rest.is_empty() && !rest.starts_with('#') {
                    return Err(format!("line {line}: unexpected `\\`"));
                }
                line += 1;
                i = end + 1;
            }
            b'\'' | b'f' if c == b'\'' || b.get(i + 1) == Some(&b'\'') => {
                let format = c == b'f';
                let start = i + usize::from(format);
                let at = line;
                let text = if src[start..].starts_with("'''") {
                    let end = src[start + 3..].find("'''").ok_or_else(|| format!("line {line}: unterminated string"))?;
                    i = start + 3 + end + 3;
                    src[start + 3..start + 3 + end].to_string()
                } else {
                    let mut j = start + 1;
                    while j < b.len() && b[j] != b'\'' {
                        j += if b[j] == b'\\' { 2 } else { 1 };
                    }
                    if j >= b.len() {
                        return Err(format!("line {line}: unterminated string"));
                    }
                    i = j + 1;
                    escapes(&src[start + 1..j])
                };
                line += src[start..i].matches('\n').count();
                out.push((if format { Tok::FStr(text) } else { Tok::Str(text) }, at));
            }
            _ if c.is_ascii_alphanumeric() || c == b'_' => {
                let len = b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
                let word = &src[i..i + len];
                i += len;
                if !c.is_ascii_digit() {
                    out.push((Tok::Id(word.to_string()), line));
                    continue;
                }
                let lower = word.to_ascii_lowercase();
                let radix = [("0x", 16), ("0o", 8), ("0b", 2)].into_iter().find_map(|(p, r)| lower.strip_prefix(p).map(|d| i64::from_str_radix(d, r)));
                let n = radix.unwrap_or_else(|| lower.parse()).map_err(|_| format!("line {line}: bad number `{word}`"))?;
                out.push((Tok::Int(n), line));
            }
            _ => {
                let Some(s) = SYMBOLS.iter().find(|s| b[i..].starts_with(s.as_bytes())) else {
                    return Err(format!("line {line}: unexpected character"));
                };
                match *s {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                out.push((Tok::Sym(s), line));
                i += s.len();
            }
        }
    }
    out.push((Tok::Eol, line));
    Ok(out)
}

struct Parser {
    toks: Vec<(Tok, usize)>,
    at: usize,
    depth: usize,
}

type Res<T> = Result<T, String>;

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at).map(|t| &t.0)
    }
    fn is(&self, s: &str) -> bool {
        matches!(self.peek(), Some(Tok::Sym(x)) if *x == s)
    }
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Id(x)) if x == w)
    }
    fn eat(&mut self, s: &str) -> bool {
        let hit = self.is(s);
        self.at += usize::from(hit);
        hit
    }
    fn eat_word(&mut self, w: &str) -> bool {
        let hit = self.is_word(w);
        self.at += usize::from(hit);
        hit
    }
    fn fail<T>(&self, what: &str) -> Res<T> {
        let line = self.toks.get(self.at).or(self.toks.last()).map_or(1, |t| t.1);
        Err(format!("line {line}: {what}"))
    }
    fn need(&mut self, s: &str) -> Res<()> {
        if self.eat(s) {
            return Ok(());
        }
        self.fail(&format!("expected `{s}`"))
    }
    fn name(&mut self) -> Res<String> {
        match self.peek() {
            Some(Tok::Id(n)) => {
                let n = n.clone();
                self.at += 1;
                Ok(n)
            }
            _ => self.fail("expected a name"),
        }
    }
    fn end_line(&mut self) -> Res<()> {
        match self.peek() {
            None => Ok(()),
            Some(Tok::Eol) => {
                self.at += 1;
                Ok(())
            }
            _ => self.fail("expected the end of the line"),
        }
    }

    /// Statements up to one of the words in `until` (left in place), or to the end of the file when it is empty.
    fn block(&mut self, until: &[&str]) -> Res<Vec<Stmt>> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.fail("nested too deeply");
        }
        let mut out = Vec::new();
        loop {
            while self.peek() == Some(&Tok::Eol) {
                self.at += 1;
            }
            let Some(t) = self.peek() else {
                if until.is_empty() {
                    break;
                }
                return self.fail(&format!("expected `{}`", until[until.len() - 1]));
            };
            if matches!(t, Tok::Id(w) if until.contains(&w.as_str())) {
                break;
            }
            out.push(self.statement()?);
        }
        self.depth -= 1;
        Ok(out)
    }

    fn statement(&mut self) -> Res<Stmt> {
        if self.eat_word("if") {
            let mut arms = Vec::new();
            loop {
                let cond = self.expr()?;
                self.end_line()?;
                arms.push((Some(cond), self.block(&["elif", "else", "endif"])?));
                if !self.eat_word("elif") {
                    break;
                }
            }
            if self.eat_word("else") {
                self.end_line()?;
                arms.push((None, self.block(&["endif"])?));
            }
            if !self.eat_word("endif") {
                return self.fail("expected `endif`");
            }
            self.end_line()?;
            return Ok(Stmt::If(arms));
        }
        if self.eat_word("foreach") {
            let mut names = vec![self.name()?];
            while self.eat(",") {
                names.push(self.name()?);
            }
            self.need(":")?;
            let over = self.expr()?;
            self.end_line()?;
            let body = self.block(&["endforeach"])?;
            self.at += 1;
            self.end_line()?;
            return Ok(Stmt::Each(names, over, body));
        }
        let stmt = if self.eat_word("break") {
            Stmt::Break
        } else if self.eat_word("continue") {
            Stmt::Continue
        } else {
            let e = self.expr()?;
            match e {
                Expr::Id(name) if self.eat("=") => Stmt::Set(name, self.expr()?),
                Expr::Id(name) if self.eat("+=") => Stmt::Add(name, self.expr()?),
                e => Stmt::Expr(e),
            }
        };
        self.end_line()?;
        Ok(stmt)
    }

    fn expr(&mut self) -> Res<Expr> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.fail("nested too deeply");
        }
        let cond = self.binary(0)?;
        let e = if self.eat("?") {
            let yes = self.expr()?;
            self.need(":")?;
            Expr::Pick(Box::new(cond), Box::new(yes), Box::new(self.expr()?))
        } else {
            cond
        };
        self.depth -= 1;
        Ok(e)
    }

    /// The operator at the cursor, if it binds at `level`: or, and, comparison, sum, product.
    fn operator(&mut self, level: usize) -> Option<Op> {
        let not_in = self.is_word("not") && matches!(self.toks.get(self.at + 1), Some((Tok::Id(w), _)) if w == "in");
        let (l, op, len) = match self.peek()? {
            Tok::Id(w) => match w.as_str() {
                "or" => (0, Op::Or, 1),
                "and" => (1, Op::And, 1),
                "in" => (2, Op::In, 1),
                "not" if not_in => (2, Op::NotIn, 2),
                _ => return None,
            },
            Tok::Sym(s) => match *s {
                "==" => (2, Op::Eq, 1),
                "!=" => (2, Op::Ne, 1),
                "<" => (2, Op::Lt, 1),
                "<=" => (2, Op::Le, 1),
                ">" => (2, Op::Gt, 1),
                ">=" => (2, Op::Ge, 1),
                "+" => (3, Op::Add, 1),
                "-" => (3, Op::Sub, 1),
                "*" => (4, Op::Mul, 1),
                "/" => (4, Op::Div, 1),
                "%" => (4, Op::Rem, 1),
                _ => return None,
            },
            _ => return None,
        };
        if l != level {
            return None;
        }
        self.at += len;
        Some(op)
    }

    fn binary(&mut self, level: usize) -> Res<Expr> {
        if level > 4 {
            return self.unary();
        }
        let mut left = self.binary(level + 1)?;
        let mut links = 0;
        while let Some(op) = self.operator(level) {
            links += 1;
            if links > MAX_CHAIN {
                return self.fail("too many operators");
            }
            left = Expr::Bin(op, Box::new(left), Box::new(self.binary(level + 1)?));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Res<Expr> {
        let mut wrap: Vec<fn(Box<Expr>) -> Expr> = Vec::new();
        loop {
            if wrap.len() > MAX_DEPTH {
                return self.fail("nested too deeply");
            }
            if self.eat_word("not") {
                wrap.push(Expr::Not);
            } else if self.eat("-") {
                wrap.push(Expr::Neg);
            } else {
                break;
            }
        }
        let mut e = self.postfix()?;
        while let Some(w) = wrap.pop() {
            e = w(Box::new(e));
        }
        Ok(e)
    }

    fn postfix(&mut self) -> Res<Expr> {
        let mut e = self.primary()?;
        for _ in 0..MAX_CHAIN {
            if self.eat(".") {
                let name = self.name()?;
                self.need("(")?;
                e = Expr::Method(Box::new(e), name, self.args()?);
            } else if self.eat("[") {
                let i = self.expr()?;
                self.need("]")?;
                e = Expr::Index(Box::new(e), Box::new(i));
            } else {
                return Ok(e);
            }
        }
        self.fail("too many calls in a row")
    }

    /// Call arguments after `(`, with the closing `)`.
    fn args(&mut self) -> Res<Args> {
        let mut out = Args::default();
        while !self.eat(")") {
            let e = self.expr()?;
            match e {
                Expr::Id(name) if self.eat(":") => out.named.push((name, self.expr()?)),
                e => out.pos.push(e),
            }
            if !self.eat(",") {
                self.need(")")?;
                break;
            }
        }
        Ok(out)
    }

    fn primary(&mut self) -> Res<Expr> {
        let Some(t) = self.peek().cloned() else { return self.fail("unexpected end of file") };
        self.at += 1;
        Ok(match t {
            Tok::Str(s) => Expr::Str(s),
            Tok::FStr(s) => Expr::FStr(s),
            Tok::Int(n) => Expr::Int(n),
            Tok::Id(w) => match w.as_str() {
                "true" => Expr::Bool(true),
                "false" => Expr::Bool(false),
                _ if self.eat("(") => Expr::Call(w, self.args()?),
                _ => Expr::Id(w),
            },
            Tok::Sym("(") => {
                let e = self.expr()?;
                self.need(")")?;
                e
            }
            Tok::Sym("[") => {
                let mut items = Vec::new();
                while !self.eat("]") {
                    items.push(self.expr()?);
                    if !self.eat(",") {
                        self.need("]")?;
                        break;
                    }
                }
                Expr::List(items)
            }
            Tok::Sym("{") => {
                let mut items = Vec::new();
                while !self.eat("}") {
                    let k = self.expr()?;
                    self.need(":")?;
                    items.push((k, self.expr()?));
                    if !self.eat(",") {
                        self.need("}")?;
                        break;
                    }
                }
                Expr::Dict(items)
            }
            _ => {
                self.at -= 1;
                return self.fail("unexpected token");
            }
        })
    }
}

/// Parse one build file. The error names the line.
pub fn parse(src: &str) -> Result<Vec<Stmt>, String> {
    let mut p = Parser { toks: tokens(src)?, at: 0, depth: 0 };
    p.block(&[])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(src: &str) -> Expr {
        match parse(src).unwrap().remove(0) {
            Stmt::Expr(e) => e,
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn operators_bind_like_meson() {
        let id = |s: &str| Box::new(Expr::Id(s.into()));
        assert_eq!(one("a or b and c"), Expr::Bin(Op::Or, id("a"), Box::new(Expr::Bin(Op::And, id("b"), id("c")))));
        assert_eq!(one("not a in b"), Expr::Bin(Op::In, Box::new(Expr::Not(id("a"))), id("b")));
        assert_eq!(one("a not in b"), Expr::Bin(Op::NotIn, id("a"), id("b")));
        assert_eq!(one("a + b / c"), Expr::Bin(Op::Add, id("a"), Box::new(Expr::Bin(Op::Div, id("b"), id("c")))));
        assert!(matches!(one("a ? b : c ? d : e"), Expr::Pick(..)));
    }

    #[test]
    fn strings() {
        assert_eq!(one(r"'it\'s'"), Expr::Str("it's".into()));
        assert_eq!(one("'''a\\n\n'b' '''"), Expr::Str("a\\n\n'b' ".into()));
        assert_eq!(one("f'x@y@'"), Expr::FStr("x@y@".into()));
        assert_eq!(one("'a # b' # c"), Expr::Str("a # b".into()));
    }

    #[test]
    fn statements() {
        let p = parse("a = [ # list\n  'x',\n  'y'\n]\na += \\\n  'z'\nif a == b\n  f(k : 1)\nelif c\nelse\n  break\nendif\nforeach k, v : d\n  continue\nendforeach").unwrap();
        assert_eq!(p.len(), 4);
        assert!(matches!(&p[2], Stmt::If(arms) if arms.len() == 3 && arms[2].0.is_none()));
        assert!(matches!(&p[3], Stmt::Each(n, _, b) if n.len() == 2 && b.len() == 1));
    }

    #[test]
    fn errors_name_the_line_and_nothing_panics() {
        assert!(parse("a = 1\nb = (\n").unwrap_err().starts_with("line "));
        for s in ["'", "'''", "f'", "\\", "\\x", "if", "if a\n", "foreach", "foreach a : b\n", "é", "(", "a.", "a[", "{1", "a ?", "0x", "'\\"] {
            assert!(parse(s).is_err() || s == "\\", "{s:?}");
        }
        assert!(parse(&"(".repeat(100_000)).is_err());
        assert!(parse(&"if a\n".repeat(100_000)).is_err());
        for long in ["not ".repeat(100_000) + "1", "1 + ".repeat(100_000) + "1", "a".to_string() + &".b()".repeat(100_000)] {
            assert!(parse(&long).is_err());
        }
    }
}
