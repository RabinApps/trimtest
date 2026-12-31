//! What an application's database holds, read from the live database after its migrations.
use super::values::Type;
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

#[derive(Debug, Default)]
pub struct Schema {
    pub tables: Vec<Table>,
    pub functions: Vec<Function>,
    /// Names of views, ready to use in a statement.
    pub views: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Table {
    /// Ready to use in a statement.
    pub name: String,
    /// As a person writes it, `schema.table`.
    pub plain: String,
    /// It comes from the project itself, and not from `setup`.
    pub own: bool,
    pub columns: Vec<Column>,
    pub foreign: Vec<Foreign>,
    /// The primary key first, if there is one.
    pub unique: Vec<Unique>,
    pub checks: Vec<Check>,
    /// What the functions of its triggers mention.
    pub hints: Hints,
    pub row_security: bool,
}

#[derive(Debug)]
pub struct Column {
    pub name: String,
    pub plain: String,
    pub kind: Type,
    /// The type as a cast, or empty when values need none.
    pub cast: String,
    pub required: bool,
    pub default: bool,
    /// The database computes it.
    pub computed: bool,
    /// The database counts it, and takes a value from us only when we insist.
    pub counted: bool,
}

#[derive(Debug)]
pub struct Foreign {
    pub name: String,
    pub columns: Vec<usize>,
    pub parent: usize,
    pub referenced: Vec<usize>,
    /// It can be checked at the end of a transaction, so that two rows can need each other.
    pub deferrable: bool,
}

#[derive(Debug)]
pub struct Unique {
    pub name: String,
    pub columns: Vec<usize>,
    pub primary: bool,
}

#[derive(Debug)]
pub struct Check {
    pub name: String,
    pub columns: Vec<usize>,
    pub hints: Hints,
}

#[derive(Debug)]
pub struct Function {
    pub id: String,
    pub name: String,
    pub plain: String,
    pub arguments: Vec<Argument>,
    pub variadic: bool,
    pub returns: Returns,
    pub hints: Hints,
}

#[derive(Debug)]
pub struct Argument {
    pub kind: Type,
    pub cast: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Returns {
    Value,
    Rows,
    /// It is a procedure.
    Nothing,
    /// Only a trigger can run it.
    Trigger,
}

impl Table {
    pub fn column(&self, plain: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.plain == plain)
    }

    pub fn key(&self) -> Option<&Unique> {
        self.unique.iter().find(|u| u.primary).or(self.unique.first())
    }

    /// Everything that conditions say about one column.
    pub fn hints_of(&self, column: usize) -> Vec<&Hints> {
        self.checks.iter().filter(|c| c.columns.contains(&column)).map(|c| &c.hints).collect()
    }
}

/// The constants in a condition or a function. A value that fits it is usually one of them, or close to one.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Hints {
    pub words: Vec<String>,
    pub numbers: Vec<i64>,
    /// Regular expressions that a value must match.
    pub patterns: Vec<String>,
}

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
// An operator that matches, when there is one, and a string.
pattern!(STRING, r"(?i)(!?~~?\*?|\blike|\bglob|\bregexp)?\s*\(?\s*[eE]?'((?:[^']|'')*)'");
pattern!(NUMBER, r"(?:^|[^\w.])(\d{1,18})(?:$|[^\w.])");
pattern!(COMMENT, r"(?m)--.*$");

/// More than this is a data file, not a condition.
const MOST: usize = 300;

impl Hints {
    pub fn of(source: &str) -> Hints {
        let source = COMMENT.replace_all(source, "");
        let (mut words, mut patterns) = (BTreeSet::new(), BTreeSet::new());
        for c in STRING.captures_iter(&source).take(MOST) {
            let text = c[2].replace("''", "'");
            match c.get(1).map(|m| m.as_str().to_ascii_lowercase()).as_deref() {
                Some("~" | "~*" | "regexp") => drop(patterns.insert(text)),
                Some("~~" | "~~*" | "like") => drop(patterns.insert(from_wildcards(&text, '%', '_'))),
                Some("glob") => drop(patterns.insert(from_wildcards(&text, '*', '?'))),
                // `'{a,b}'::text[]`, which is how Postgres writes a constant list.
                _ if text.len() > 2 && text.starts_with('{') && text.ends_with('}') && !text.contains(['"', ':']) => words.extend(text[1..text.len() - 1].split(',').map(str::to_string)),
                _ => drop(words.insert(text)),
            }
        }
        let outside = STRING.replace_all(&source, " ");
        let mut numbers: BTreeSet<i64> = BTreeSet::new();
        let mut at = 0;
        // One at a time, because two numbers can share the sign between them.
        while let Some(m) = NUMBER.captures_at(&outside, at).and_then(|c| c.get(1)).filter(|_| numbers.len() < MOST) {
            numbers.extend(m.as_str().parse::<i64>().ok());
            at = m.end();
        }
        Hints { words: words.into_iter().collect(), numbers: numbers.into_iter().collect(), patterns: patterns.into_iter().collect() }
    }

    pub fn add(&mut self, other: Hints) {
        self.words.extend(other.words);
        self.numbers.extend(other.numbers);
        self.patterns.extend(other.patterns);
    }
}

fn from_wildcards(text: &str, many: char, one: char) -> String {
    let inner: String = text
        .chars()
        .map(|c| match c {
            c if c == many => ".*".to_string(),
            c if c == one => ".".to_string(),
            // A set of characters in GLOB means the same as in a regular expression.
            '[' | ']' | '-' if many == '*' => c.to_string(),
            c => regex_syntax::escape(&c.to_string()),
        })
        .collect();
    format!("^{inner}$")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_constants_of_a_condition() {
        let h = Hints::of("CHECK (((kind = ANY (ARRAY['a'::text, 'it''s'::text])) AND (length(code) <= 12) AND (n >= 0) AND (n<100)))");
        assert_eq!(h, Hints { words: vec!["a".into(), "it's".into()], numbers: vec![0, 12, 100], patterns: vec![] });
        let h = Hints::of("CHECK (key ~ '^[a-z]+$'::text AND url ~~ 'https://%'::text AND l <@ '{x,y}'::text[])");
        assert_eq!(h.patterns, ["^[a-z]+$", "^https://.*$"]);
        assert_eq!(h.words, ["x", "y"]);
        assert_eq!(Hints::of("CHECK (day GLOB '[0-9]?*')").patterns, ["^[0-9]..*$"]);
    }
}
