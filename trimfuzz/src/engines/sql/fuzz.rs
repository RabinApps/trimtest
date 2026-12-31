//! The loop: make rows, change them, call functions and try the access rules, until the time is over.
use super::access::{Learned, Probe, Rules};
use super::case::{Case, Fault, Halt, Pool};
use super::db::{while_stoppable, Database, Session};
use super::schema::{Function, Returns, Schema};
use super::*;
use crate::oracle::Kind;
use crate::rng::Rng;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, RwLock};
use std::time::Instant;

/// How often a failure that did not repeat is tried again, when another run shows it.
const TRIES: u32 = 3;
/// Rows of seed data to start from, for each table.
const SEED_ROWS: usize = 20;
/// The connection can be lost through someone else's crash. More often than this in a row means that something is wrong.
const MOST_LOST: u32 = 20;

#[derive(Default)]
struct State {
    found: HashMap<String, Found>,
    tries: HashMap<String, u32>,
    runs: u64,
    statements: u64,
    unconfirmed: u64,
    reached: HashSet<usize>,
    /// What each table and function said when it last refused.
    refused: HashMap<String, String>,
    returned: HashSet<String>,
    ran: HashSet<String>,
    /// For each probe, by its number.
    learned: BTreeMap<usize, Learned>,
    next_slot: Option<Instant>,
}

struct Shared<'a> {
    sql: &'a Sql,
    limits: Limits,
    database: &'a dyn Database,
    schema: &'a Schema,
    /// The project's own tables.
    tables: Vec<usize>,
    functions: Vec<&'a Function>,
    rules: Option<Rules>,
    /// Ids of the functions that someone who is signed in may call.
    callable: HashSet<String>,
    pool: Pool,
    /// Tables that hold rows from the start, so that finding one there says nothing.
    seeded: HashSet<usize>,
    store: Store,
    log: Mutex<BufWriter<File>>,
    state: Mutex<State>,
    /// Held for reading by ordinary runs, and for writing by one that has to be alone on the computer.
    alone: RwLock<()>,
    known: HashSet<String>,
    stop: &'a AtomicBool,
}

