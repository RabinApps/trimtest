//! Decides which errors of a database are failures of the application. README.md lists the same rules for its readers.
//!
//! A database refuses broken data all day, and that is its job. An error is a failure only when it shows that the
//! project's own SQL is wrong: that no caller could be meant to get it.
use super::db::{name, Dialect, Ended, Problem};
use crate::oracle::{steady, Failure, Kind};
use regex::Regex;
use std::sync::LazyLock;

/// Mistakes that a function makes with the values it got, as Postgres codes. [`judge`] has more, with their conditions.
/// - 22012 division by zero, 2201E and 2201F logarithm or power of a number that has none, 22011 negative substring length
/// - 22004 NULL where a variable or a loop cannot take it, 2202E wrong array subscript
/// - 21000 a subquery that gave more than one row, 27000 a trigger that changes the row it was started for
/// - 2F005 a function that ended without RETURN, 39P01 and 39004 a trigger that gave back something wrong
/// - P0004 an ASSERT that did not hold
const MISTAKES: &[&str] = &["22012", "2201E", "2201F", "22011", "22004", "2202E", "21000", "27000", "2F005", "39P01", "39004", "P0004"];
/// Those that no value of ours can cause by itself. They also count without a function, in a computed column or a condition.
const NEVER_OURS: &[&str] = &["22012", "2201E", "2201F", "21000"];

