//! SQLite databases in a temporary folder. SQLite is part of trimfuzz, so there is nothing to install or start.
use super::db::{literal, name, while_stoppable, Answer, Database, Dialect, Ended, Problem, Session};
use super::schema::{Check, Column, Foreign, Hints, Schema, Table, Unique};
use super::split::split;
use super::values::Type;
use super::Project;
use crate::config::Limits;
use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use rusqlite::ffi;
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const FILE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_ROWS: usize = 1000;
/// How many steps of SQLite's machine go by between two looks at the clock.
const STEPS: i32 = 10_000;

pub struct Template {
    folder: TempDir,
    timeout: Duration,
    memory_mb: u64,
    copies: AtomicU32,
    halted: Arc<AtomicBool>,
    allowed: Vec<String>,
    /// Names of tables that came from `setup`.
    theirs: Vec<String>,
}

impl Template {
    pub fn make(project: &Project, limits: &Limits, stop: &AtomicBool) -> Result<Template> {
        let folder = tempfile::Builder::new().prefix("trimfuzz-").tempdir().context("cannot make a temporary folder")?;
        let mut t = Template {
            folder,
            timeout: Duration::from_secs_f64(limits.timeout),
            memory_mb: limits.memory_mb,
            copies: AtomicU32::new(0),
            halted: Arc::default(),
            allowed: Vec::new(),
            theirs: Vec::new(),
        };
        let (allowed, theirs) = while_stoppable(&t, stop, || t.fill(project, stop))?;
        (t.allowed, t.theirs) = (allowed, theirs);
        Ok(t)
    }

    /// Runs the project's files. Gives the errors that the config allows, and the names of the tables from `setup`.
    fn fill(&self, project: &Project, stop: &AtomicBool) -> Result<(Vec<String>, Vec<String>)> {
        for file in &project.setup {
            if let Some(problem) = self.apply(&file.name, &file.text, stop)? {
                bail!("the setup SQL failed:\n{problem}");
            }
        }
        let theirs = self.schema()?.tables.into_iter().map(|t| t.plain).collect();
        let (mut failed, mut allowed) = (Vec::new(), Vec::new());
        for file in &project.files {
            if let Some(problem) = self.apply(&file.name, &file.text, stop)? {
                if file.may_fail { &mut allowed } else { &mut failed }.push(problem);
            }
        }
        if !failed.is_empty() {
            bail!("{} of {} SQL files failed on SQLite {}:\n{}", failed.len(), project.files.len(), rusqlite::version(), failed.join("\n"));
        }
        Ok((allowed, theirs))
    }

    fn file(&self) -> PathBuf {
        self.folder.path().join("app.db")
    }

    /// Runs one file, and goes on after an error. Gives the first error, and how many came after it.
    fn apply(&self, file: &str, text: &str, stop: &AtomicBool) -> Result<Option<String>> {
        let mut session = self.open(&self.file(), FILE_TIMEOUT)?;
        // Off is what SQLite does unless a program asks otherwise, and what replacing a table in a migration needs.
        session.run("PRAGMA foreign_keys = OFF").map_err(|p| anyhow!("{}", p.describe()))?;
        let mut errors = Vec::new();
        for s in split(text).with_context(|| format!("in {file}"))? {
            if stop.load(Ordering::SeqCst) {
                bail!("stopped");
            }
            if let Err(p) = session.run(&s.text) {
                if p.ended != Ended::Refused {
                    bail!("{file}:{}: {}", s.line, if p.ended == Ended::Disturbed { "stopped".into() } else { p.describe() });
                }
                errors.push(format!("{file}:{}: {}", s.line, p.describe()));
            }
        }
        Ok(super::first_of(errors))
    }

