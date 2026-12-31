//! Checks that one user cannot reach the rows of another, as the real roles of the database.
use super::case::{Case, Cell, Fault, Halt};
use super::db::{literal, Ended, Problem};
use super::judge::COMMENT_END;
use super::schema::{Function, Schema};
use super::values::{value, Wish};
use crate::oracle::{Failure, Kind};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::time::Duration;

/// Stands for the key of a user in `sign_in`.
const USER: &str = "{user}";
/// Before a query that must find nothing. What follows it says what it means when it does.
pub const MUST_BE_EMPTY: &str = "-- trimfuzz, must give no rows: ";
/// Before the first statement that `minimize` has to leave alone.
pub const FIXED: &str = "-- trimfuzz, from here on as someone else";

/// The table `[sql.access]` in the config.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Access {
    /// The table of users and its key, such as `public.users.id`.
    pub users: Option<String>,
    /// The database role of someone who is signed in.
    pub role: Option<String>,
    /// The role of someone who is not.
    pub anonymous: Option<String>,
    /// SQL that tells the database who is asking, with `{user}` for the key.
    pub sign_in: Option<String>,
    /// For each table the column that says whose a row is.
    pub owners: BTreeMap<String, String>,
    /// Tables of `owners` whose rows everyone may read.
    pub public: Vec<String>,
}

impl Access {
    /// What every Supabase project has. The project can still say something else.
    pub fn supabase(mut self) -> Access {
        let or = |given: Option<String>, usual: &str| given.or_else(|| Some(usual.to_string()));
        self.users = or(self.users, "auth.users.id");
        self.role = or(self.role, "authenticated");
        self.anonymous = or(self.anonymous, "anon");
        self.sign_in = or(self.sign_in, "SELECT set_config('request.jwt.claims', '{\"sub\": \"{user}\", \"role\": \"authenticated\"}', true)");
        self
    }

