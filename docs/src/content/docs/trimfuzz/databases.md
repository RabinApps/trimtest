---
title: "Databases"
description: "Fuzz the tables, functions, triggers and access rules of a Postgres, Supabase or SQLite schema with trimfuzz."
head:
  - tag: title
    content: "Databases | trimfuzz"
---

This page is generated from the [trimfuzz README](https://github.com/RabinApps/trimtest/blob/main/trimfuzz/README.md). New to trimfuzz? Start with the [overview](/trimfuzz/overview/).

Tests the SQL of an application: whether its tables take sensible rows, its functions and triggers handle them, and one
user can reach the rows of another. For Postgres and SQLite. It does not test the database product.

```toml
[[sql]]
name = "database"
kind = "postgres"
platform = "supabase"                      # only for Supabase projects
migrations = ["supabase/migrations/*.sql"]
seeds = ["supabase/seed.sql"]

[sql.access.owners]                        # whose a row is
notes = "user_id"
```

trimfuzz makes a new, empty database in a temporary folder, runs these files in it, and deletes it at the end. **There is no
setting for the address of a database**, and a file that says `\connect` or `ATTACH` is refused. Postgres has to be
installed (`apt install postgresql`, `brew install postgresql@16`), and nothing has to run. SQLite is built in.

| Key | Meaning |
|---|---|
| `name`, `kind`, `migrations` | Required. `kind` is `postgres` or `sqlite`. The files run sorted by the numbers in their names |
| `seeds` | Files with example rows, which run last. New rows start from them |
| `setup` | Files that run first, with stand-ins for what the project expects to be there |
| `platform` | `supabase` brings stand-ins for its roles, `auth`, `storage`, `auth.uid()` and usual rights, and fills in `access` |
| `may_fail` | Files among these that may fail, because this server is too old or lacks an extension. Any other error ends the run |
| `skip` | Tables and functions to leave alone, as `schema.name` |
| `binaries` | The folder with `initdb` and `postgres`, to choose another version |
| `access` | Who may see what, for Postgres. See below |
| `limits` | Limits that differ from the general ones. `timeout` is for one statement |

One run is a short script in a transaction that is undone: rows, changes to them, and calls of functions. The result says how
many tables took a row, and why the others did not. A saved failure is a script that `psql` and `sqlite3` can run too.

**Access.** `[sql.access]` has these keys. A Supabase project needs only `owners`:

| Key | Meaning |
|---|---|
| `users` | The table of users and its key, such as `public.users.id` |
| `role`, `anonymous` | The database roles of someone who is signed in, and of someone who is not |
| `sign_in` | SQL that says who is asking, such as `SELECT set_config('app.user', '{user}', true)` |
| `owners` | For each table, the column that holds the key of its owner |
| `public` | Tables of `owners` whose rows everyone may read |

Nobody else may then read, change or delete these rows, or add one in the owner's name. A table that is not in `owners`, but
has one foreign key to the users, is tried too. That it is open may be meant so, and is only a note. It is a failure when
others can change rows that they cannot even see.

**What counts as a failure:**

| Failure | SQLSTATE |
|---|---|
| The server crashed, or an internal error | Class XX |
| A statement ran for too long, took too much memory, or never stopped calling itself | 57014; 53200, 53400; 54001 |
| Something that does not exist or does not fit, or broken SQL, in a function | Class 42 without 42501 |
| Division by zero, a logarithm of zero, a negative length | 22012, 2201E, 2201F, 22011 |
| NULL where a function cannot take it, a wrong subscript, a value that cannot be cast in a function | 22004, 2202E, 22P02, 22007 |
| A subquery with too many rows, a function without RETURN, a wrong trigger, a broken ASSERT | 21000, 2F005, 27000, 39P01, 39004, 55000 about a record, P0004 |
| A trigger that writes NULL to another table that does not take it, for a row that its own table takes | 23502 |
| Policies that call each other without end | 42P17 |

Everything else is the database doing its job: broken conditions and keys, missing rights, numbers that are too large, and
**every error that a function raises itself with `RAISE`**, whatever its code. A wrong name that trimfuzz gave to a function
that takes names does not count either. The same rules hold for SQLite, whose errors have no such codes.

**Limits:**

- With `access`, a function is called as `role` where that role may, and as the owner of the database otherwise.
- Only a column in the table itself can say who owns a row. Views, and tables that belong to a user through another table, are
  not checked for access.
- A cast that fails can also mean that only trusted code calls the function, with values it has checked. Use `skip` then.
- Conditions are met by trying values that they mention, so a very unusual one can keep a table empty. The result says so.
- Functions run as the owner of a private server. One that uses `dblink` or reads files can still reach other databases and
  files of this computer. As root, trimfuzz runs the server as the user `nobody`.
- Procedures that end a transaction themselves cannot be tested. Extensions must be installed on this computer.
- Postgres does not work on Windows yet, and macOS does not limit its memory. trimfuzz was tested with PostgreSQL 16 and needs
  14 or newer.
- The log has the last statement of each run, not the whole script. Only failures can be replayed. Both can hold values from
  `seeds`, so do not use a copy of real data.
