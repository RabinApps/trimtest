//! SQL / PostgreSQL adapter (pgTAP via `pg_prove`, plain `psql` scripts), end to end: build a tiny repo, record,
//! edit, and assert exactly which tests are selected. The real-tool test at the bottom runs `trimtest run` against a
//! live database and skips itself when `psql` or the connection is missing (`TRIMTEST_PSQL_BIN` names a directory to
//! add to PATH; the connection comes from the usual `PG*` variables).
mod common;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trimtest"))
}

fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

fn repo(files: &[(&str, &str)]) -> TempDir {
    let d = tempfile::tempdir().unwrap();
    for (p, c) in files {
        write(d.path(), p, c);
    }
    let out = bin().arg("--root").arg(d.path()).arg("record").output().unwrap();
    assert!(out.status.success(), "record failed: {}", String::from_utf8_lossy(&out.stderr));
    d
}

fn selected(d: &TempDir) -> BTreeSet<String> {
    let out = bin().arg("--root").arg(d.path()).args(["select", "--paths"]).output().unwrap();
    assert!(out.status.success(), "select failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(String::from).collect()
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn dry_run(d: &TempDir) -> String {
    let out = bin().arg("--root").arg(d.path()).args(["run", "--full", "--dry-run"]).output().unwrap();
    assert!(out.status.success(), "run --dry-run failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).to_string()
}

const USERS: &str = "create table users (id int primary key, name text);\n";
const GREET: &str = "create or replace function greet(u text) returns text language sql as $$ select 'hi ' || u $$;\n";
const ORDERS: &str = "create table orders (id int primary key, user_id int references users(id));\n";

fn pgtap(body: &str) -> String {
    format!("begin;\nselect plan(1);\n{body}\nselect * from finish();\nrollback;\n")
}

fn pgtap_repo() -> TempDir {
    repo(&[
        ("sql/users.sql", USERS),
        ("sql/greet.sql", GREET),
        ("sql/orders.sql", ORDERS),
        ("test/users_test.sql", &pgtap("select has_table('users');")),
        ("test/greet_test.sql", &pgtap("select is(greet('bob'), 'hi bob');")),
        ("test/orders_test.sql", &pgtap("select has_table('orders');")),
    ])
}

#[test]
fn sql_selects_through_object_references() {
    let d = pgtap_repo();
    assert_eq!(selected(&d), set(&[]), "unchanged tree selects nothing");
    write(d.path(), "sql/users.sql", "create table users (id int primary key, name text, email text);\n");
    assert_eq!(
        selected(&d),
        set(&["test/users_test.sql", "test/orders_test.sql"]),
        "orders has a foreign key to users, greet is unrelated"
    );
}

#[test]
fn sql_function_change_selects_only_its_callers() {
    let d = pgtap_repo();
    write(d.path(), "sql/greet.sql", "create or replace function greet(u text) returns text language sql as $$ select 'hello ' || u $$;\n");
    assert_eq!(selected(&d), set(&["test/greet_test.sql"]));
}

#[test]
fn sql_comment_and_format_edits_select_nothing() {
    let d = pgtap_repo();
    write(d.path(), "sql/users.sql", "-- the users table\n/* block\n   comment */\ncreate  table users (\n    id int primary key,   -- pk\n    name text\n);\n");
    assert_eq!(selected(&d), set(&[]));
}

#[test]
fn sql_dollar_quoted_bodies_are_content_not_comments() {
    let d = pgtap_repo();
    // `--` inside a dollar-quoted body is part of the function: changing what follows it is a behaviour change.
    write(d.path(), "sql/greet.sql", "create or replace function greet(u text) returns text language sql as $$ select 'hi ' || u -- x\n || '!' $$;\n");
    assert_eq!(selected(&d), set(&["test/greet_test.sql"]));
}

#[test]
fn sql_psql_include_selects_the_includer() {
    let d = repo(&[
        ("sql/lib.sql", "select 1;\n"),
        ("sql/other.sql", "select 2;\n"),
        ("test/a_test.sql", &pgtap("\\i sql/lib.sql\nselect ok(true);")),
        ("test/b_test.sql", &pgtap("select ok(true);")),
    ]);
    write(d.path(), "sql/lib.sql", "select 11;\n");
    assert_eq!(selected(&d), set(&["test/a_test.sql"]), "only the test that \\i-includes lib.sql");
    let d = repo(&[
        ("sql/lib.sql", "select 1;\n"),
        ("test/a_test.sql", &pgtap("\\ir ../sql/lib.sql\nselect ok(true);")),
        ("test/b_test.sql", &pgtap("select ok(true);")),
    ]);
    write(d.path(), "sql/lib.sql", "select 11;\n");
    assert_eq!(selected(&d), set(&["test/a_test.sql"]), "\\ir is relative to the including file");
}

#[test]
fn sql_dynamic_sql_in_a_function_makes_its_callers_depend_on_everything() {
    let d = repo(&[
        ("sql/users.sql", USERS),
        ("sql/dyn.sql", "create function run_it(t text) returns void language plpgsql as $$ begin execute format('delete from %I', t); end $$;\n"),
        ("test/run_test.sql", &pgtap("select lives_ok($$select run_it('users')$$);")),
        ("test/other_test.sql", &pgtap("select ok(true);")),
    ]);
    write(d.path(), "sql/users.sql", "create table users (id int);\n");
    assert_eq!(selected(&d), set(&["test/run_test.sql"]), "the computed table name could be any object");
}

#[test]
fn sql_computed_include_in_a_test_depends_on_everything() {
    let d = repo(&[
        ("sql/users.sql", USERS),
        ("test/dyn_test.sql", &pgtap("\\set f sql/users.sql\n\\i :f\nselect ok(true);")),
        ("test/other_test.sql", &pgtap("select ok(true);")),
    ]);
    write(d.path(), "sql/users.sql", "create table users (id int, x int);\n");
    assert_eq!(selected(&d), set(&["test/dyn_test.sql"]));
}

#[test]
fn sql_migrations_and_sqitch_plan_run_everything() {
    let d = pgtap_repo_with_migrations();
    write(d.path(), "migrations/002_more.sql", "alter table users add column x int;\n");
    assert_eq!(selected(&d).len(), 3, "a migration is a full-run trigger");
    let d = pgtap_repo_with_migrations();
    write(d.path(), "sqitch.plan", "%syntax-version=1.0.0\nusers 2024-01-01T00:00:00Z a <a@b> # x\n");
    assert_eq!(selected(&d).len(), 3, "sqitch.plan is a full-run trigger");
}

fn pgtap_repo_with_migrations() -> TempDir {
    repo(&[
        ("migrations/001_init.sql", USERS),
        ("sql/users.sql", USERS),
        ("test/users_test.sql", &pgtap("select has_table('users');")),
        ("test/greet_test.sql", &pgtap("select ok(true);")),
        ("test/orders_test.sql", &pgtap("select ok(true);")),
    ])
}

#[test]
fn sql_rolled_back_tests_do_not_depend_on_each_other() {
    // Every pgTAP test creates the extension; a test that runs in a transaction it rolls back leaves nothing behind,
    // so one test must never be linked to another through it (answer.sql -> answer_test -> other_test).
    let t = |inc: &str| format!("begin;\ncreate extension if not exists pgtap;\n\\ir ../sql/{inc}.sql\nselect plan(1);\nselect ok(true);\nselect * from finish();\nrollback;\n");
    let d = repo(&[
        ("sql/answer.sql", "create function answer() returns int language sql as $$ select 42 $$;\n"),
        ("sql/other.sql", "create function other() returns int language sql as $$ select 1 $$;\n"),
        ("test/answer_test.sql", &t("answer")),
        ("test/other_test.sql", &t("other")),
    ]);
    write(d.path(), "sql/answer.sql", "create function answer() returns int language sql as $$ select 41 $$;\n");
    assert_eq!(selected(&d), set(&["test/answer_test.sql"]));
}

#[test]
fn sql_a_test_that_commits_its_objects_still_feeds_the_tests_that_use_them() {
    // No rollback: what the script creates persists, so a test that names it depends on this script.
    let d = repo(&[
        ("sql/users.sql", USERS),
        ("test/a_test.sql", "create table fixture_rows (id int);\nselect plan(1);\nselect ok(true);\nselect * from finish();\n"),
        ("test/b_test.sql", &pgtap("select has_table('fixture_rows');")),
        ("test/c_test.sql", &pgtap("select ok(true);")),
    ]);
    write(d.path(), "test/a_test.sql", "create table fixture_rows (id int, x int);\nselect plan(1);\nselect ok(true);\nselect * from finish();\n");
    assert_eq!(selected(&d), set(&["test/a_test.sql", "test/b_test.sql"]));
}

#[test]
fn sql_new_test_file_is_selected() {
    let d = pgtap_repo();
    write(d.path(), "test/new_test.sql", &pgtap("select ok(true);"));
    assert_eq!(selected(&d), set(&["test/new_test.sql"]));
}

#[test]
fn sql_data_file_read_by_another_projects_tests_still_selects_them() {
    // `db/seed.sql` belongs to the SQL project, but a Python test reads it too: the SQL adapter owning the file
    // must not hide it from the generic "test mentions this file name" rule, or that test would be missed.
    let d = repo(&[
        ("pyproject.toml", "[project]\nname = \"app\"\n"),
        ("tests/test_db.py", "def test_seed():\n    assert open('db/seed.sql').read()\n"),
        ("db/seed.sql", "insert into items values (1);\n"),
        ("db/test/items_test.sql", &pgtap("select ok(true);")),
    ]);
    write(d.path(), "db/seed.sql", "insert into items values (2);\n");
    assert!(selected(&d).contains("tests/test_db.py"), "got {:?}", selected(&d));
}

#[test]
fn sql_dry_run_builds_pg_prove_and_psql_commands() {
    let d = repo(&[
        ("sql/users.sql", USERS),
        ("test/users_test.sql", &pgtap("select has_table('users');")),
        ("test/plain_test.sql", "\\set ON_ERROR_STOP on\nselect 1/1;\n"),
    ]);
    let out = dry_run(&d);
    assert!(out.contains("pg_prove") && out.contains("test/users_test.sql"), "pgTAP files go to pg_prove:\n{out}");
    assert!(out.contains("psql") && out.contains("ON_ERROR_STOP=1") && out.contains("test/plain_test.sql"), "plain scripts go to psql:\n{out}");
    assert!(!out.contains("pg_prove test/plain_test.sql"), "{out}");
}

#[test]
fn sql_runner_config_prefixes_the_commands() {
    let d = repo(&[
        ("trimtest.toml", "[runner]\nsql = \"docker compose exec -T db\"\n"),
        ("sql/users.sql", USERS),
        ("test/users_test.sql", &pgtap("select has_table('users');")),
    ]);
    let out = dry_run(&d);
    assert!(out.contains("docker compose exec -T db pg_prove"), "{out}");
}

#[test]
fn sql_project_kind_forces_detection_of_plain_scripts() {
    let d = repo(&[
        ("trimtest.toml", "[[project]]\nkind = \"sql\"\ndir = \"db\"\n"),
        ("pyproject.toml", "[project]\nname = \"app\"\n"),
        ("db/schema.sql", "create table t (id int);\n"),
        ("db/tests/t_check.sql", "select 1;\n"),
    ]);
    // Without the forced kind the plain script (no pgTAP, no test-looking name) would not make a project.
    let out = dry_run(&d);
    assert!(out.contains("psql"), "{out}");
}

// ---- real tools

fn path_with(var: &str) -> Option<std::ffi::OsString> {
    let extra = std::env::var_os(var)?;
    let mut paths = vec![std::path::PathBuf::from(extra)];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    std::env::join_paths(paths).ok()
}

/// Can `psql` reach a database with the connection the environment describes?
fn psql_ready(path: &std::ffi::OsString) -> bool {
    Command::new("psql").env("PATH", path).args(["-X", "-qtAc", "select 1"]).output().map(|o| o.status.success()).unwrap_or(false)
}

#[test]
fn sql_real_psql_run_fails_on_a_broken_function_and_passes_when_fixed() {
    let Some(path) = path_with("TRIMTEST_PSQL_BIN") else {
        common::skip_or_fail("psql", "TRIMTEST_PSQL_BIN is not set");
        return;
    };
    if !psql_ready(&path) {
        common::skip_or_fail("psql", "psql cannot connect (set PGHOST/PGDATABASE/...)");
        return;
    }
    let d = repo(&[
        ("trimtest.toml", "[[project]]\nkind = \"sql\"\ndir = \"\"\n"),
        ("sql/answer.sql", "create or replace function pg_temp.answer() returns int language sql as $$ select 42 $$;\n"),
        ("test/answer_test.sql", "\\ir ../sql/answer.sql\ndo $$ begin if pg_temp.answer() <> 42 then raise exception 'wrong answer'; end if; end $$;\n"),
    ]);
    let run = |d: &TempDir| bin().arg("--root").arg(d.path()).env("PATH", &path).arg("run").output().unwrap();
    write(d.path(), "sql/answer.sql", "create or replace function pg_temp.answer() returns int language sql as $$ select 41 $$;\n");
    assert_eq!(selected(&d), set(&["test/answer_test.sql"]));
    let out = run(&d);
    assert_eq!(out.status.code(), Some(1), "a failing script fails the run: {}", String::from_utf8_lossy(&out.stdout));
    write(d.path(), "sql/answer.sql", "create or replace function pg_temp.answer() returns int language sql as $$ select 42 $$;\n");
    let out = run(&d);
    assert!(out.status.success(), "fixed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// `pg_prove` on PATH (via `TRIMTEST_PGPROVE_BIN`, a directory) and a database with the pgTAP extension available.
fn pgtap_ready(path: &std::ffi::OsString) -> bool {
    let has_tool = Command::new("pg_prove").env("PATH", path).arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
    let has_ext = Command::new("psql")
        .env("PATH", path)
        .args(["-X", "-qtAc", "select 1 from pg_available_extensions where name = 'pgtap'"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
        .unwrap_or(false);
    has_tool && has_ext
}

#[test]
fn sql_real_pg_prove_and_psql_run_together_and_report_failures() {
    let Some(path) = path_with("TRIMTEST_PGPROVE_BIN") else {
        common::skip_or_fail("pgprove", "TRIMTEST_PGPROVE_BIN is not set");
        return;
    };
    if !psql_ready(&path) || !pgtap_ready(&path) {
        common::skip_or_fail("pgprove", "pg_prove, psql, a database or the pgTAP extension is missing");
        return;
    }
    let answer = |n: i32| format!("create function answer() returns int language sql as $$ select {n} $$;\n");
    let d = repo(&[
        ("sql/answer.sql", &answer(42)),
        ("sql/other.sql", "create function other() returns int language sql as $$ select 1 $$;\n"),
        (
            "test/answer_test.sql",
            "begin;\ncreate extension if not exists pgtap;\n\\ir ../sql/answer.sql\nselect plan(1);\nselect is(answer(), 42, 'the answer');\nselect * from finish();\nrollback;\n",
        ),
        ("test/plain_test.sql", "begin;\n\\ir ../sql/answer.sql\ndo $$ begin assert answer() = 42, 'plain answer'; end $$;\nrollback;\n"),
        (
            "test/other_test.sql",
            "begin;\ncreate extension if not exists pgtap;\n\\ir ../sql/other.sql\nselect plan(1);\nselect is(other(), 1, 'other');\nselect * from finish();\nrollback;\n",
        ),
    ]);
    let run = |d: &TempDir| bin().arg("--root").arg(d.path()).env("PATH", &path).arg("run").output().unwrap();
    let all = bin().arg("--root").arg(d.path()).env("PATH", &path).args(["run", "--full"]).output().unwrap();
    assert!(all.status.success(), "the clean tree passes: {}{}", String::from_utf8_lossy(&all.stdout), String::from_utf8_lossy(&all.stderr));

    write(d.path(), "sql/answer.sql", &answer(41));
    assert_eq!(selected(&d), set(&["test/answer_test.sql", "test/plain_test.sql"]), "other_test does not include answer.sql");
    let out = run(&d);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "a failing pgTAP assertion and a failing plain script both fail the run:\n{text}");
    assert!(text.contains("pg_prove test/answer_test.sql") && text.contains("-f test/plain_test.sql"), "{text}");
    assert!(!text.contains("other_test.sql"), "the unrelated test was not run:\n{text}");

    write(d.path(), "sql/answer.sql", &answer(42));
    let out = run(&d);
    assert!(out.status.success(), "fixed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

#[test]
fn sql_real_pg_prove_alone_catches_a_failing_assertion() {
    // The pgTAP half on its own: the plain script is out of the picture, so a pass or fail is pg_prove's verdict.
    let Some(path) = path_with("TRIMTEST_PGPROVE_BIN") else {
        common::skip_or_fail("pgprove", "TRIMTEST_PGPROVE_BIN is not set");
        return;
    };
    if !psql_ready(&path) || !pgtap_ready(&path) {
        common::skip_or_fail("pgprove", "pg_prove, psql, a database or the pgTAP extension is missing");
        return;
    }
    let d = repo(&[
        ("sql/f.sql", "create function f() returns int language sql as $$ select 1 $$;\n"),
        ("test/f_test.sql", "begin;\ncreate extension if not exists pgtap;\n\\ir ../sql/f.sql\nselect plan(1);\nselect is(f(), 1, 'f');\nselect * from finish();\nrollback;\n"),
    ]);
    write(d.path(), "sql/f.sql", "create function f() returns int language sql as $$ select 2 $$;\n");
    let out = bin().arg("--root").arg(d.path()).env("PATH", &path).arg("run").output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stdout));
}
