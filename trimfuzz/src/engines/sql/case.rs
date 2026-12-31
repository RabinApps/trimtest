//! One run: a short script of rows, changes and calls, in a transaction that is undone at the end.
//!
//! Every statement that the database took is remembered, so that a failure comes with the script that leads to it.
use super::db::{literal, Dialect, Ended, Problem, Session};
use super::judge::judge;
use super::schema::{Foreign, Function, Hints, Returns, Schema, Table};
use super::values::{value, Type, Wish};
use crate::oracle::Failure;
use crate::rng::Rng;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How often a refused row is changed and tried again.
const REPAIRS: usize = 60;
/// How many rows may need each other in a line.
const DEEPEST: usize = 12;
/// Rows of each table that later runs start from.
const KEPT: usize = 16;

pub type Script = Vec<Arc<str>>;

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    /// Left to the database.
    Unset,
    Null,
    Text(String),
}

/// A row that the database took.
#[derive(Debug, Clone)]
pub struct Row {
    pub table: usize,
    pub cells: Vec<Cell>,
    /// The statements that make it and the rows it needs.
    pub script: Script,
}

/// Rows that were taken before, to build on. All connections share it.
pub struct Pool {
    rows: Mutex<Vec<Vec<Arc<Row>>>>,
}

impl Pool {
    pub fn new(tables: usize) -> Pool {
        Pool { rows: Mutex::new(vec![Vec::new(); tables]) }
    }

    fn rows(&self) -> MutexGuard<'_, Vec<Vec<Arc<Row>>>> {
        self.rows.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn size(&self) -> usize {
        self.rows().iter().map(Vec::len).sum()
    }

    pub fn is_empty(&self, table: usize) -> bool {
        self.rows()[table].is_empty()
    }

    pub fn add(&self, row: Row, rng: &mut Rng) {
        let mut rows = self.rows();
        let rows = &mut rows[row.table];
        if rows.len() < KEPT {
            rows.push(Arc::new(row));
        } else {
            let old = rng.below(KEPT);
            rows[old] = Arc::new(row);
        }
    }

    fn pick(&self, table: usize, fits: impl Fn(&Row) -> bool, rng: &mut Rng) -> Option<Arc<Row>> {
        let rows = self.rows();
        let fitting: Vec<&Arc<Row>> = rows[table].iter().filter(|r| fits(r)).collect();
        rng.pick(&fitting).map(|r| Arc::clone(r))
    }

    fn remove(&self, row: &Arc<Row>) {
        self.rows()[row.table].retain(|r| !Arc::ptr_eq(r, row));
    }
}

/// Why a run ended early.
pub enum Halt {
    Failure(Box<Fault>),
    /// The connection cannot be used any more, through no fault of this run.
    Disturbed,
}

pub struct Fault {
    pub failure: Failure,
    pub problem: Box<Problem>,
    pub script: Script,
    pub took: Duration,
}

/// A row that is still being made.
struct Draft {
    table: usize,
    cells: Vec<Cell>,
    /// Cells that must stay as they are.
    pinned: Vec<bool>,
    /// The scripts of the rows that its foreign keys point to.
    needs: Vec<Script>,
}

pub struct Case<'a> {
    pub schema: &'a Schema,
    pub session: &'a mut dyn Session,
    pub dialect: Dialect,
    pub pool: &'a Pool,
    pub rng: &'a mut Rng,
    pub max_len: usize,
    pub script: Script,
    /// The rows that are there now.
    pub here: Vec<Row>,
    pub statements: u64,
    /// Tables that took a new row.
    pub reached: Vec<usize>,
    /// Tables and functions that refused, with what they said.
    pub refused: Vec<(String, String)>,
    /// Functions that gave an answer.
    pub returned: Vec<String>,
    making: Vec<(usize, Vec<Cell>)>,
    deferred: bool,
    /// Rows whose foreign keys were not checked yet.
    unsure: Vec<Row>,
}