    fn open(&self, path: &Path, timeout: Duration) -> Result<Copy> {
        let mut db = Connection::open(path)?;
        // With this, no file of the project can reach a real database next to it.
        db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        db.execute_batch(&format!("PRAGMA synchronous = OFF; PRAGMA journal_mode = MEMORY; PRAGMA hard_heap_limit = {}; PRAGMA foreign_keys = ON;", self.memory_mb.saturating_mul(1024 * 1024)))?;
        let deadline = Arc::new(Mutex::new(Instant::now()));
        let (halted, until) = (self.halted.clone(), deadline.clone());
        db.progress_handler(STEPS, Some(move || halted.load(Ordering::SeqCst) || until.lock().is_ok_and(|d| Instant::now() >= *d)))?;
        Ok(Copy { db, deadline, timeout, halted: self.halted.clone(), path: None })
    }
}

impl Database for Template {
    fn schema(&self) -> Result<Schema> {
        read(&mut self.open(&self.file(), FILE_TIMEOUT)?, &self.theirs)
    }

    fn copy(&self) -> Result<Box<dyn Session + '_>> {
        let path = self.folder.path().join(format!("copy-{}.db", self.copies.fetch_add(1, Ordering::SeqCst)));
        std::fs::copy(self.file(), &path)?;
        let mut copy = self.open(&path, self.timeout)?;
        copy.path = Some(path);
        Ok(Box::new(copy))
    }

    fn halt(&self) {
        self.halted.store(true, Ordering::SeqCst);
    }

    fn dialect(&self) -> Dialect {
        Dialect::Sqlite
    }

    fn notes(&self) -> Vec<String> {
        std::iter::once(format!("SQLite {}", rusqlite::version())).chain(self.allowed.iter().map(|p| format!("allowed to fail: {}", p.replace('\n', "; ")))).collect()
    }
}

struct Copy {
    db: Connection,
    deadline: Arc<Mutex<Instant>>,
    timeout: Duration,
    halted: Arc<AtomicBool>,
    /// The file to delete afterwards.
    path: Option<PathBuf>,
}

impl Drop for Copy {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            // Windows does not delete an open file. The whole folder goes later in any case.
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Session for Copy {
    fn run(&mut self, sql: &str) -> Result<Answer, Box<Problem>> {
        if let Ok(mut deadline) = self.deadline.lock() {
            *deadline = Instant::now() + self.timeout;
        }
        self.execute(sql).map_err(|e| {
            let mut problem = translate(&e);
            if problem.ended == Ended::Overdue && self.halted.load(Ordering::SeqCst) {
                problem.ended = Ended::Disturbed;
            }
            problem
        })
    }

    fn renew(&mut self) -> Result<()> {
        // There is no connection to lose.
        Ok(())
    }
}

impl Copy {
    fn execute(&self, sql: &str) -> rusqlite::Result<Answer> {
        let mut statement = self.db.prepare(sql)?;
        let width = statement.column_count();
        let mut rows = statement.raw_query();
        let mut answer = Answer::default();
        while let Some(row) = rows.next()? {
            let cells = (0..width).map(|i| {
                Ok(match row.get_ref(i)? {
                    ValueRef::Null => None,
                    ValueRef::Integer(n) => Some(n.to_string()),
                    ValueRef::Real(n) => Some(n.to_string()),
                    ValueRef::Text(b) | ValueRef::Blob(b) => Some(String::from_utf8_lossy(b).into_owned()),
                })
            });
            answer.rows.push(cells.collect::<rusqlite::Result<_>>()?);
            if answer.rows.len() >= MAX_ROWS {
                break;
            }
        }
        answer.changed = self.db.changes();
        Ok(answer)
    }

