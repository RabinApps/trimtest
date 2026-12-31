//! Cuts a file into its statements, so that an error can name the line and the rest can still run.
//!
//! psql could do this, but it also obeys `\connect`, and trimfuzz must never talk to a database that it did not make.
use anyhow::{bail, Result};

#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    /// Where it starts, counted from 1.
    pub line: usize,
    pub text: String,
    /// The rows that follow `COPY ... FROM stdin`.
    pub data: Option<String>,
    /// What the comments right before it say.
    pub comment: String,
}

/// Commands of psql that change nothing in the database.
const HARMLESS: &[&str] = &["restrict", "unrestrict", "echo", "set", "pset", "timing", "encoding", "qecho", "warn"];

pub fn split(sql: &str) -> Result<Vec<Statement>> {
    let mut cutter = Cutter { sql, at: 0, start: None, comment: String::new(), words: Vec::new(), parens: 0, blocks: 0, out: Vec::new() };
    while cutter.at < sql.len() {
        cutter.next()?;
    }
    cutter.end(sql.len());
    Ok(cutter.out)
}

struct Cutter<'a> {
    sql: &'a str,
    at: usize,
    /// Where the statement starts, once something other than a comment was seen.
    start: Option<usize>,
    comment: String,
    /// The words of the statement so far, in lower case. Enough of them to know what it is.
    words: Vec<String>,
    parens: usize,
    /// Open `BEGIN` and `CASE` in the body of a trigger or a function, whose semicolons do not end the statement.
    blocks: usize,
    out: Vec<Statement>,
}

impl Cutter<'_> {
    fn next(&mut self) -> Result<()> {
        let rest = &self.sql[self.at..];
        let c = rest.chars().next().expect("not at the end");
        if c.is_whitespace() || c == '\u{feff}' {
            self.at += c.len_utf8();
            return Ok(());
        }
        if rest.starts_with("--") {
            let len = rest.find('\n').unwrap_or(rest.len());
            return self.skip_comment(len);
        }
        if rest.starts_with("/*") {
            return self.skip_comment(block_comment(rest));
        }
        if c == '\\' && self.start.is_none() {
            return self.psql_command(rest);
        }
        if c == ';' && self.parens == 0 && self.blocks == 0 {
            self.end(self.at);
            self.at += 1;
            return self.copy_data();
        }
        self.start.get_or_insert(self.at);
        self.at += match c {
            '\'' => quoted(rest, '\'', self.escapes()),
            '"' | '`' => quoted(rest, c, false),
            '$' => dollar(rest).unwrap_or(1),
            '(' => {
                self.parens += 1;
                1
            }
            ')' => {
                self.parens = self.parens.saturating_sub(1);
                1
            }
            c if c.is_alphanumeric() || c == '_' => self.word(rest),
            c => c.len_utf8(),
        };
        Ok(())
    }

    fn skip_comment(&mut self, len: usize) -> Result<()> {
        if self.start.is_none() {
            self.comment += self.sql[self.at..self.at + len].trim_end();
            self.comment.push('\n');
        }
        self.at += len;
        Ok(())
    }

    /// Whether the string that starts here is an `E'...'`, in which a backslash protects a quote.
    fn escapes(&self) -> bool {
        let before = &self.sql.as_bytes()[..self.at];
        matches!(before, [.., b, b'e' | b'E'] if !b.is_ascii_alphanumeric() && *b != b'_')
    }

    fn word(&mut self, rest: &str) -> usize {
        // A `$` can be part of a name, and does not start a string there.
        let len = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).unwrap_or(rest.len());
        let word = rest[..len].to_ascii_lowercase();
        let first = |n: usize| self.words.iter().take(n).map(String::as_str).collect::<Vec<_>>();
        let trigger = first(1) == ["create"] && first(5).contains(&"trigger");
        match word.as_str() {
            "atomic" if self.words.last().is_some_and(|w| w == "begin") => self.blocks += 1,
            "begin" if trigger => self.blocks += 1,
            "case" if self.blocks > 0 => self.blocks += 1,
            "end" => self.blocks = self.blocks.saturating_sub(1),
            _ => {}
        }
        self.words.push(word);
        len
    }

    fn psql_command(&mut self, rest: &str) -> Result<()> {
        let line = rest.lines().next().unwrap_or_default();
        let name = line[1..].split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or_default();
        if !HARMLESS.contains(&name) {
            bail!("line {}: trimfuzz does not run the psql command `\\{name}`", self.line(self.at));
        }
        self.at += line.len();
        Ok(())
    }

    fn end(&mut self, end: usize) {
        if let Some(start) = self.start.take() {
            let text = self.sql[start..end].trim_end().to_string();
            self.out.push(Statement { line: self.line(start), text, data: None, comment: std::mem::take(&mut self.comment) });
        }
        (self.parens, self.blocks) = (0, 0);
    }

    /// After `COPY ... FROM stdin;` come rows, up to a line with `\.`.
    fn copy_data(&mut self) -> Result<()> {
        let words = std::mem::take(&mut self.words);
        let copies = words.first().is_some_and(|w| w == "copy") && words.windows(2).any(|w| w[0] == "from" && w[1] == "stdin");
        if !copies {
            return Ok(());
        }
        let from = self.sql[self.at..].find('\n').map_or(self.sql.len(), |n| self.at + n + 1);
        let mut end = from;
        for line in self.sql[from..].split_inclusive('\n') {
            if line.trim_end() == "\\." {
                self.at = end + line.len();
                if let Some(last) = self.out.last_mut() {
                    last.data = Some(self.sql[from..end].to_string());
                }
                return Ok(());
            }
            end += line.len();
        }
        bail!("line {}: the rows of this COPY do not end with `\\.`", self.line(from.min(self.sql.len())));
    }

    fn line(&self, at: usize) -> usize {
        self.sql[..at].matches('\n').count() + 1
    }
}