impl<'a> Case<'a> {
    pub fn begin(schema: &'a Schema, session: &'a mut dyn Session, dialect: Dialect, pool: &'a Pool, rng: &'a mut Rng, max_len: usize) -> Result<Case<'a>, Halt> {
        session.run("BEGIN").map_err(|_| Halt::Disturbed)?;
        Ok(Case {
            schema,
            session,
            dialect,
            pool,
            rng,
            max_len,
            script: Vec::new(),
            here: Vec::new(),
            statements: 0,
            reached: Vec::new(),
            refused: Vec::new(),
            returned: Vec::new(),
            making: Vec::new(),
            deferred: false,
            unsure: Vec::new(),
        })
    }

    /// Runs what was left for the end of the transaction, and then undoes everything.
    pub fn end(&mut self) -> Result<(), Halt> {
        // SQLite checks them only when a transaction is kept, so there the rows are asked about.
        let sound = match self.dialect {
            Dialect::Postgres => self.step("SET CONSTRAINTS ALL IMMEDIATE".into())?.is_ok(),
            Dialect::Sqlite => self.unsure.is_empty() || self.look("PRAGMA foreign_key_check")?.is_some_and(|broken| broken.is_empty()),
        };
        for row in std::mem::take(&mut self.unsure).into_iter().filter(|_| sound) {
            self.took(row);
        }
        self.quietly("ROLLBACK")
    }

    fn quietly(&mut self, sql: &str) -> Result<(), Halt> {
        self.session.run(sql).map(|_| ()).map_err(|_| Halt::Disturbed)
    }

    /// Runs a statement and remembers it. One that is refused is undone, and the run goes on without it.
    pub fn step(&mut self, sql: String) -> Result<Result<super::db::Answer, Box<Problem>>, Halt> {
        self.quietly("SAVEPOINT s")?;
        self.statements += 1;
        let started = Instant::now();
        let problem = match self.session.run(&sql) {
            Ok(answer) => {
                self.quietly("RELEASE s")?;
                self.script.push(sql.into());
                return Ok(Ok(answer));
            }
            Err(problem) => problem,
        };
        if let Some(failure) = judge(&problem, &sql, self.dialect) {
            let mut script = std::mem::take(&mut self.script);
            script.push(sql.into());
            return Err(Halt::Failure(Box::new(Fault { failure, problem, script, took: started.elapsed() })));
        }
        if problem.ended != Ended::Refused {
            return Err(Halt::Disturbed);
        }
        self.quietly("ROLLBACK TO s")?;
        Ok(Err(problem))
    }

    /// Looks something up, outside of the script.
    pub fn look(&mut self, sql: &str) -> Result<Option<Vec<Vec<Option<String>>>>, Halt> {
        self.quietly("SAVEPOINT s")?;
        let answer = self.session.run(sql);
        self.quietly(if answer.is_ok() { "RELEASE s" } else { "ROLLBACK TO s" })?;
        Ok(answer.ok().map(|a| a.rows))
    }

    fn note(&mut self, about: &str, why: &str) {
        self.refused.push((about.into(), why.lines().next().unwrap_or_default().into()));
    }

    /// Adds a row with these cells, and first the rows that it needs. Gives its place in `here`.
    pub fn make(&mut self, table: usize, fixed: &[(usize, Cell)]) -> Result<Option<usize>, Halt> {
        let t = &self.schema.tables[table];
        if self.making.len() >= DEEPEST {
            return Ok(None);
        }
        let mut draft = self.draft(table, fixed);
        self.making.push((table, draft.cells.clone()));
        let linked = self.link_all(&mut draft);
        self.making.pop();
        if !linked? {
            return Ok(None);
        }
        for _ in 0..REPAIRS {
            let sql = self.insert(t, &draft.cells);
            match self.step(sql.clone())? {
                Ok(_) => {
                    let mut script = Script::new();
                    let own: Arc<str> = sql.into();
                    for s in draft.needs.iter().flatten().chain([&own]) {
                        if !script.contains(s) {
                            script.push(s.clone());
                        }
                    }
                    if self.deferred {
                        // The rows of a circle need each other, so none of them stands alone.
                        script = self.script.clone();
                    }
                    let row = Row { table, cells: draft.cells, script };
                    self.here.push(row.clone());
                    if self.deferred {
                        self.unsure.push(row);
                    } else {
                        self.took(row);
                    }
                    return Ok(Some(self.here.len() - 1));
                }
                Err(problem) => {
                    self.note(&t.plain, &problem.message);
                    if !self.repair(&mut draft, &problem)? {
                        return Ok(None);
                    }
                }
            }
        }
        Ok(None)
    }

    fn took(&mut self, row: Row) {
        self.reached.push(row.table);
        self.pool.add(row, self.rng);
    }

    fn insert(&self, t: &Table, cells: &[Cell]) -> String {
        let set: Vec<usize> = (0..cells.len()).filter(|i| cells[*i] != Cell::Unset).collect();
        if set.is_empty() {
            return format!("INSERT INTO {} DEFAULT VALUES", t.name);
        }
        let names: Vec<&str> = set.iter().map(|i| t.columns[*i].name.as_str()).collect();
        let values: Vec<String> = set.iter().map(|i| self.render(t, *i, &cells[*i])).collect();
        let insist = if set.iter().any(|i| t.columns[*i].counted) { " OVERRIDING SYSTEM VALUE" } else { "" };
        format!("INSERT INTO {} ({}){insist} VALUES ({})", t.name, names.join(", "), values.join(", "))
    }

    pub fn render(&self, t: &Table, column: usize, cell: &Cell) -> String {
        let c = &t.columns[column];
        match cell {
            Cell::Unset => "DEFAULT".into(),
            Cell::Null => "NULL".into(),
            Cell::Text(text) => self.typed(text, &c.kind, &c.cast),
        }
    }

    fn typed(&self, text: &str, kind: &Type, cast: &str) -> String {
        match self.dialect {
            Dialect::Postgres => format!("{}::{cast}", literal(text)),
            Dialect::Sqlite if *kind == Type::Bytes => format!("X{}", literal(text.trim_start_matches("\\x"))),
            Dialect::Sqlite => literal(text),
        }
    }

    fn draft(&mut self, table: usize, fixed: &[(usize, Cell)]) -> Draft {
        let t = &self.schema.tables[table];
        let foreign: Vec<usize> = t.foreign.iter().flat_map(|f| f.columns.iter().copied()).collect();
        let unique: Vec<usize> = t.unique.iter().flat_map(|u| u.columns.iter().copied()).collect();
        // Half of the rows are an earlier one with a few cells changed. That keeps what its conditions ask for.
        let base = if self.rng.below(2) == 0 { self.pool.pick(table, |_| true, self.rng) } else { None };
        let changed: Vec<usize> = (0..self.rng.below(3)).map(|_| self.rng.below(t.columns.len())).collect();
        let cells = (0..t.columns.len()).map(|i| match &base {
            _ if t.columns[i].computed || foreign.contains(&i) => Cell::Unset,
            Some(row) if !unique.contains(&i) && !changed.contains(&i) => row.cells[i].clone(),
            _ => self.fresh(t, i),
        });
        let mut draft = Draft { table, cells: cells.collect(), pinned: vec![false; t.columns.len()], needs: Vec::new() };
        for (i, cell) in fixed {
            draft.cells[*i] = cell.clone();
            draft.pinned[*i] = true;
        }
        draft
    }

    /// A new value for one column.
    fn fresh(&mut self, t: &Table, i: usize) -> Cell {
        let c = &t.columns[i];
        // The key is always ours, so that other rows and a replay can name it.
        let key = t.key().is_some_and(|k| k.columns.contains(&i));
        if c.default && !key && self.rng.below(2) == 0 {
            return Cell::Unset;
        }
        if !c.required && self.rng.below(3) == 0 {
            return Cell::Null;
        }
        let known = !self.pool.is_empty(self.table_index(t));
        let mut hints = t.hints_of(i);
        // What its triggers look for in a document, or compare a text with.
        if c.kind == Type::Json || (known && self.rng.below(4) == 0) {
            hints.push(&t.hints);
        }
        // First something that works, then something unusual.
        let wish = Wish { hints: &hints, awkward: if known { 25 } else { 2 }, max_len: self.max_len };
        match value(&c.kind, &wish, self.rng) {
            Some(text) => Cell::Text(text),
            None if c.default || c.required => Cell::Unset,
            None => Cell::Null,
        }
    }

    fn table_index(&self, t: &Table) -> usize {
        self.schema.tables.iter().position(|o| std::ptr::eq(o, t)).expect("a table of this schema")
    }

    fn link_all(&mut self, draft: &mut Draft) -> Result<bool, Halt> {
        let t = &self.schema.tables[draft.table];
        let mut linked = draft.pinned.clone();
        for f in &t.foreign {
            if !self.link(draft, f, &linked)? {
                self.note(&t.plain, &format!("needs a row of {}", self.schema.tables[f.parent].plain));
                return Ok(false);
            }
            f.columns.iter().for_each(|c| linked[*c] = true);
        }
        Ok(true)
    }

    /// Points a foreign key to a row. `settled` marks the cells that an earlier key or the caller decided.
    fn link(&mut self, draft: &mut Draft, f: &Foreign, settled: &[bool]) -> Result<bool, Halt> {
        let t = &self.schema.tables[draft.table];
        let decided: Vec<(usize, Cell)> = f.columns.iter().zip(&f.referenced).filter(|(c, _)| settled[**c]).map(|(c, r)| (*r, draft.cells[*c].clone())).collect();
        if decided.iter().any(|(_, cell)| *cell == Cell::Null) {
            return Ok(true);
        }
        let optional: Vec<usize> = f.columns.iter().copied().filter(|c| !t.columns[*c].required && !settled[*c]).collect();
        if !optional.is_empty() && self.rng.below(3) == 0 {
            optional.iter().for_each(|c| draft.cells[*c] = Cell::Null);
            return Ok(true);
        }
        let fits = |row: &Row| decided.iter().all(|(r, cell)| row.cells[*r] == *cell) && f.referenced.iter().all(|r| matches!(row.cells[*r], Cell::Text(_)));
        if let Some(parent) = self.parent(draft, f, &decided, fits)? {
            f.columns.iter().zip(&f.referenced).filter(|(c, _)| !settled[**c]).for_each(|(c, r)| draft.cells[*c] = parent.cells[*r].clone());
            draft.needs.push(parent.script);
            return Ok(true);
        }
        // The first row of a tree has nothing above it but itself.
        if f.parent == draft.table && optional.is_empty() {
            for (c, r) in f.columns.iter().zip(&f.referenced) {
                draft.cells[*c] = draft.cells[*r].clone();
            }
            return Ok(true);
        }
        optional.iter().for_each(|c| draft.cells[*c] = Cell::Null);
        Ok(!optional.is_empty())
    }

    /// A row to point to: one that is here, one from earlier, or a new one.
    fn parent(&mut self, draft: &Draft, f: &Foreign, decided: &[(usize, Cell)], fits: impl Fn(&Row) -> bool) -> Result<Option<Row>, Halt> {
        let here: Vec<&Row> = self.here.iter().filter(|r| r.table == f.parent && fits(r)).collect();
        if self.rng.below(4) != 0 {
            if let Some(row) = self.rng.pick(&here) {
                return Ok(Some((*row).clone()));
            }
        }
        if self.rng.below(4) != 0 {
            if let Some(row) = self.pool.pick(f.parent, &fits, self.rng) {
                if let Some(at) = self.adopt(&row)? {
                    return Ok(Some(self.here[at].clone()));
                }
            }
        }
        if f.parent == draft.table {
            return Ok(None);
        }
        // Two tables that need each other: name the row that is still to come.
        if let Some((_, cells)) = self.making.iter().find(|(t, _)| *t == f.parent) {
            let row = Row { table: f.parent, cells: cells.clone(), script: Vec::new() };
            let possible = f.deferrable && fits(&row);
            if possible {
                self.defer()?;
            }
            return Ok(possible.then_some(row));
        }
        Ok(self.make(f.parent, decided)?.map(|at| self.here[at].clone()).filter(|r| fits(r)))
    }

    /// From here on, foreign keys that allow it are checked at the end.
    fn defer(&mut self) -> Result<(), Halt> {
        if !std::mem::replace(&mut self.deferred, true) {
            let sql = if self.dialect == Dialect::Postgres { "SET CONSTRAINTS ALL DEFERRED" } else { "PRAGMA defer_foreign_keys = ON" };
            let _ = self.step(sql.into())?;
        }
        Ok(())
    }

    /// Adds a row of an earlier run again, with all that it needs.
    pub fn adopt(&mut self, row: &Arc<Row>) -> Result<Option<usize>, Halt> {
        let alone = self.script.is_empty();
        for s in &row.script {
            if !self.script.contains(s) && self.step(s.to_string())?.is_err() {
                // It needed something that differs each time, such as a key that the database makes.
                if alone {
                    self.pool.remove(row);
                }
                return Ok(None);
            }
        }
        self.here.push((**row).clone());
        Ok(Some(self.here.len() - 1))
    }

    /// Any earlier row of a table.
    pub fn some_row(&mut self, table: usize) -> Result<Option<usize>, Halt> {
        match self.pool.pick(table, |_| true, self.rng) {
            Some(row) => self.adopt(&row),
            None => Ok(None),
        }
    }

    /// Changes what the database complained about. `false` when nothing can be changed.
    fn repair(&mut self, draft: &mut Draft, p: &Problem) -> Result<bool, Halt> {
        let t = &self.schema.tables[draft.table];
        let free = |c: &usize| !t.columns[*c].computed;
        let columns: Vec<usize> = match p.code.as_str() {
            "23502" => t.column(&p.column).into_iter().collect(),
            "23505" | "23P01" => t.unique.iter().find(|u| u.name == p.constraint).map(|u| u.columns.clone()).unwrap_or_default(),
            "23503" => t.foreign.iter().filter(|f| f.name == p.constraint).flat_map(|f| f.columns.clone()).collect(),
            "23514" => t.checks.iter().find(|c| c.name == p.constraint).map(|c| c.columns.clone()).unwrap_or_default(),
            _ => Vec::new(),
        };
        // It may not say where the problem is.
        let columns: Vec<usize> = if columns.is_empty() { (0..t.columns.len()).filter(free).collect() } else { columns };
        let open: Vec<usize> = columns.iter().copied().filter(|c| !draft.pinned[*c]).collect();
        if open.is_empty() {
            return Ok(false);
        }
        // Not all at once, so that a condition with many parts is met one part at a time.
        for _ in 0..1 + self.rng.below(open.len().min(3)) {
            let c = *self.rng.pick(&open).expect("not empty");
            if let Some(f) = t.foreign.iter().find(|f| f.columns.contains(&c)) {
                let mut settled = draft.pinned.clone();
                // Cells that another key decided stay, or that key would point to nothing.
                t.foreign.iter().filter(|o| !std::ptr::eq(*o, f)).flat_map(|o| &o.columns).for_each(|c| settled[*c] = true);
                self.making.push((draft.table, draft.cells.clone()));
                let linked = self.link(draft, f, &settled);
                self.making.pop();
                linked?;
            } else if self.rng.below(5) == 0 {
                self.copy_cell(draft, c, &columns);
            } else {
                draft.cells[c] = self.fresh(t, c);
                if p.code == "23502" && draft.cells[c] == Cell::Null {
                    draft.cells[c] = Cell::Unset;
                }
            }
        }
        Ok(true)
    }

    /// Conditions such as `slug = lower(name)` ask for the value of another column.
    fn copy_cell(&mut self, draft: &mut Draft, to: usize, from: &[usize]) {
        if let Some(Cell::Text(text)) = self.rng.pick(from).map(|f| draft.cells[*f].clone()) {
            draft.cells[to] = Cell::Text(match self.rng.below(3) {
                0 => text.to_lowercase(),
                1 => text.to_uppercase(),
                _ => text,
            });
        }
    }

    /// The condition that finds a row by its key.
    fn find(&self, row: &Row) -> Option<String> {
        let t = &self.schema.tables[row.table];
        let parts: Option<Vec<String>> = t
            .key()?
            .columns
            .iter()
            .map(|c| match &row.cells[*c] {
                cell @ Cell::Text(_) => Some(format!("{} = {}", t.columns[*c].name, self.render(t, *c, cell))),
                _ => None,
            })
            .collect();
        parts.filter(|p| !p.is_empty()).map(|p| p.join(" AND "))
    }

    /// Changes a few cells of a row that is here.
    pub fn update(&mut self, at: usize) -> Result<(), Halt> {
        let row = self.here[at].clone();
        let t = &self.schema.tables[row.table];
        let Some(place) = self.find(&row) else { return Ok(()) };
        let mut draft = Draft { table: row.table, cells: row.cells, pinned: vec![false; t.columns.len()], needs: Vec::new() };
        let key = t.key().map_or(&[][..], |k| &k.columns);
        let mut set = Vec::new();
        for _ in 0..1 + self.rng.below(3) {
            let c = self.rng.below(t.columns.len());
            // Projects seldom change a key.
            let rare = key.contains(&c) && self.rng.below(8) > 0;
            if t.columns[c].computed || t.columns[c].counted || rare || set.contains(&c) {
                continue;
            }
            if let Some(f) = t.foreign.iter().find(|f| f.columns.contains(&c)) {
                let settled = draft.pinned.clone();
                if self.link(&mut draft, f, &settled)? {
                    set.extend(f.columns.iter().filter(|c| !set.contains(c)).copied().collect::<Vec<_>>());
                }
            } else {
                draft.cells[c] = self.fresh(t, c);
                set.push(c);
            }
        }
        // SQLite has no `SET x = DEFAULT`.
        set.retain(|c| draft.cells[*c] != Cell::Unset);
        if set.is_empty() {
            return Ok(());
        }
        let list: Vec<String> = set.iter().map(|c| format!("{} = {}", t.columns[*c].name, self.render(t, *c, &draft.cells[*c]))).collect();
        if self.step(format!("UPDATE {} SET {} WHERE {place}", t.name, list.join(", ")))?.is_ok() {
            if set.iter().any(|c| key.contains(c)) {
                // Each later change would need this one to find the row, and a failure could not be made shorter.
                self.here.swap_remove(at);
            } else {
                self.here[at].cells = draft.cells;
            }
        }
        Ok(())
    }

    pub fn delete(&mut self, at: usize) -> Result<(), Halt> {
        let row = self.here[at].clone();
        if let Some(place) = self.find(&row) {
            if self.step(format!("DELETE FROM {} WHERE {place}", self.schema.tables[row.table].name))?.is_ok() {
                self.here.swap_remove(at);
            }
        }
        Ok(())
    }

    /// Calls a function with made-up arguments. Gives the code of the error when it refused.
    pub fn call(&mut self, f: &Function) -> Result<Option<String>, Halt> {
        let arguments: Vec<String> = f.arguments.iter().map(|a| self.argument(&a.kind, &a.cast, &f.hints)).collect();
        // Alone first. A value that does not fit its type would look like an error in the function.
        if !arguments.is_empty() && self.look(&format!("SELECT {}", arguments.join(", ")))?.is_none() {
            return Ok(None);
        }
        let last = arguments.len().saturating_sub(1);
        let arguments: Vec<String> = arguments.into_iter().enumerate().map(|(i, a)| if f.variadic && i == last { format!("VARIADIC {a}") } else { a }).collect();
        let call = format!("{}({})", f.name, arguments.join(", "));
        let sql = match f.returns {
            Returns::Value => format!("SELECT {call}"),
            Returns::Rows => format!("SELECT * FROM {call} LIMIT 100"),
            Returns::Nothing => format!("CALL {call}"),
            Returns::Trigger => return Ok(None),
        };
        match self.step(sql)? {
            Ok(_) => {
                self.returned.push(f.id.clone());
                Ok(None)
            }
            Err(p) => {
                self.note(&f.plain, &p.message);
                Ok(Some(p.code))
            }
        }
    }

    fn argument(&mut self, kind: &Type, cast: &str, hints: &Hints) -> String {
        // Most functions are about rows that exist.
        let mut known = Vec::new();
        for row in &self.here {
            let columns = &self.schema.tables[row.table].columns;
            known.extend(row.cells.iter().zip(columns).filter(|(_, c)| c.kind == *kind).filter_map(|(cell, _)| if let Cell::Text(text) = cell { Some(text.clone()) } else { None }));
        }
        let text = match self.rng.below(10) {
            0 => None,
            1..=5 if !known.is_empty() => self.rng.pick(&known).cloned(),
            _ => value(kind, &Wish { hints: &[hints], awkward: 25, max_len: self.max_len }, self.rng),
        };
        text.map_or_else(|| format!("NULL::{cast}"), |t| self.typed(&t, kind, cast))
    }

    /// The columns of a table as text, in the form that we write them.
    pub fn columns_as_text(&self, t: &Table) -> String {
        let column = |c: &super::schema::Column| match self.dialect {
            Dialect::Postgres => format!("{}::text", c.name),
            Dialect::Sqlite if c.kind == Type::Bytes => format!("'\\x' || hex({})", c.name),
            Dialect::Sqlite => format!("CAST({} AS TEXT)", c.name),
        };
        t.columns.iter().map(column).collect::<Vec<_>>().join(", ")
    }

    /// Reads rows that are not ours: from seed data, or made by a trigger.
    pub fn read(&mut self, table: usize, most: usize) -> Result<Vec<Row>, Halt> {
        let t = &self.schema.tables[table];
        let sql = format!("SELECT {} FROM {} LIMIT {most}", self.columns_as_text(t), t.name);
        let script = self.script.clone();
        let rows = self.look(&sql)?.unwrap_or_default();
        Ok(rows
            .into_iter()
            .map(|r| Row { table, cells: r.into_iter().zip(&t.columns).map(|(v, c)| if c.computed { Cell::Unset } else { v.map_or(Cell::Null, Cell::Text) }).collect(), script: script.clone() })
            .collect())
    }
}