    fn list(&mut self, sql: &str) -> Result<Vec<Vec<String>>> {
        let answer = self.run(sql).map_err(|p| anyhow!("cannot read the schema: {}", p.describe()))?;
        Ok(answer.rows.into_iter().map(|r| r.into_iter().map(Option::unwrap_or_default).collect()).collect())
    }
}

/// Gives an error the code that Postgres has for it.
fn translate(e: &rusqlite::Error) -> Box<Problem> {
    let (code, message) = match e {
        rusqlite::Error::SqliteFailure(e, message) => (e.extended_code.get(), message.clone().unwrap_or_else(|| e.to_string())),
        rusqlite::Error::SqlInputError { error, msg, .. } => (error.extended_code.get(), msg.clone()),
        other => (ffi::SQLITE_ERROR, other.to_string()),
    };
    let mut p = Problem::ended(Ended::Refused, &message);
    let after = message.split_once("failed: ").map_or("", |(_, a)| a);
    p.code = match code {
        ffi::SQLITE_CONSTRAINT_NOTNULL => {
            let (table, column) = after.split_once('.').unwrap_or((after, ""));
            (p.table, p.column) = (table.into(), column.into());
            "23502"
        }
        ffi::SQLITE_CONSTRAINT_UNIQUE | ffi::SQLITE_CONSTRAINT_PRIMARYKEY | ffi::SQLITE_CONSTRAINT_ROWID => {
            p.constraint = after.into();
            "23505"
        }
        ffi::SQLITE_CONSTRAINT_CHECK => {
            p.constraint = spaced(after);
            "23514"
        }
        ffi::SQLITE_CONSTRAINT_FOREIGNKEY => "23503",
        // What `RAISE` in a trigger gives.
        ffi::SQLITE_CONSTRAINT_TRIGGER => "P0001",
        ffi::SQLITE_NOMEM => "53200",
        c if c & 0xff == ffi::SQLITE_INTERRUPT => {
            p.ended = Ended::Overdue;
            "57014"
        }
        c if [ffi::SQLITE_INTERNAL, ffi::SQLITE_CORRUPT].contains(&(c & 0xff)) => "XX000",
        ffi::SQLITE_ERROR => match message.as_str() {
            m if m.starts_with("no such column") || m.contains("has no column named") => "42703",
            m if m.starts_with("no such table") || m.starts_with("no such view") => "42P01",
            m if m.starts_with("no such function") || m.starts_with("wrong number of arguments") => "42883",
            m if m.starts_with("ambiguous column") => "42702",
            m if m.starts_with("misuse of") => "42803",
            m if m.contains("trigger recursion") => "54001",
            _ => "",
        },
        _ => "",
    }
    .into();
    p
}

fn spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn read(db: &mut Copy, theirs: &[String]) -> Result<Schema> {
    let listed =
        db.list("SELECT l.name, l.type, m.sql FROM pragma_table_list l JOIN sqlite_master m ON m.name = l.name WHERE l.schema = 'main' AND l.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY 1")?;
    let of = |kind: &str| listed.iter().filter(|r| r[1] == kind).collect::<Vec<_>>();
    let mut tables = Vec::new();
    for row in of("table") {
        tables.push(table(db, &row[0], &row[2], !theirs.contains(&row[0]))?);
    }
    for t in 0..tables.len() {
        let foreign = foreign(db, &tables, t)?;
        tables[t].foreign = foreign;
    }
    Ok(Schema { tables, functions: Vec::new(), views: of("view").into_iter().map(|r| name(&r[0])).collect() })
}

fn table(db: &mut Copy, plain: &str, source: &str, own: bool) -> Result<Table> {
    let quoted = literal(plain);
    let mut columns = Vec::new();
    let mut key: Vec<(i64, usize)> = Vec::new();
    for c in db.list(&format!("SELECT name, type, \"notnull\", dflt_value IS NOT NULL, pk, hidden FROM pragma_table_xinfo({quoted}) ORDER BY cid"))? {
        let place: i64 = c[4].parse().unwrap_or(0);
        if place > 0 {
            key.push((place, columns.len()));
        }
        let whole = c[1].eq_ignore_ascii_case("integer");
        columns.push(Column {
            name: name(&c[0]),
            plain: c[0].clone(),
            kind: kind(&c[1]),
            cast: String::new(),
            required: c[2] == "1" || place > 0,
            // The number of the row, unless we give one.
            default: c[3] == "1" || (place > 0 && whole),
            computed: c[5] != "0",
            counted: false,
        });
    }
    key.sort();
    let mut unique = Vec::new();
    let mut add = |columns: Vec<usize>, all: &[Column], primary| {
        let name = columns.iter().map(|i| format!("{plain}.{}", all[*i].plain)).collect::<Vec<_>>().join(", ");
        unique.push(Unique { name, columns, primary });
    };
    if !key.is_empty() {
        add(key.iter().map(|(_, i)| *i).collect(), &columns, true);
    }
    for index in db.list(&format!("SELECT name FROM pragma_index_list({quoted}) WHERE \"unique\" AND origin <> 'pk' ORDER BY name"))? {
        let parts = db.list(&format!("SELECT cid FROM pragma_index_info({}) WHERE cid >= 0 ORDER BY seqno", literal(&index[0])))?;
        add(parts.iter().filter_map(|p| p[0].parse().ok()).collect(), &columns, false);
    }
    let mut hints = Hints::default();
    for trigger in db.list(&format!("SELECT sql FROM sqlite_master WHERE type = 'trigger' AND tbl_name = {quoted}"))? {
        hints.add(Hints::of(&trigger[0]));
    }
    let checks = checks(source, &columns);
    Ok(Table { name: name(plain), plain: plain.into(), own, columns, unique, checks, hints, ..Table::default() })
}

fn foreign(db: &mut Copy, tables: &[Table], t: usize) -> Result<Vec<Foreign>> {
    let mut all: Vec<(String, Foreign)> = Vec::new();
    for r in db.list(&format!("SELECT id, \"table\", \"from\", \"to\" FROM pragma_foreign_key_list({}) ORDER BY id, seq", literal(&tables[t].plain)))? {
        let (Some(parent), Some(from)) = (tables.iter().position(|p| p.plain.eq_ignore_ascii_case(&r[1])), tables[t].column(&r[2])) else { continue };
        if all.last().is_none_or(|(id, _)| *id != r[0]) {
            // SQLite does not say which one it was that a row broke.
            all.push((r[0].clone(), Foreign { name: String::new(), columns: Vec::new(), parent, referenced: Vec::new(), deferrable: true }));
        }
        let (_, last) = all.last_mut().expect("just added");
        // Without a name it is the primary key.
        let to = tables[parent].column(&r[3]).or_else(|| tables[parent].key().and_then(|k| k.columns.get(last.columns.len()).copied()));
        last.columns.push(from);
        last.referenced.extend(to);
    }
    Ok(all.into_iter().map(|(_, f)| f).filter(|f| f.columns.len() == f.referenced.len()).collect())
}

/// SQLite takes nearly any type name, and only parts of it have a meaning.
fn kind(declared: &str) -> Type {
    let d = declared.to_ascii_uppercase();
    let any = |parts: &[&str]| parts.iter().any(|p| d.contains(p));
    match () {
        () if any(&["BOOL"]) => Type::Enum(vec!["0".into(), "1".into()]),
        () if any(&["INT"]) => Type::Int(64),
        () if any(&["JSON"]) => Type::Json,
        () if any(&["CHAR", "CLOB", "TEXT"]) || d.is_empty() || d == "ANY" => Type::Text(None),
        () if any(&["BLOB"]) => Type::Bytes,
        () if any(&["REAL", "FLOA", "DOUB"]) => Type::Number(None),
        () if any(&["DATE", "TIME"]) => Type::Timestamp,
        () => Type::Number(None),
    }
}

static CHECK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(?:\bconstraint\s+["`\[]?(\w+)["`\]]?\s+)?\bcheck\s*\("#).expect("a valid pattern"));

/// The conditions in the text of a `CREATE TABLE`. SQLite lists them nowhere else.
fn checks(source: &str, columns: &[Column]) -> Vec<Check> {
    let found = CHECK.captures_iter(source).map(|c| {
        let from = c.get(0).map_or(0, |m| m.end());
        let condition = &source[from..from + closing(&source[from..])];
        let columns = (0..columns.len()).filter(|i| super::judge::mentions(condition, &columns[*i].plain)).collect();
        Check { name: c.get(1).map_or_else(|| spaced(condition), |n| n.as_str().into()), columns, hints: Hints::of(condition) }
    });
    found.collect()
}

/// Where the parenthesis that is open at the start of this text closes.
fn closing(text: &str) -> usize {
    let (mut depth, mut quote) = (1, None);
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return i;
        }
    }
    text.len()
}