pub fn fuzz(sql: &Sql, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary> {
    let database = sql.open(config, stop)?;
    let schema = database.schema()?;
    while_stoppable(&*database, stop, || {
        let store = Store::open(config, &sql.name)?;
        let skipped = |name: &str| sql.skip.iter().any(|s| s == name);
        let mut shared = Shared {
            sql,
            limits: sql.limits(config),
            database: &*database,
            schema: &schema,
            tables: (0..schema.tables.len()).filter(|i| schema.tables[*i].own && !skipped(&schema.tables[*i].plain)).collect(),
            functions: schema.functions.iter().filter(|f| f.returns != Returns::Trigger && !skipped(&f.plain)).collect(),
            rules: sql.access().map(|a| Rules::new(&a, &schema)).transpose()?,
            callable: HashSet::new(),
            pool: Pool::new(schema.tables.len()),
            seeded: HashSet::new(),
            log: Mutex::new(store.log()?),
            known: store.failures()?.into_iter().map(|f| f.id).collect(),
            store,
            state: Mutex::default(),
            alone: RwLock::new(()),
            stop,
        };
        if shared.tables.is_empty() && shared.functions.is_empty() {
            bail!("the migrations made no table and no function");
        }
        let mut notes = database.notes();
        notes.extend(shared.look_around(&mut Rng::new(options.seed))?);
        let started = Instant::now();
        let deadline = started + options.time;
        std::thread::scope(|s| -> Result<()> {
            let shared = &shared;
            let workers: Vec<_> = (0..options.jobs.max(1)).map(|n| s.spawn(move || shared.work(Rng::new(options.seed.wrapping_add(n as u64)), deadline))).collect();
            workers.into_iter().try_for_each(|w| w.join().expect("a worker does not panic"))
        })?;
        lock(&shared.log).flush()?;
        shared.summary(notes, started.elapsed())
    })
}

impl Shared<'_> {
    fn case<'c>(&'c self, session: &'c mut dyn Session, rng: &'c mut Rng) -> Result<Case<'c>, Halt> {
        // A text of the largest size in every column would make each run slow.
        Case::begin(self.schema, session, self.database.dialect(), &self.pool, rng, self.limits.max_input.min(64 * 1024))
    }

    /// Reads the seed data, and checks that the roles work.
    fn look_around(&mut self, rng: &mut Rng) -> Result<Vec<String>> {
        let mut session = self.database.copy()?;
        let mut seeds = Vec::new();
        let mut notes = Vec::new();
        let mut callable = HashSet::new();
        {
            let failed = |_| anyhow::anyhow!("the database went away before the first run");
            let mut case = self.case(&mut *session, rng).map_err(failed)?;
            for table in 0..self.schema.tables.len() {
                seeds.extend(case.read(table, SEED_ROWS).map_err(failed)?);
            }
            if let Some(rules) = &self.rules {
                rules.check(&mut case)?;
                for f in &self.functions {
                    if rules.may_call(&mut case, f).map_err(failed)? {
                        callable.insert(f.id.clone());
                    }
                }
                let open = rules.open_tables(&mut case).map_err(failed)?;
                if !open.is_empty() {
                    notes.push(format!("without row-level security, and open to someone who is not signed in: {}. Check that this is meant so", open.join(", ")));
                }
            }
        }
        self.callable = callable;
        for row in seeds {
            self.seeded.insert(row.table);
            self.pool.add(row, rng);
        }
        Ok(notes)
    }

    fn work(&self, mut rng: Rng, deadline: Instant) -> Result<()> {
        let mut session = self.database.copy()?;
        let mut lost = 0;
        while Instant::now() < deadline && !self.stop.load(Ordering::SeqCst) {
            self.wait_for_slot();
            let ended = {
                let _with_others = self.alone.read().unwrap_or_else(|e| e.into_inner());
                self.run(&mut *session, &mut rng)
            };
            lost = if matches!(ended, Err(Halt::Disturbed)) { lost + 1 } else { 0 };
            if self.stop.load(Ordering::SeqCst) {
                break;
            }
            // What is left of the transaction goes. When even that does not work, the connection is gone.
            let gone = ended.is_err() && session.run("ROLLBACK").is_err();
            if gone {
                session.renew()?;
            }
            if let Err(Halt::Failure(fault)) = ended {
                self.failed(*fault)?;
            }
            if lost > MOST_LOST {
                bail!("the connection to the database is lost again and again");
            }
        }
        lock(&self.state).ran.extend(session.functions_that_ran());
        Ok(())
    }

    /// One run, from an empty transaction to the end of it.
    fn run(&self, session: &mut dyn Session, rng: &mut Rng) -> Result<(), Halt> {
        let started = Instant::now();
        let mut case = self.case(session, rng)?;
        let ended = self.play(&mut case);
        self.learn(&case);
        let script = match &ended {
            Err(Halt::Failure(fault)) => fault.script.clone(),
            _ => std::mem::take(&mut case.script),
        };
        let result = match &ended {
            Ok(()) => "ok".into(),
            Err(Halt::Failure(fault)) => id_of(&fault.failure),
            Err(Halt::Disturbed) => "lost".into(),
        };
        self.note(&script::text(&script), script.last().map_or("", |s| s), &result, started.elapsed());
        ended
    }

    fn play(&self, case: &mut Case) -> Result<(), Halt> {
        let missing: Vec<usize> = self.tables.iter().copied().filter(|t| self.pool.is_empty(*t)).collect();
        let probes = self.rules.as_ref().map_or(0, |r| r.probes.len());
        match case.rng.below(10) {
            0..=3 if !missing.is_empty() => {
                let table = *case.rng.pick(&missing).expect("not empty");
                self.maybe_sign_in(case)?;
                case.make(table, &[])?;
            }
            4..=6 if !self.functions.is_empty() => self.call(case)?,
            7..=8 if probes > 0 => {
                // The next one that was not tried yet, and any of them after that.
                let next = (0..probes).find(|p| !lock(&self.state).learned.contains_key(p));
                let at = next.unwrap_or_else(|| case.rng.below(probes));
                self.probe(case, at)?;
            }
            _ => self.change(case)?,
        }
        if !self.schema.views.is_empty() && case.rng.below(3) == 0 {
            let view = case.rng.pick(&self.schema.views).expect("not empty");
            let _ = case.step(format!("SELECT * FROM {view} LIMIT 100"))?;
        }
        self.notice(case, &missing)?;
        case.end()
    }

    fn change(&self, case: &mut Case) -> Result<(), Halt> {
        let Some(&table) = case.rng.pick(&self.tables) else { return Ok(()) };
        self.maybe_sign_in(case)?;
        case.make(table, &[])?;
        for _ in 0..case.rng.below(5) {
            if case.here.is_empty() {
                return Ok(());
            }
            let at = case.rng.below(case.here.len());
            match case.rng.below(4) {
                0 => case.delete(at)?,
                _ => case.update(at)?,
            }
        }
        Ok(())
    }

    fn call(&self, case: &mut Case) -> Result<(), Halt> {
        for _ in 0..case.rng.below(3).min(self.schema.tables.len()) {
            let table = case.rng.below(self.schema.tables.len());
            case.some_row(table)?;
        }
        self.maybe_sign_in(case)?;
        for _ in 0..1 + case.rng.below(3) {
            let f = *case.rng.pick(&self.functions).expect("there is one");
            match &self.rules {
                Some(rules) if self.callable.contains(&f.id) => rules.call(case, f)?,
                _ => drop(case.call(f)?),
            }
        }
        Ok(())
    }

    fn maybe_sign_in(&self, case: &mut Case) -> Result<(), Halt> {
        match &self.rules {
            Some(rules) if case.rng.below(3) != 0 => rules.sign_in_as_someone(case),
            _ => Ok(()),
        }
    }

    fn probe(&self, case: &mut Case, at: usize) -> Result<(), Halt> {
        let Some(rules) = &self.rules else { return Ok(()) };
        let (learned, ended) = match rules.probe(case, &rules.probes[at]) {
            Ok(learned) => (learned, Ok(())),
            Err(Halt::Failure(fault)) => (Learned::Closed, Err(Halt::Failure(fault))),
            Err(Halt::Disturbed) => return Err(Halt::Disturbed),
        };
        let mut state = lock(&self.state);
        // Once it was tried or seen open, another run cannot take that back.
        match (state.learned.get(&at), &learned) {
            (Some(Learned::Open(_)), _) | (Some(Learned::Closed), Learned::Nothing(_)) => {}
            _ => drop(state.learned.insert(at, learned)),
        }
        ended
    }

    /// Looks for rows that a trigger made in tables that we could not fill ourselves.
    fn notice(&self, case: &mut Case, missing: &[usize]) -> Result<(), Halt> {
        // A script that also changes roles would leave the runs that build on it with the wrong one.
        let plain = !case.script.iter().any(|s| s.contains("SET LOCAL ROLE"));
        if case.script.is_empty() || !plain || case.rng.below(4) != 0 {
            return Ok(());
        }
        for &table in missing {
            if let Some(row) = case.read(table, 1)?.pop() {
                case.reached.push(table);
                case.pool.add(row, case.rng);
            }
        }
        Ok(())
    }

    fn learn(&self, case: &Case) {
        let mut state = lock(&self.state);
        state.runs += 1;
        state.statements += case.statements;
        state.reached.extend(&case.reached);
        state.refused.extend(case.refused.iter().cloned());
        state.returned.extend(case.returned.iter().cloned());
    }

    fn note(&self, script: &str, last: &str, result: &str, took: Duration) {
        let last: String = last.chars().take(300).collect();
        let line = serde_json::json!({ "input": hash(script.as_bytes()), "last": last, "size": script.len(), "result": result, "ms": took.as_millis() as u64 });
        // A full disk shows when the log is closed.
        let _ = writeln!(lock(&self.log), "{line}");
    }

    fn failed(&self, fault: Fault) -> Result<()> {
        let id = id_of(&fault.failure);
        {
            let mut state = lock(&self.state);
            if let Some(found) = state.found.get_mut(&id) {
                found.times += 1;
                return Ok(());
            }
            let tries = state.tries.entry(id.clone()).or_default();
            if *tries >= TRIES {
                return Ok(());
            }
            *tries += 1;
        }
        // Alone, because a busy computer makes a slow statement look like a hang.
        let _alone = self.alone.write().unwrap_or_else(|e| e.into_inner());
        if lock(&self.state).found.contains_key(&id) {
            return Ok(());
        }
        let text = script::text(&fault.script);
        let run = || script::run(&mut *self.database.copy()?, &text, self.database.dialect());
        let mut again = run();
        // Another connection may just have crashed the server.
        for _ in 0..2 {
            if again.is_ok() || self.stop.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
            again = run();
        }
        if self.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let again = again?.filter(|e| e.failure == fault.failure);
        let repeats = again.is_some();
        if !repeats && matches!(fault.failure.kind, Kind::Hang | Kind::Memory) {
            lock(&self.state).unconfirmed += 1;
            return Ok(());
        }
        let saved = self.sql.describe(&again.unwrap_or_else(|| fault.into()), text.len(), repeats);
        let new = !self.known.contains(&id);
        if new {
            self.store.save(&saved, text.as_bytes())?;
        }
        lock(&self.state).found.insert(id, Found { saved, times: 1, new });
        Ok(())
    }

    fn wait_for_slot(&self) {
        let gap = Duration::from_secs_f64(1.0 / f64::from(self.limits.runs_per_second));
        let wait = {
            let mut state = lock(&self.state);
            let now = Instant::now();
            let slot = state.next_slot.map_or(now, |s| s.max(now));
            state.next_slot = Some(slot + gap);
            slot - now
        };
        std::thread::sleep(wait);
    }

    fn summary(self, mut notes: Vec<String>, took: Duration) -> Result<Summary> {
        let state = self.state.into_inner().unwrap_or_else(|e| e.into_inner());
        let why = |name: &str| state.refused.get(name).cloned().unwrap_or_else(|| "no try ended well".into());
        let called = |f: &&&Function| state.returned.contains(&f.id);
        let mut failures: Vec<Found> = state.found.into_values().collect();
        failures.sort_by(|a, b| a.saved.id.cmp(&b.saved.id));
        let missed: Vec<usize> = self.tables.iter().copied().filter(|t| !state.reached.contains(t)).collect();
        let reached = self.tables.len() - missed.len();
        if reached == 0 && !self.functions.iter().any(|f| called(&f)) && failures.is_empty() && !self.stop.load(Ordering::SeqCst) {
            let examples: Vec<String> = missed.iter().take(5).map(|t| &self.schema.tables[*t].plain).map(|t| format!("{t}: {}", why(t))).collect();
            bail!("no table took a row and no function gave an answer, so nothing was tested:\n{}", examples.join("\n"));
        }
        notes.push(format!("{} statements. {reached} of {} tables took a generated row", state.statements, self.tables.len()));
        notes.extend(missed.iter().map(|t| &self.schema.tables[*t].plain).map(|t| format!("not reached: {t}: {}", why(t))));
        let answered = self.functions.iter().filter(called).count();
        if !self.functions.is_empty() {
            notes.push(format!("{answered} of {} functions gave an answer", self.functions.len()));
            notes.extend(self.functions.iter().filter(|f| !called(f)).map(|f| format!("never gave an answer: {}: {}", f.plain, why(&f.plain))));
        }
        let of_triggers: Vec<&Function> = self.schema.functions.iter().filter(|f| f.returns == Returns::Trigger).collect();
        if !of_triggers.is_empty() {
            let silent: Vec<&str> = of_triggers.iter().filter(|f| !state.ran.contains(&f.id)).map(|f| f.plain.as_str()).collect();
            notes.push(format!("{} of {} trigger functions ran", of_triggers.len() - silent.len(), of_triggers.len()));
            if !silent.is_empty() {
                notes.push(format!("never ran: {}", silent.join(", ")));
            }
        }
        if let Some(rules) = &self.rules {
            notes.extend(about_access(rules, self.schema, &state.learned));
        }
        Ok(Summary { target: self.sql.name.clone(), runs: state.runs, corpus: self.pool.size(), seconds: took.as_secs_f64(), unconfirmed: state.unconfirmed, notes, failures, ..Summary::default() })
    }
}

fn about_access(rules: &Rules, schema: &Schema, learned: &BTreeMap<usize, Learned>) -> Vec<String> {
    if rules.probes.is_empty() {
        return vec!["access rules were not tested: no table has a single foreign key to the users. Name the column that says whose a row is in `access.owners`".into()];
    }
    let describe = |p: &Probe| rules.describe(schema, p);
    let (mut tried, mut open, mut untried) = (0, Vec::new(), BTreeSet::new());
    for (i, p) in rules.probes.iter().enumerate() {
        match learned.get(&i) {
            Some(Learned::Nothing(why)) => drop(untried.insert(format!("not tried whether {}: {why}", describe(p)))),
            Some(Learned::Closed) => tried += 1,
            Some(Learned::Open(what)) => {
                tried += 1;
                open.push(format!("maybe meant so: {what}. If not, name the table in `access.owners`"));
            }
            None => drop(untried.insert(format!("not tried whether {}: the time was over", describe(p)))),
        }
    }
    let mut notes = vec![format!("{tried} of {} ways to reach the rows of someone else tried", rules.probes.len())];
    notes.extend(open);
    notes.extend(untried);
    notes
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