    pub fn check(&self) -> Result<()> {
        if self.users.as_deref().is_none_or(|u| u.matches('.').count() < 2) || self.role.is_none() {
            bail!("`access` needs `users`, such as \"public.users.id\", and `role`");
        }
        if self.sign_in.as_deref().is_none_or(|s| !s.contains(USER)) {
            bail!("`access.sign_in` must hold `{USER}`, which stands for the key of a user");
        }
        if let Some(t) = self.public.iter().find(|t| !self.owners.contains_key(*t)) {
            bail!("`access.public` names {t}, which `access.owners` does not have");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Read,
    Change,
    Delete,
    Add,
}

/// One thing to try.
#[derive(Debug, Clone)]
pub struct Probe {
    table: usize,
    owner: usize,
    act: Act,
    /// As someone who is not signed in.
    anonymous: bool,
    /// The config says whose the rows are. Otherwise it is a guess, from the only foreign key to the users.
    stated: bool,
}

/// What the config says, found in the live schema.
pub struct Rules {
    users: usize,
    key: usize,
    role: String,
    anonymous: Option<String>,
    sign_in: String,
    pub probes: Vec<Probe>,
}

/// What a probe that found no failure learned.
pub enum Learned {
    /// It could not be tried, for this reason.
    Nothing(String),
    /// It was tried, and there is nothing to say beyond a failure that it may have given.
    Closed,
    /// It is open, and that may be meant so.
    Open(String),
}

impl Rules {
    pub fn new(access: &Access, schema: &Schema) -> Result<Rules> {
        let (table, column) = access.users.as_deref().and_then(|u| u.rsplit_once('.')).unwrap_or_default();
        let find = |table: &str, column: &str| -> Result<(usize, usize)> {
            // Most tables are in `public`, and most people leave that out.
            let t = schema.tables.iter().position(|t| t.plain == table || t.plain == format!("public.{table}")).with_context(|| format!("`access` names the table {table}, which is not there"))?;
            Ok((t, schema.tables[t].column(column).with_context(|| format!("`access` names the column {table}.{column}, which is not there"))?))
        };
        let (users, key) = find(table, column)?;
        let mut probes = Vec::new();
        let mut add = |table, owner, act, stated| {
            probes.push(Probe { table, owner, act, anonymous: false, stated });
            if access.anonymous.is_some() {
                probes.push(Probe { table, owner, act, anonymous: true, stated });
            }
        };
        let mut stated = Vec::new();
        for (name, column) in &access.owners {
            let (table, owner) = find(name, column)?;
            stated.push(table);
            let read = (!access.public.contains(name)).then_some(Act::Read);
            read.into_iter().chain([Act::Change, Act::Delete, Act::Add]).for_each(|act| add(table, owner, act, true));
        }
        for (i, t) in schema.tables.iter().enumerate().filter(|(i, t)| t.own && !stated.contains(i)) {
            let mut to_users = t.foreign.iter().filter(|f| f.parent == users && f.columns.len() == 1 && f.referenced == [key]);
            // With two of them, only a person can know which one is the owner.
            if let (Some(f), None) = (to_users.next(), to_users.next()) {
                [Act::Read, Act::Change, Act::Delete].into_iter().for_each(|act| add(i, f.columns[0], act, false));
            }
        }
        let role = access.role.clone().unwrap_or_default();
        Ok(Rules { users, key, role, anonymous: access.anonymous.clone(), sign_in: access.sign_in.clone().unwrap_or_default(), probes })
    }

    /// Refuses roles and SQL that do not work, which would make every probe look closed.
    pub fn check(&self, case: &mut Case) -> Result<()> {
        let users = &case.schema.tables[self.users];
        let user = value(&users.columns[self.key].kind, &Wish { hints: &[], awkward: 0, max_len: 100 }, case.rng).unwrap_or_default();
        for sql in [self.sign_in(&user)].into_iter().chain([Some(&self.role), self.anonymous.as_ref()].into_iter().flatten().map(|r| set_role(r))) {
            case.session.run(&sql).map_err(|p| anyhow::anyhow!("`access` does not work: {sql}: {}", p.describe()))?;
            case.session.run("RESET ROLE").map_err(|p| anyhow::anyhow!("{}", p.describe()))?;
        }
        Ok(())
    }

    /// Lets the functions that ask who is there find someone.
    pub fn sign_in_as_someone(&self, case: &mut Case) -> Result<(), Halt> {
        if let Some(at) = case.some_row(self.users)? {
            if let Cell::Text(user) = case.here[at].cells[self.key].clone() {
                let _ = case.step(self.sign_in(&user))?;
            }
        }
        Ok(())
    }

    /// Whether someone who is signed in may call a function.
    pub fn may_call(&self, case: &mut Case, f: &Function) -> Result<bool, Halt> {
        let role = literal(&self.role);
        let sql = format!("SELECT 1 FROM pg_proc WHERE oid = {} AND has_function_privilege({role}, oid, 'EXECUTE') AND has_schema_privilege({role}, pronamespace, 'USAGE')", f.id);
        Ok(case.look(&sql)?.is_some_and(|rows| !rows.is_empty()))
    }

    /// Calls a function with the rights that it has in production. As the owner it would see the rows of everyone, and
    /// a function that trusts the rules of its tables would fail for no reason.
    pub fn call(&self, case: &mut Case, f: &Function) -> Result<(), Halt> {
        let _ = case.step(set_role(&self.role))?;
        let refused = case.call(f)?;
        let _ = case.step("RESET ROLE".into())?;
        // It needs more rights than this role has, so it is there for another one.
        if refused.as_deref() == Some("42501") {
            case.call(f)?;
        }
        Ok(())
    }

    fn sign_in(&self, user: &str) -> String {
        self.sign_in.replace(USER, &user.replace('\'', "''"))
    }

    pub fn describe(&self, schema: &Schema, p: &Probe) -> String {
        let act = match p.act {
            Act::Read => "read rows of",
            Act::Change => "change rows of",
            Act::Delete => "delete rows of",
            Act::Add => "add rows for someone else to",
        };
        format!("{} can {act} {}", if p.anonymous { "anyone, without signing in," } else { "another user" }, schema.tables[p.table].plain)
    }

    /// Tables that anyone can use, as notes. Whether that is meant so, only a person knows.
    pub fn open_tables(&self, case: &mut Case) -> Result<Vec<String>, Halt> {
        let Some(anonymous) = &self.anonymous else { return Ok(Vec::new()) };
        let mut open = Vec::new();
        for t in case.schema.tables.iter().filter(|t| t.own && !t.row_security) {
            let allowed = case.look(&format!("SELECT 1 WHERE has_table_privilege({}, {}, 'SELECT, INSERT, UPDATE, DELETE')", literal(anonymous), literal(&t.name)))?;
            if allowed.is_some_and(|rows| !rows.is_empty()) {
                open.push(t.plain.clone());
            }
        }
        Ok(open)
    }

    pub fn probe(&self, case: &mut Case, p: &Probe) -> Result<Learned, Halt> {
        let schema = case.schema;
        let t = &schema.tables[p.table];
        let mut people = Vec::new();
        for _ in 0..2 {
            match case.make(self.users, &[])?.map(|at| case.here[at].cells[self.key].clone()) {
                Some(Cell::Text(user)) => people.push(user),
                _ => return Ok(Learned::Nothing("no user could be made".into())),
            }
        }
        let (owner, other) = (people[0].clone(), &people[1]);
        let owned = format!("{} = {}", t.columns[p.owner].name, case.render(t, p.owner, &Cell::Text(owner.clone())));
        let theirs = format!("SELECT 1 FROM {} WHERE {owned}", t.name);
        // Triggers ask who is signed in, and note them as the owner. Nothing can take that back for someone anonymous.
        if !p.anonymous {
            let _ = case.step(self.sign_in(&owner))?;
        }
        // A trigger may have made it together with the user.
        if case.look(&theirs)?.is_none_or(|rows| rows.is_empty()) && case.make(p.table, &[(p.owner, Cell::Text(owner))])?.is_none() {
            let why = case.refused.last().map_or("", |(_, why)| why);
            return Ok(Learned::Nothing(format!("no row with an owner could be made: {why}")));
        }
        let role = if p.anonymous { self.anonymous.as_ref().unwrap_or(&self.role) } else { &self.role };
        let Some(attempt) = self.attempt(case, p, role, &owned)? else {
            return Ok(Learned::Closed);
        };
        let before = "CREATE TEMP TABLE trimfuzz_before AS SELECT x.tableoid AS t, x.ctid AS c";
        let _ = case.step(format!("{FIXED}{COMMENT_END}{before} FROM {} x WHERE {owned}", t.name))?;
        if !p.anonymous {
            let _ = case.step(self.sign_in(other))?;
        }
        let _ = case.step(set_role(role))?;
        let means = format!("{}, by {}", self.describe(schema, p), t.columns[p.owner].plain);
        let visible = if p.act == Act::Read && p.stated { return empty(case, &means, &theirs).map(|()| Learned::Closed) } else { case.look(&theirs)?.is_some_and(|rows| !rows.is_empty()) };
        if p.act == Act::Read {
            return Ok(if visible { Learned::Open(self.describe(schema, p)) } else { Learned::Closed });
        }
        if case.step(attempt)?.is_err() {
            return Ok(Learned::Closed);
        }
        let _ = case.step("RESET ROLE".into())?;
        let changed = match p.act {
            Act::Add => theirs,
            // A changed row has a new place in the table.
            _ => format!("SELECT 1 FROM trimfuzz_before b WHERE NOT EXISTS (SELECT 1 FROM {} x WHERE x.tableoid = b.t AND x.ctid = b.c)", t.name),
        };
        if p.stated {
            return empty(case, &means, &changed).map(|()| Learned::Closed);
        }
        // Nobody means others to change what they are not even shown. Anything else may be a choice.
        if !visible {
            return empty(case, &format!("{means}, and cannot even see them"), &changed).map(|()| Learned::Closed);
        }
        let open = case.look(&changed)?.is_some_and(|rows| !rows.is_empty());
        Ok(if open { Learned::Open(self.describe(schema, p)) } else { Learned::Closed })
    }

    /// The statement that must not work. `None` when the role may not even try. None of them has a condition: one would
    /// let the rules for reading hide a hole in the rules for writing.
    fn attempt(&self, case: &mut Case, p: &Probe, role: &str, owned: &str) -> Result<Option<String>, Halt> {
        let t = &case.schema.tables[p.table];
        match p.act {
            Act::Read => Ok(Some(String::new())),
            Act::Delete => Ok(Some(format!("DELETE FROM {}", t.name))),
            Act::Add => {
                // The row that the database just took, once more.
                let insert = case.script.last().filter(|s| s.starts_with(&format!("INSERT INTO {} ", t.name))).map(|s| s.to_string());
                let gone = insert.is_some() && case.step(format!("DELETE FROM {} WHERE {owned}", t.name))?.is_ok();
                Ok(insert.filter(|_| gone))
            }
            Act::Change => {
                let unique: Vec<usize> = t.unique.iter().flat_map(|u| &u.columns).copied().collect();
                let mut open = Vec::new();
                for (i, c) in t.columns.iter().enumerate().filter(|(i, c)| !c.computed && !c.counted && !unique.contains(i)) {
                    let allowed = case.look(&format!("SELECT 1 WHERE has_column_privilege({}, {}, {}, 'UPDATE')", literal(role), literal(&t.name), literal(&c.plain)))?;
                    if allowed.is_some_and(|rows| !rows.is_empty()) {
                        open.push(i);
                    }
                }
                let Some(&c) = case.rng.pick(&open) else { return Ok(None) };
                // The value it already has, so that no condition refuses it.
                let now = case.look(&format!("SELECT {}::text FROM {} WHERE {owned} LIMIT 1", t.columns[c].name, t.name))?;
                let now = now.and_then(|mut rows| rows.pop()).and_then(|mut r| r.pop().flatten()).map_or(Cell::Null, Cell::Text);
                Ok(Some(format!("UPDATE {} SET {} = {}", t.name, t.columns[c].name, case.render(t, c, &now))))
            }
        }
    }
}

fn set_role(role: &str) -> String {
    format!("SET LOCAL ROLE {}", super::db::name(role))
}

fn empty(case: &mut Case, means: &str, sql: &str) -> Result<(), Halt> {
    let found = case.step(format!("{MUST_BE_EMPTY}{means}{COMMENT_END}{sql}"))?.is_ok_and(|a| !a.rows.is_empty());
    if !found {
        return Ok(());
    }
    let (failure, problem) = opened(means);
    Err(Halt::Failure(Box::new(Fault { failure, problem, script: std::mem::take(&mut case.script), took: Duration::ZERO })))
}

/// The failure that a query means when it finds rows that it must not find.
pub fn opened(means: &str) -> (Failure, Box<Problem>) {
    (Failure { kind: Kind::Access, signature: means.into() }, Problem::ended(Ended::Refused, means))
}
