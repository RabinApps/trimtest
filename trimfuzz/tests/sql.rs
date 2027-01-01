//! trimfuzz must find the mistake in each schema in tests/fixtures/sql, and nothing in those without one.
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

struct Project(TempDir);

impl Project {
    fn new(kind: &str, fixture: &str, more: &str) -> Project {
        let dir = tempfile::tempdir().unwrap();
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sql").join(fixture);
        std::fs::copy(from, dir.path().join("schema.sql")).unwrap();
        let config = format!("[limits]\ntimeout = 3\n[[sql]]\nname = \"db\"\nkind = \"{kind}\"\nmigrations = [\"schema.sql\"]\n{more}\n");
        std::fs::write(dir.path().join("trimfuzz.toml"), config).unwrap();
        Project(dir)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_trimfuzz"));
        c.current_dir(self.0.path()).args(args);
        if !cfg!(target_os = "linux") {
            c.arg("--allow-network");
        }
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn fuzz(&self, seed: &str, time: &str) -> Value {
        let out = self.run(&["fuzz", "--json", "--seed", seed, "--jobs", "2", "--time", time]);
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
        assert_eq!(out.status.code(), Some(i32::from(!failures(&summary[0]).is_empty())), "{}", text(&out));
        summary[0].clone()
    }

    /// Fuzzes until there is a failure of this kind with this signature. A slow computer gets more rounds, each with a
    /// new seed.
    fn finds(&self, kind: &str, signature: &str) -> Value {
        let mut last = Value::Null;
        for seed in ["1", "2", "3", "4", "5", "6"] {
            last = self.fuzz(seed, "5");
            if let Some(f) = failures(&last).iter().find(|f| f["kind"] == kind && f["signature"].as_str().unwrap().contains(signature)) {
                assert_eq!(f["repeats"], true, "{last:#}");
                return f.clone();
            }
        }
        panic!("no {kind} with {signature:?}: {last:#}");
    }

    fn script(&self, failure: &Value) -> String {
        std::fs::read_to_string(self.0.path().join(".trimfuzz/db/failures").join(id(failure)).join("input")).unwrap()
    }

    /// Replays a failure, makes it smaller and replays it again. Gives the statements that are left.
    fn replays_and_shrinks(&self, failure: &Value) -> Vec<String> {
        for _ in 0..2 {
            let replay = self.run(&["replay", "db", id(failure)]);
            assert_eq!(replay.status.code(), Some(1), "{}", text(&replay));
            assert!(text(&replay).contains(failure["signature"].as_str().unwrap()), "{}", text(&replay));
            let shrunk = self.run(&["minimize", "db", id(failure)]);
            assert!(shrunk.status.success(), "{}", text(&shrunk));
        }
        let script = self.script(failure);
        let lines: Vec<String> = script.lines().filter(|l| !l.starts_with("--")).map(str::to_string).collect();
        assert!(lines.first().unwrap() == "BEGIN;" && lines.last().unwrap() == "ROLLBACK;", "{script}");
        lines[1..lines.len() - 1].to_vec()
    }
}

fn failures(summary: &Value) -> &Vec<Value> {
    summary["failures"].as_array().unwrap()
}

fn id(failure: &Value) -> &str {
    failure["id"].as_str().unwrap()
}

fn notes(summary: &Value) -> String {
    summary["notes"].as_array().unwrap().iter().map(|n| n.as_str().unwrap()).collect::<Vec<_>>().join("\n")
}

fn text(o: &Output) -> String {
    format!("{}\n{}\n{}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn a_sound_sqlite_schema_has_no_failures() {
    let p = Project::new("sqlite", "sqlite_clean.sql", "");
    let summary = p.fuzz("1", "6");
    assert!(failures(&summary).is_empty(), "{summary:#}");
    assert!(notes(&summary).contains("4 of 4 tables"), "{summary:#}");
}

#[test]
fn finds_a_sqlite_trigger_that_breaks_on_null() {
    let p = Project::new("sqlite", "sqlite_trigger.sql", "");
    let failure = p.finds("uncaught", "a trigger writes NULL to welcome.email");
    let left = p.replays_and_shrinks(&failure);
    assert!(left.len() == 1 && left[0].starts_with("INSERT INTO \"readers\""), "{left:#?}");
}

#[test]
fn finds_a_sqlite_trigger_that_names_a_missing_table() {
    let p = Project::new("sqlite", "sqlite_stale.sql", "");
    let failure = p.finds("uncaught", "no such table: main.losses");
    // SQLite looks for the table before it looks for the row, so the row is not needed.
    assert_eq!(p.replays_and_shrinks(&failure).len(), 1);
}

#[test]
fn finds_a_sqlite_view_that_never_ends() {
    let p = Project::new("sqlite", "sqlite_endless.sql", "");
    let failure = p.finds("hang", "visits");
    let left = p.replays_and_shrinks(&failure);
    let (select, before) = left.split_last().unwrap();
    assert!(select.contains("SELECT * FROM \"visits\""), "{left:#?}");
    // The view never ends for a plan without steps. Such a row comes from one statement, or from two when it was inserted
    // with steps and then lost them. Neither of those can go.
    let kinds: Vec<&str> = before.iter().map(|l| l.split(' ').next().unwrap()).collect();
    assert!(kinds == ["INSERT"] || kinds == ["INSERT", "UPDATE"], "{left:#?}");
}

#[test]
fn a_migration_that_fails_is_an_error_with_its_place() {
    let p = Project::new("sqlite", "sqlite_clean.sql", "seeds = [\"bad.sql\"]");
    std::fs::write(p.0.path().join("bad.sql"), "SELECT 1;\n\nINSERT INTO nowhere VALUES (1);\nINSERT INTO log (what) VALUES ('later');").unwrap();
    let out = p.run(&["fuzz", "--time", "1"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("bad.sql:3: no such table"), "{}", text(&out));
    let config = p.0.path().join("trimfuzz.toml");
    std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + "may_fail = [\"bad.sql\"]\n").unwrap();
    assert!(notes(&p.fuzz("1", "1")).contains("allowed to fail: bad.sql:3"));
}

#[test]
fn the_project_cannot_reach_another_sqlite_database() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real.db");
    let p = Project::new("sqlite", "sqlite_clean.sql", "seeds = [\"attach.sql\"]");
    std::fs::write(p.0.path().join("attach.sql"), format!("ATTACH '{}' AS real;", real.display())).unwrap();
    let out = p.run(&["fuzz", "--time", "1"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(!real.exists());
}

#[cfg(unix)]
mod postgres {
    use super::*;
    use std::process::Stdio;

    const SUPABASE: &str = "platform = \"supabase\"\n[sql.access.owners]\n";
    const SHOP: &str =
        "[sql.access]\nusers = \"public.people.id\"\nrole = \"app_user\"\nanonymous = \"visitor\"\nsign_in = \"SELECT set_config('app.person', '{user}', true)\"\nowners = { orders = \"person\" }";

    /// Whether there is a server to test with. Without one the test is skipped, or fails where it must not be.
    fn server() -> bool {
        let p = Project::new("postgres", "function.sql", "");
        let out = p.run(&["replay", "db"]);
        let missing = text(&out).contains("found no PostgreSQL server");
        if missing {
            assert!(std::env::var("TRIMFUZZ_REQUIRE_TOOLS").as_deref() != Ok("1"), "{}", text(&out));
            println!("skipped: PostgreSQL is not installed");
        }
        !missing
    }

    #[test]
    fn a_sound_schema_has_no_failures() {
        if !server() {
            return;
        }
        let p = Project::new("postgres", "clean.sql", SHOP);
        let summary = p.fuzz("1", "10");
        assert!(failures(&summary).is_empty(), "{summary:#}");
        for reached in ["8 of 8 tables", "4 of 4 functions", "2 of 2 trigger functions", "14 of 14 ways"] {
            assert!(notes(&summary).contains(reached), "{reached}: {summary:#}");
        }
    }

    #[test]
    fn finds_a_function_that_fails_on_some_values() {
        if !server() {
            return;
        }
        let p = Project::new("postgres", "function.sql", "");
        let failure = p.finds("uncaught", "division by zero in balance(integer) line 9");
        let left = p.replays_and_shrinks(&failure);
        assert!(left.len() == 2 && left[1].starts_with("SELECT \"public\".\"balance\"("), "{left:#?}");
        assert_eq!(p.finds("uncaught", "division by zero")["new"], false, "a second run knows the failure");
    }

    #[test]
    fn finds_triggers_that_break_on_null() {
        if !server() {
            return;
        }
        for (fixture, signature, table) in
            [("trigger.sql", "NOT NULL in tidy_phone() line 5", "customers"), ("trigger_log.sql", "a trigger writes NULL to joined.email in log_member() line 3", "members")]
        {
            let p = Project::new("postgres", fixture, "");
            let failure = p.finds("uncaught", signature);
            let left = p.replays_and_shrinks(&failure);
            // It can also break on a change, and that needs the row first.
            assert!(left.len() <= 3 && left.iter().all(|l| l.contains(&format!(" \"public\".\"{table}\""))), "{left:#?}");
        }
    }

    #[test]
    fn finds_a_function_that_never_ends() {
        if !server() {
            return;
        }
        let p = Project::new("postgres", "runaway.sql", "");
        assert_eq!(p.replays_and_shrinks(&p.finds("hang", "steps(integer,integer)")).len(), 1);
    }

    /// macOS has no limit for the memory of a process.
    #[cfg(target_os = "linux")]
    #[test]
    fn finds_a_function_that_takes_too_much_memory() {
        if !server() {
            return;
        }
        let p = Project::new("postgres", "memory.sql", "limits = { memory_mb = 400 }");
        assert_eq!(p.replays_and_shrinks(&p.finds("memory", "pile(integer)")).len(), 1);
    }

    #[test]
    fn finds_a_crash_of_the_server_and_goes_on() {
        if !server() {
            return;
        }
        let p = Project::new("postgres", "crash.sql", "");
        let failure = p.finds("crash", "the database server crashed in public.break");
        assert_eq!(p.replays_and_shrinks(&failure).len(), 1);
    }

    #[test]
    fn finds_missing_row_level_security() {
        if !server() {
            return;
        }
        let p = Project::new("postgres", "access_missing.sql", &format!("{SUPABASE}notes = \"user_id\"\nprofiles = \"id\""));
        for (who, act) in [
            ("another user", "read rows of"),
            ("another user", "change rows of"),
            ("another user", "delete rows of"),
            ("another user", "add rows for someone else to"),
            ("anyone, without signing in,", "read rows of"),
        ] {
            let failure = p.finds("access", &format!("{who} can {act} public.notes, by user_id"));
            let left = p.replays_and_shrinks(&failure);
            assert!(left.iter().any(|l| l.starts_with("SET LOCAL ROLE")), "{left:#?}");
        }
        assert!(failures(&p.fuzz("9", "3")).iter().all(|f| f["signature"].as_str().unwrap().contains("public.notes")));
    }

    /// The config does not say whose the letters are.
    #[test]
    fn finds_a_wrong_policy_without_being_told_the_owner() {
        if !server() {
            return;
        }
        let p = Project::new("postgres", "access_wrong.sql", "platform = \"supabase\"");
        let failure = p.finds("access", "another user can change rows of public.letters, by user_id, and cannot even see them");
        p.replays_and_shrinks(&failure);
        assert_eq!(failures(&p.fuzz("9", "3")).len(), 1);
    }

    /// A signal also ends a migration that takes for ever.
    #[test]
    fn a_signal_ends_a_migration() {
        if !server() {
            return;
        }
        let p = Project::new("postgres", "runaway.sql", "seeds = [\"slow.sql\"]");
        std::fs::write(p.0.path().join("slow.sql"), "SELECT pg_sleep(200);").unwrap();
        let started = std::time::Instant::now();
        let child = p.command(&["fuzz", "--time", "1"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(5));
        Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
        assert!(started.elapsed().as_secs() < 60 && text(&out).contains("stopped"), "{}", text(&out));
    }

    /// Ctrl-C ends the server too, also while it is busy.
    #[test]
    fn a_signal_ends_the_run_and_the_server() {
        if !server() {
            return;
        }
        let p = Project::new("postgres", "runaway.sql", "limits = { timeout = 60 }");
        let temp = tempfile::tempdir().unwrap();
        // The server runs as another user when the test runs as root.
        std::fs::set_permissions(temp.path(), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        let child = p.command(&["fuzz", "--time", "60"]).env("TMPDIR", temp.path()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(5));
        Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(started.elapsed().as_secs() < 30, "{}", text(&out));
        let processes = Command::new("ps").args(["-axo", "args="]).output().unwrap();
        assert!(!String::from_utf8_lossy(&processes.stdout).contains(temp.path().to_str().unwrap()), "a server is left");
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0, "a folder is left");
    }
}
