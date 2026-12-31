//! A saved failure: a file of SQL that psql and sqlite3 can run too, in a database with the project's schema.
use super::access::{opened, FIXED, MUST_BE_EMPTY};
use super::case::{Fault, Script};
use super::db::{Database, Dialect, Ended, Problem, Session};
use super::judge::{judge, COMMENT_END};
use super::split::{split, Statement};
use crate::minimize::minimize;
use crate::oracle::Failure;
use anyhow::{bail, Result};
use regex::Regex;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// A script that failed.
pub struct Ending {
    pub failure: Failure,
    pub problem: Box<Problem>,
    pub took: Duration,
}

impl From<Fault> for Ending {
    fn from(f: Fault) -> Ending {
        Ending { failure: f.failure, problem: f.problem, took: f.took }
    }
}

pub fn text(script: &Script) -> String {
    let statements: String = script.iter().map(|s| format!("{s};\n")).collect();
    // Nothing of it stays, so that it can be run again.
    format!("BEGIN;\n{statements}ROLLBACK;\n")
}

/// Runs a saved script up to its first error. Gives the failure that the error is, if it is one.
pub fn run(session: &mut dyn Session, text: &str, dialect: Dialect) -> Result<Option<Ending>> {
    let ended = run_all(session, &split(text)?, dialect);
    if session.run("ROLLBACK").is_err_and(|p| p.ended != Ended::Refused) {
        session.renew()?;
    }
    ended
}

fn run_all(session: &mut dyn Session, statements: &[Statement], dialect: Dialect) -> Result<Option<Ending>> {
    for s in statements {
        let started = Instant::now();
        let ending = match session.run(&s.text) {
            Ok(answer) => match s.comment.strip_prefix(MUST_BE_EMPTY) {
                Some(means) if !answer.rows.is_empty() => Some(opened(means.trim_end().trim_end_matches(COMMENT_END.trim_end()))),
                _ => continue,
            },
            Err(p) if p.ended == Ended::Disturbed => bail!("stopped"),
            Err(p) => judge(&p, &s.text, dialect).map(|f| (f, p)),
        };
        return Ok(ending.map(|(failure, problem)| Ending { failure, problem, took: started.elapsed() }));
    }
    Ok(None)
}

/// Drops the statements that the failure does not need, and shortens long values. `None` when it does not fail at all.
pub fn shrink(database: &dyn Database, before: &str, failure: &Failure, time: Duration) -> Result<Option<String>> {
    let deadline = Instant::now() + time;
    let mut session = database.copy()?;
    let mut fails = |script: &Script| Ok::<_, anyhow::Error>(run(&mut *session, &text(script), database.dialect())?.is_some_and(|e| e.failure == *failure));
    let all: Script = split(before)?.iter().filter(|s| !matches!(s.text.as_str(), "BEGIN" | "ROLLBACK")).map(|s| format!("{}{}", s.comment, s.text).into()).collect();
    if !fails(&all)? {
        return Ok(None);
    }
    // The last statement is the one that fails. In a check of access, everything from the change of role on belongs to it:
    // without that change the owner of the database would be asking, who may do anything.
    let keep = all.iter().position(|s| s.starts_with(FIXED)).unwrap_or(all.len().saturating_sub(1));
    let end = all[keep..].to_vec();
    let start = minimize(all[..keep].to_vec(), deadline, |start| fails(&[start, &end].concat()))?;
    let mut script = [start, end].concat();
    for i in 0..script.len() {
        while Instant::now() < deadline {
            let Some(shorter) = shorten(&script[i]) else { break };
            let changed: Script = script.iter().enumerate().map(|(n, s)| if n == i { shorter.as_str().into() } else { s.clone() }).collect();
            if !fails(&changed)? {
                break;
            }
            script = changed;
        }
    }
    Ok(Some(text(&script)))
}

static STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new("'((?:[^']|'')*)'").expect("a valid pattern"));

/// The statement with its longest value cut in half. `None` when none is long.
fn shorten(sql: &str) -> Option<String> {
    let longest = STRING.captures_iter(sql).filter_map(|c| c.get(1)).max_by_key(|m| m.len()).filter(|m| m.len() > 40)?;
    let text = longest.as_str().replace("''", "'");
    let half: String = text.chars().take(text.chars().count() / 2).collect();
    Some(format!("{}{}{}", &sql[..longest.start()], half.replace('\'', "''"), &sql[longest.end()..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortens_the_longest_value_and_keeps_its_quotes_whole() {
        let sql = format!("INSERT INTO a VALUES ('b', '{}')", "''".repeat(30));
        assert_eq!(shorten(&sql).unwrap(), format!("INSERT INTO a VALUES ('b', '{}')", "''".repeat(15)));
        assert_eq!(shorten("SELECT 'short'"), None);
    }

    #[test]
    fn a_script_keeps_its_comments_with_their_statements() {
        let script: Script = vec!["INSERT INTO a VALUES ('x;y')".into(), format!("{MUST_BE_EMPTY}why{COMMENT_END}SELECT 1").into()];
        let back = split(&text(&script)).unwrap();
        assert_eq!(back.len(), 4);
        assert_eq!(back[1].text, "INSERT INTO a VALUES ('x;y')");
        assert!(back[2].comment.starts_with(MUST_BE_EMPTY) && back[2].text == "SELECT 1");
    }
}