/// The start of the error for the name `""`.
const NO_NAME: &str = "zero-length delimited identifier";
/// What stands between a comment of ours and its statement.
pub const COMMENT_END: &str = " --\n";

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).expect("a valid pattern"));
    };
}
pattern!(FUNCTION, r#"(?m)^(?:PL/\w+|SQL) function "?([^\s"(]+(?:\([^)]*\))?)"?(?: line (\d+))?(.*)$"#);

pub fn judge(problem: &Problem, sql: &str, dialect: Dialect) -> Option<Failure> {
    // Our own comments come before the statement.
    let sql = sql.rsplit_once(COMMENT_END).map_or(sql, |(_, s)| s);
    let about = target(sql);
    let functions: Vec<_> = FUNCTION.captures_iter(&problem.context).collect();
    // Where it started. What is inside differs from run to run when it was stopped at some moment.
    let outermost = functions.last().map_or_else(|| about.clone(), |f| f[1].to_string());
    let fail = |kind, signature| Some(Failure { kind, signature });
    match problem.ended {
        Ended::Disturbed => return None,
        Ended::Lost => return fail(Kind::Crash, format!("the database server crashed in {about}")),
        Ended::Overdue => return fail(Kind::Hang, format!("did not end in time: {outermost}")),
        Ended::Refused => {}
    }
    let code = problem.code.as_str();
    let innermost = functions.first();
    let doing = innermost.map_or("", |f| f.get(3).map_or("", |m| m.as_str()));
    // Said on purpose, whatever its code.
    if doing.contains("at RAISE") {
        return None;
    }
    let place = innermost.map_or_else(|| about.clone(), |f| f.get(2).map_or_else(|| f[1].to_string(), |line| format!("{} line {}", &f[1], line.as_str())));
    let error = |message: String| fail(Kind::Uncaught, format!("{message} in {place}"));
    let calls = !changes(sql);
    match code {
        "53200" | "53400" => fail(Kind::Memory, format!("used too much memory: {outermost}")),
        "54001" => fail(Kind::Uncaught, format!("endless recursion in {outermost}")),
        c if c.starts_with("XX") => error(without_values(&problem.message)),
        // `record "new" is not assigned yet` has a code that also means other things.
        "55000" if problem.message.starts_with("record ") => error(problem.message.clone()),
        // A row that its own table takes, and that a trigger cannot handle.
        "23502" if !calls && !problem.table.is_empty() && !head(sql).contains(&name(&problem.table)) && (innermost.is_some() || dialect == Dialect::Sqlite) => {
            fail(Kind::Uncaught, format!("a trigger writes NULL to {}.{} in {place}", problem.table, problem.column))
        }
        // `infinite recursion detected in policy for relation "x"`: the table cannot be used at all.
        "42P17" => error(problem.message.clone()),
        // SQLite does not say where it was. Our own statements name nothing that is not there.
        c if c.starts_with("42") && c != "42501" && (innermost.is_some() || dialect == Dialect::Sqlite) => {
            match doing.contains("EXECUTE") {
                false => error(problem.message.clone()),
                // A function may take the name of a table, and then a wrong name is the caller's mistake.
                true if c != "42601" && named(&problem.message).is_some_and(|n| sql.replace("''", "'").contains(n)) => None,
                true if problem.message.starts_with(NO_NAME) => None,
                true => error(without_values(&problem.message)),
            }
        }
        // One failure for each place, however many casts are there. The error itself says which one it was.
        "22P02" | "22007" if innermost.is_some() || calls => error("a value cannot be cast".into()),
        // `format('%I', NULL)`: the same, for no name at all.
        "22004" if problem.message.contains("formatted as an SQL identifier") => None,
        c if MISTAKES.contains(&c) && (innermost.is_some() || calls || NEVER_OURS.contains(&c)) => error(without_values(&problem.message)),
        _ => None,
    }
}

/// What stands between the first and the last quote of a message. A name in between can hold quotes itself.
fn named(message: &str) -> Option<&str> {
    let (first, last) = (message.find('"')?, message.rfind('"')?);
    message.get(first + 1..last)
}

/// A message without the value that it is about, which differs from run to run and can hold anything.
fn without_values(message: &str) -> String {
    let short = match (message.find('"'), message.rfind('"')) {
        (Some(first), Some(last)) if first < last => format!("{}_{}", &message[..first], &message[last + 1..]),
        _ => message.lines().next().unwrap_or_default().to_string(),
    };
    steady(short.trim_end().trim_end_matches('_').trim_end().trim_end_matches(':'))
}

fn changes(sql: &str) -> bool {
    ["INSERT ", "UPDATE ", "DELETE "].iter().any(|v| sql.starts_with(v))
}

/// The statement up to its first value.
fn head(sql: &str) -> &str {
    let mut quoted = false;
    let end = sql.char_indices().find(|(i, c)| {
        quoted ^= *c == '"';
        !quoted && (*c == '(' || sql[*i..].starts_with(" SET ") || sql[*i..].starts_with(" WHERE "))
    });
    &sql[..end.map_or(sql.len(), |(i, _)| i)]
}

/// The table or function that a statement of ours is about.
pub fn target(sql: &str) -> String {
    let head = head(sql);
    let rest = ["INSERT INTO ", "UPDATE ", "DELETE FROM ", "SELECT * FROM ", "SELECT ", "CALL "].iter().find_map(|v| head.strip_prefix(v)).unwrap_or(head);
    rest.trim_end_matches(" LIMIT 100").trim().replace('"', "")
}

/// Whether a condition names a column.
pub fn mentions(condition: &str, column: &str) -> bool {
    condition.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w.eq_ignore_ascii_case(column))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(code: &str, message: &str, context: &str) -> Problem {
        Problem { code: code.into(), context: context.into(), ..*Problem::ended(Ended::Refused, message) }
    }

    const CALL: &str = "SELECT \"public\".\"f\"('0'::integer)";
    const INSERT: &str = "INSERT INTO \"public\".\"a b\" (\"x\") VALUES ('0')";
    const AT: &str = "PL/pgSQL function public.f(integer) line 5 at assignment";

    fn signature(p: &Problem, sql: &str) -> Option<String> {
        judge(p, sql, Dialect::Postgres).map(|f| f.signature)
    }

    #[test]
    fn a_mistake_in_a_function_is_a_failure() {
        assert_eq!(signature(&problem("22012", "division by zero", AT), CALL).unwrap(), "division by zero in public.f(integer) line 5");
        assert_eq!(signature(&problem("22012", "division by zero", ""), INSERT).unwrap(), "division by zero in public.a b");
        let undefined = problem("42703", "record \"new\" has no field \"y\"", AT);
        assert!(signature(&undefined, INSERT).unwrap().contains("no field \"y\""));
        assert!(signature(&problem("XX000", "cache lookup failed for type 1234", ""), CALL).unwrap().contains("type _"));
    }

    #[test]
    fn refusing_broken_data_is_not() {
        let raise = "PL/pgSQL function public.f(integer) line 3 at RAISE\nSQL statement \"x\"";
        for (code, context, sql) in [
            // On purpose, also with a code that would count otherwise.
            ("P0001", raise, CALL),
            ("22012", raise, CALL),
            ("23505", AT, CALL),
            ("23502", AT, CALL),
            ("23514", "", INSERT),
            ("42501", AT, CALL),
            // Our own value did not fit the column.
            ("22P02", "", INSERT),
            ("22003", AT, CALL),
            ("P0002", AT, CALL),
        ] {
            assert_eq!(signature(&problem(code, "m", context), sql), None, "{code}");
        }
    }

    #[test]
    fn a_wrong_name_that_we_gave_is_our_mistake() {
        let at = "PL/pgSQL function public.f(text) line 5 at EXECUTE";
        let p = problem("42P01", "relation \"beta\" does not exist", at);
        assert_eq!(signature(&p, "SELECT \"public\".\"f\"('beta'::text)"), None);
        assert!(signature(&p, "SELECT \"public\".\"f\"('other'::text)").is_some());
        assert_eq!(signature(&problem("42703", "column \"\"\" does not exist", at), "SELECT \"public\".\"f\"('\"'::text)"), None);
        // The text of a value became part of a statement.
        assert!(signature(&problem("42601", "syntax error at or near \"beta\"", at), "SELECT \"public\".\"f\"('beta'::text)").is_some());
    }

    #[test]
    fn the_value_is_not_part_of_the_signature() {
        for value in ["a", "", "\"", "a\"b", "a\nb", "1"] {
            let p = problem("22P02", &format!("invalid input syntax for type uuid: \"{value}\""), AT);
            assert_eq!(signature(&p, CALL).unwrap(), "a value cannot be cast in public.f(integer) line 5");
            let p = problem("XX000", &format!("cache lookup failed for \"{value}\" here"), AT);
            assert_eq!(signature(&p, CALL).unwrap(), "cache lookup failed for _ here in public.f(integer) line 5");
        }
    }

    #[test]
    fn a_trigger_that_writes_null_elsewhere_is_a_failure() {
        let mut p = problem("23502", "null value", "SQL statement \"insert\"\nPL/pgSQL function public.log() line 3 at SQL statement");
        (p.table, p.column) = ("audit".into(), "email".into());
        assert_eq!(signature(&p, INSERT).unwrap(), "a trigger writes NULL to audit.email in public.log() line 3");
        p.table = "a b".into();
        assert_eq!(signature(&p, INSERT), None);
    }
}
