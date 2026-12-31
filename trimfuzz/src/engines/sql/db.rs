//! What the two kinds of database have in common, as the rest of this engine sees them.
use super::schema::Schema;
use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Debug, Default)]
pub struct Answer {
    pub rows: Vec<Vec<Option<String>>>,
    /// Rows that the statement changed.
    pub changed: u64,
}

/// How a statement that did not succeed ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The database answered with an error.
    Refused,
    /// It ran for too long.
    Overdue,
    /// The connection was lost while it ran.
    Lost,
    /// Something else ended it: a crash in another connection, or the end of our run.
    Disturbed,
}

/// An error from the database. The codes are those of Postgres; those of SQLite are translated.
#[derive(Debug, Clone)]
pub struct Problem {
    pub ended: Ended,
    pub code: String,
    pub message: String,
    pub detail: String,
    /// The functions that were running, the innermost first.
    pub context: String,
    pub table: String,
    pub column: String,
    pub constraint: String,
}

impl Problem {
    pub fn ended(ended: Ended, message: &str) -> Box<Problem> {
        let empty = String::new;
        Box::new(Problem { ended, code: empty(), message: message.into(), detail: empty(), context: empty(), table: empty(), column: empty(), constraint: empty() })
    }

    pub fn describe(&self) -> String {
        let code = if self.code.is_empty() { String::new() } else { format!(" (SQLSTATE {})", self.code) };
        // Endless recursion gives thousands of lines that say the same.
        let context: Vec<&str> = self.context.lines().take(12).collect();
        [format!("{}{code}", self.message), self.detail.trim_end().to_string(), context.join("\n")].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n")
    }
}

/// A connection to a copy of the application's database that nothing else uses.
pub trait Session {
    fn run(&mut self, sql: &str) -> Result<Answer, Box<Problem>>;

    /// Connects again after the connection was lost, or after a statement had to be killed.
    fn renew(&mut self) -> Result<()>;

    /// The ids of the functions that ran in this copy, also those that a trigger started.
    fn functions_that_ran(&mut self) -> Vec<String> {
        Vec::new()
    }
}

/// A database with the application's schema in it, of which copies can be made.
pub trait Database: Sync {
    fn schema(&self) -> Result<Schema>;

    /// Makes a copy, without anything that earlier copies were filled with.
    fn copy(&self) -> Result<Box<dyn Session + '_>>;

    /// Ends every statement that runs, because someone asked us to stop.
    fn halt(&self);

    fn dialect(&self) -> Dialect;

    /// What a person should know about how it was made.
    fn notes(&self) -> Vec<String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Sqlite,
}

/// A name, written so that it can stand in a statement whatever it holds.
pub fn name(plain: &str) -> String {
    format!("\"{}\"", plain.replace('"', "\"\""))
}

pub fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\0', "").replace('\'', "''"))
}

/// Does some work, and ends every statement of it as soon as someone asks us to stop.
pub fn while_stoppable<T>(database: &dyn Database, stop: &AtomicBool, work: impl FnOnce() -> T) -> T {
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::SeqCst) {
                if stop.load(Ordering::SeqCst) {
                    return database.halt();
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        });
        // Also when the work panics, or the thread above would never end.
        let _done = Finished(&done);
        work()
    })
}

struct Finished<'a>(&'a AtomicBool);

impl Drop for Finished<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