fn quoted(rest: &str, quote: char, escapes: bool) -> usize {
    let mut chars = rest.char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\\' && escapes {
            chars.next();
        } else if c == quote && chars.next_if(|(_, n)| *n == quote).is_none() {
            return i + 1;
        }
    }
    rest.len()
}

/// The length of a `$tag$ ... $tag$` string.
fn dollar(rest: &str) -> Option<usize> {
    let tag = 1 + rest[1..].find('$')?;
    let name = &rest[1..tag];
    if name.starts_with(|c: char| c.is_ascii_digit()) || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let open = &rest[..=tag];
    Some(rest[tag + 1..].find(open).map_or(rest.len(), |n| tag + 1 + n + open.len()))
}

/// Postgres lets these nest.
fn block_comment(rest: &str) -> usize {
    let (mut depth, mut at) = (0usize, 0);
    while at < rest.len() {
        if rest[at..].starts_with("/*") {
            depth += 1;
            at += 2;
        } else if rest[at..].starts_with("*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += rest[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    rest.len()
}

/// The part of a migration that goes forward. dbmate and goose keep the way back in the same file.
pub fn forward(sql: &str) -> String {
    let mut back = false;
    let mut out = String::with_capacity(sql.len());
    for line in sql.split_inclusive('\n') {
        let mark: String = line.trim().trim_start_matches("--").trim().trim_start_matches("+goose").trim().trim_start_matches("migrate:").to_ascii_lowercase();
        if line.trim_start().starts_with("--") && (line.contains("+goose") || line.contains("migrate:")) {
            match mark.split_whitespace().next() {
                Some("up") => back = false,
                Some("down") => back = true,
                _ => {}
            }
        }
        // An empty line in its place, so that the line numbers stay right.
        out += if back { "\n" } else { line };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(sql: &str) -> Vec<String> {
        split(sql).unwrap().into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn a_semicolon_in_a_string_a_comment_or_a_body_does_not_end_a_statement() {
        let sql = "-- a; b\nselect 'x;''y;', \"a;b\" /* ; /* ; */ ; */;\n do $$ begin; end $$; select $t$ $$;$$ $t$;select E'\\';';select 1";
        assert_eq!(texts(sql), ["select 'x;''y;', \"a;b\" /* ; /* ; */ ; */", "do $$ begin; end $$", "select $t$ $$;$$ $t$", "select E'\\';'", "select 1"]);
        let bodies =
            "create trigger t after insert on a begin select case when 1 then 2 end; delete from b; end; create function f() returns int begin atomic select 1; end; begin; select 2; end; select 3";
        let got = texts(bodies);
        assert_eq!(got.len(), 6, "{got:#?}");
        assert!(got[0].ends_with("delete from b; end"));
        assert_eq!(got[2..], ["begin", "select 2", "end", "select 3"]);
        assert_eq!(texts("create rule r as on insert to a do (select 1; select 2); select 'é'").len(), 2);
    }

    #[test]
    fn keeps_lines_comments_and_copied_rows() {
        let all = split("select 1;\n\n-- why\nselect 2;\nCOPY public.a (b) FROM stdin;\n1\n;\n\\.\nselect 3;").unwrap();
        assert_eq!((all[1].line, all[1].comment.as_str()), (4, "-- why\n"));
        assert_eq!(all[2].data.as_deref(), Some("1\n;\n"));
        assert_eq!(all[3].text, "select 3");
    }

    #[test]
    fn never_connects_to_another_database() {
        assert!(split("\\restrict abc\nselect 1;").is_ok());
        for sql in ["\\connect postgres://db.example.com/app", "select 1;\n\\c other", "\\! ls", "\\i a.sql"] {
            assert!(split(sql).unwrap_err().to_string().contains("does not run"), "{sql}");
        }
    }

    #[test]
    fn leaves_out_the_way_back() {
        assert_eq!(texts(&forward("-- migrate:up\nselect 1;\n-- migrate:down\nselect 2;\n")), ["select 1"]);
        assert_eq!(texts(&forward("-- +goose Up\n-- +goose StatementBegin\nselect 1;\n-- +goose StatementEnd\n-- +goose Down\nselect 2;")), ["select 1"]);
    }
}
