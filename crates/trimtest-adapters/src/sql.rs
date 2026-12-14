//! SQL / PostgreSQL: pgTAP (`pg_prove`) and plain `psql` scripts. Static tier only, in the ruby.rs style.
//!
//! Edges come from object names, not files: a file *provides* the objects it creates, alters, drops or writes to
//! (`create table users`, `alter function f`, `insert into t`), and *imports* every identifier it mentions. So a
//! test that names `users` depends on each file that provides `users`, and those files depend on whatever they
//! reference in turn (a foreign key, a view's tables). psql `\i` / `\ir` includes are ordinary file edges.
//! Anything the graph cannot see (`EXECUTE` of built SQL, `\gexec`, `\i :variable`) becomes the `trimtest:any`
//! edge: the file then depends on every non-test file, so a change anywhere selects what uses it.
//!
//! Tests run against the database the caller's `PG*` variables describe; trimtest never creates or drops one.
use crate::util::re;
use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root, ANY_SPEC};
use trimtest_core::{hash_str, Adapter, Command, Extracted, Index};

pub struct Sql {
    pub root: String,
    /// The repository root on disk: test files are read at run time to tell pgTAP from plain scripts.
    pub repo: PathBuf,
    /// Command prefix (`[runner] sql = "docker compose exec -T db"`), put before `pg_prove` / `psql`.
    pub prefix: Vec<String>,
}

/// Marker file that `[[project]] kind = "sql"` plants, like the Maestro one.
pub const MARKER: &str = ".trimtest-sql";

const TEST_DIRS: &[&str] = &["test", "tests", "t", "pgtap"];
/// Directories whose scripts support the tests (data, helpers) rather than being tests.
const SUPPORT_DIRS: &[&str] = &["fixtures", "fixture", "testdata", "data", "seeds", "seed", "helpers", "helper", "support", "lib", "include", "includes", "common"];

fn dir_parts(rel: &str) -> impl Iterator<Item = &str> {
    parent(rel).split('/').filter(|c| !c.is_empty())
}

/// A pgTAP script: `select plan(n)`, `select * from runtests()` or `select * from finish()`.
pub fn is_pgtap(src: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    // Comments are not code (`-- select plan(1);`); `select tap.plan(1)` names the pgTAP schema.
    re(&R, r"(?i)\bselect\s+(?:\*\s+from\s+)?(?:\w+\.)?(?:plan|no_plan|runtests|finish)\s*\(").is_match(&clean(src))
}

fn test_stem(stem: &str) -> bool {
    stem.ends_with("_test") || stem.ends_with("_tests") || stem.ends_with(".test") || stem.starts_with("test_")
}

/// Path rule: `*_test.sql`, `*_tests.sql`, `*.test.sql`, `test_*.sql`, or any script under a `test`/`tests`/`t`
/// directory that is not data or a helper.
fn test_path(rel: &str) -> bool {
    let n = file_name(rel);
    if !n.ends_with(".sql") || dir_parts(rel).any(|c| SUPPORT_DIRS.contains(&c)) {
        return false;
    }
    let stem = n.trim_end_matches(".sql");
    if test_stem(stem) {
        return true;
    }
    let low = stem.to_ascii_lowercase();
    let support_name = ["setup", "teardown", "install", "uninstall", "schema", "common", "helper"].iter().any(|p| low.starts_with(p));
    dir_parts(rel).any(|c| TEST_DIRS.contains(&c)) && !support_name
}

pub fn is_test_file(rel: &str, src: &str) -> bool {
    test_path(rel) || (is_pgtap(src) && !dir_parts(rel).any(|c| SUPPORT_DIRS.contains(&c)))
}

/// Walk `root` below `repo` for SQL test files (same rule as `extract`), repo-relative.
fn discover(repo: &Path, root: &str) -> Vec<String> {
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(repo.join(root)).hidden(false).require_git(false).filter_entry(|e| !trimtest_core::select::skip_entry(e)).build();
    for e in walker.flatten() {
        if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let Some(rel) = trimtest_core::adapter::to_key(repo, e.path()) else { continue };
        if ext(&rel) != "sql" {
            continue;
        }
        let src = std::fs::read_to_string(e.path()).unwrap_or_default();
        if is_test_file(&rel, &trimtest_core::adapter::normalize_eol(&src)) {
            out.push(rel);
        }
    }
    out.sort();
    out
}

/// Project roots (repo-relative directories). A root is where `pg_prove` / `psql` run.
///
/// * `[[project]] kind = "sql"` plants `.trimtest-sql` and always counts.
/// * A script in a `test`/`tests`/`t` directory makes the directory above it a root when it is clearly a test: pgTAP
///   content or a test-looking name. A plain `psql` script in a `tests/` folder (no pgTAP, no test name) counts only
///   when no other project encloses or sits inside the root: a Python or Ruby repo keeps SQL fixtures there.
pub fn roots(repo: &Path, markers: &std::collections::BTreeMap<String, Vec<String>>, others: &[String]) -> Vec<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    for (dir, names) in markers {
        if names.iter().any(|n| n == MARKER) {
            out.insert(dir.clone());
            continue;
        }
        let sqls: Vec<&String> = names.iter().filter(|n| n.ends_with(".sql")).collect();
        if sqls.is_empty() {
            continue;
        }
        let comps: Vec<&str> = dir.split('/').filter(|c| !c.is_empty()).collect();
        let Some(i) = comps.iter().position(|c| TEST_DIRS.contains(c)) else {
            // Outside a test directory only a clearly named test counts (`sql/users_test.sql`).
            if sqls.iter().any(|n| test_path(&join(dir, n))) {
                out.insert(dir.clone());
            }
            continue;
        };
        let root = comps[..i].join("/");
        if comps[i..].iter().any(|c| SUPPORT_DIRS.contains(c)) {
            continue;
        }
        let strong = sqls.iter().any(|n| {
            let rel = join(dir, n);
            test_stem(n.trim_end_matches(".sql")) || is_pgtap(&std::fs::read_to_string(repo.join(&rel)).unwrap_or_default())
        });
        let standalone = !others.iter().any(|o| under_root(o, &root) || under_root(&root, o));
        if strong || standalone {
            out.insert(root);
        }
    }
    out.into_iter().collect()
}

// ---- fingerprint and scanning

/// Comment-free, whitespace-collapsed text of a SQL script, plus the same text for fingerprinting. Strings (`'..'`,
/// `E'..'`), quoted identifiers, dollar-quoted bodies (`$tag$ .. $tag$`) and psql meta-command lines (`\i x`) are
/// copied verbatim: a `--` inside one is data. `/*+ hint */` comments stay, since planner hints change behaviour.
pub fn clean(src: &str) -> String {
    let b = src.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    let mut line_start = true;
    // Where we emitted a separator space (never inside a literal), so spaces next to `( ) , ;` can be dropped after.
    let mut sp: Vec<usize> = Vec::new();
    let space = |out: &mut String, sp: &mut Vec<usize>| {
        if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
            sp.push(out.len());
            out.push(' ');
        }
    };
    while i < n {
        let c = b[i];
        if c == b'\n' {
            line_start = true;
            // A psql meta-command ends at the newline, so the newline is significant after one; elsewhere it is blank.
            space(&mut out, &mut sp);
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            space(&mut out, &mut sp);
            i += 1;
            continue;
        }
        let at_line_start = line_start;
        line_start = false;
        // psql meta-command: the rest of the line, verbatim (its quoting is not SQL's).
        if c == b'\\' && at_line_start {
            let end = src[i..].find('\n').map(|e| i + e).unwrap_or(n);
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(src[i..end].trim_end());
            out.push('\n');
            i = end;
            continue;
        }
        if b[i..].starts_with(b"--") {
            i = src[i..].find('\n').map(|e| i + e).unwrap_or(n);
            space(&mut out, &mut sp);
            continue;
        }
        if b[i..].starts_with(b"/*") {
            let mut depth = 1;
            let mut j = i + 2;
            while j < n && depth > 0 {
                if b[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                } else if b[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            let end = j.min(n);
            if b[i..].starts_with(b"/*+") {
                space(&mut out, &mut sp);
                out.push_str(&src[i..end]);
                out.push(' ');
            } else {
                space(&mut out, &mut sp);
            }
            i = end;
            continue;
        }
        // Dollar-quoted string: `$$..$$` or `$tag$..$tag$`.
        if c == b'$' {
            let mut j = i + 1;
            while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            let tag_ok = j < n && b[j] == b'$' && !(i + 1 < j && b[i + 1].is_ascii_digit());
            if tag_ok {
                let open = &src[i..=j];
                let end = src[j + 1..].find(open).map(|e| j + 1 + e + open.len()).unwrap_or(n);
                out.push_str(&src[i..end]);
                i = end;
                continue;
            }
        }
        // 'string', E'string' (backslash escapes), "identifier"
        if c == b'\'' || c == b'"' {
            let escapes = c == b'\'' && i > 0 && matches!(b[i - 1], b'e' | b'E') && (i < 2 || !(b[i - 2].is_ascii_alphanumeric() || b[i - 2] == b'_'));
            let mut j = i + 1;
            while j < n {
                if escapes && b[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if b[j] == c {
                    if j + 1 < n && b[j + 1] == c {
                        j += 2;
                        continue;
                    }
                    j += 1;
                    break;
                }
                j += 1;
            }
            let end = j.min(n);
            out.push_str(&src[i..end]);
            i = end;
            continue;
        }
        let len = src[i..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
        out.push_str(&src[i..i + len]);
        i += len;
    }
    // Drop separator spaces that touch `(`, `,`, `;` or `)`: `( a , b )` and `(a,b)` are the same statement.
    let mut bytes = out.into_bytes();
    for &pos in sp.iter().rev() {
        let before = pos.checked_sub(1).map(|i| bytes[i]);
        let after = bytes.get(pos + 1).copied();
        let drop = before.is_some_and(|c| b"(,;".contains(&c)) || after.is_some_and(|c| b"),;".contains(&c));
        if drop && bytes[pos] == b' ' {
            bytes.remove(pos);
        }
    }
    String::from_utf8(bytes).unwrap_or_default().trim().to_string()
}

pub fn fp_sql(src: &str) -> String {
    hash_str(&clean(src))
}

/// Lower-cased identifier tokens (`a`, `a.b`, and each part) of cleaned SQL, strings and bodies included: a name
/// inside a string (`has_table('users')`) or a function body is still a reference.
fn identifiers(cleaned: &str) -> BTreeSet<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"[A-Za-z_\u{80}-\u{10FFFF}][\w$\u{80}-\u{10FFFF}]*(?:\.[A-Za-z_\u{80}-\u{10FFFF}][\w$\u{80}-\u{10FFFF}]*)*");
    let mut out = BTreeSet::new();
    for m in r.find_iter(cleaned) {
        let t = m.as_str().to_lowercase();
        if t.contains('.') {
            out.extend(t.split('.').map(String::from));
        }
        out.insert(t);
    }
    out
}

const NAME: &str = r#"("?[A-Za-z_\u{80}-\u{10FFFF}][\w$]*"?(?:\."?[A-Za-z_\u{80}-\u{10FFFF}][\w$]*"?)?)"#;

fn obj_names(raw: &str) -> Vec<String> {
    let t = raw.trim_matches(|c| c == '"' || c == '(' || c == ')');
    let t = t.replace('"', "").to_lowercase();
    let mut v = vec![t.clone()];
    if let Some((s, o)) = t.split_once('.') {
        v.push(o.to_string());
        v.push(s.to_string());
    }
    v
}

/// Does the script run inside one transaction it rolls back (`begin; .. rollback;`, the pgTAP idiom)? Then nothing it
/// creates outlives it, so no other file can depend on its objects. Leading psql meta-commands (`\set`, `\i`) run
/// before `begin` and are not part of it; any `commit`, or work after the `rollback`, voids the guarantee.
fn rolls_back(cleaned: &str) -> bool {
    static COMMIT: OnceLock<Regex> = OnceLock::new();
    let body = cleaned.lines().skip_while(|l| l.trim_start().starts_with('\\') || l.trim().is_empty()).collect::<Vec<_>>().join(" ");
    let low = body.trim().to_lowercase();
    let starts = low.starts_with("begin") || low.starts_with("start transaction");
    let ends = low.trim_end_matches(';').trim_end().ends_with("rollback");
    starts && ends && !re(&COMMIT, r"\b(?:commit|savepoint|rollback\s+to)\b").is_match(&low) && low.matches("rollback").count() == 1
}

static NAME_AT: OnceLock<Regex> = OnceLock::new();

fn provided_objects(cleaned: &str, is_test: bool) -> BTreeSet<String> {
    if is_test && rolls_back(cleaned) {
        return BTreeSet::new();
    }
    static DDL: OnceLock<Regex> = OnceLock::new();
    static DML: OnceLock<Regex> = OnceLock::new();
    static ON: OnceLock<Regex> = OnceLock::new();
    static GRANT: OnceLock<Regex> = OnceLock::new();
    let ddl = re(
        &DDL,
        &format!(
            r"(?i)\b(?:create(?:\s+or\s+replace)?|alter|drop)\s+((?:(?:temp|temporary|unlogged|global|local|materialized|recursive|trusted|procedural|unique|constraint|event|foreign|aggregate)\s+)*)(function|procedure|table|view|type|trigger|index|schema|extension|sequence|domain|operator|role|policy|rule|publication|subscription|collation|language|cast|aggregate|tablespace|conversion|database|user|group|server|statistics|data\s+wrapper|text\s+search\s+(?:configuration|dictionary|parser|template)|access\s+method)\s+(?:concurrently\s+)?(?:if\s+(?:not\s+)?exists\s+)?(?:only\s+)?{NAME}"
        ),
    );
    let dml = re(&DML, &format!(r"(?i)\b(?:insert\s+into|delete\s+from|truncate(?:\s+table)?|copy|merge\s+into|update)\s+(?:only\s+)?{NAME}"));
    // `create index i on t`, `create trigger g .. on t`, `create policy p on t`, `comment on table t`
    let on = re(&ON, &format!(r"(?i)\b(?:create\s+(?:unique\s+)?(?:index|trigger|policy|rule)|alter\s+(?:table|policy)|comment\s+on\s+\w+(?:\s+\w+)?)\b[^;]*?\bon\s+(?:only\s+)?{NAME}"));
    let grant = re(&GRANT, &format!(r"(?i)\b(?:grant|revoke)\b[^;]*?\bon\s+(?:table\s+|function\s+|sequence\s+|schema\s+|type\s+)?{NAME}"));
    static DROP: OnceLock<Regex> = OnceLock::new();
    static RENAME: OnceLock<Regex> = OnceLock::new();
    static ALLIN: OnceLock<Regex> = OnceLock::new();
    let drop = re(
        &DROP,
        r"(?i)\bdrop\s+(?:(?:materialized|foreign|event|aggregate)\s+)*(?:function|procedure|table|view|type|trigger|index|schema|extension|sequence|domain|operator|role|policy|rule|publication|subscription|collation|language|cast|aggregate|database|user|group|server|statistics)\s+(?:concurrently\s+)?(?:if\s+exists\s+)?([^;]*)",
    );
    let rename = re(&RENAME, &format!(r"(?i)\brename\s+to\s+{NAME}"));
    let allin = re(&ALLIN, &format!(r"(?i)\ball\s+(?:tables|sequences|functions|procedures|routines)\s+in\s+schema\s+{NAME}"));
    const STOP: &[&str] = &["set", "of", "nowait", "skip", "only", "from", "all", "to", "table", "select", "values", "locked", "cascade", "restrict", "no", "default", "null"];
    let mut out = BTreeSet::new();
    let mut add = |raw: &str| {
        let name = raw.to_lowercase();
        if !STOP.contains(&name.as_str()) {
            out.extend(obj_names(raw));
        }
    };
    for c in ddl.captures_iter(cleaned) {
        // Temp objects die with the session; an extension in a test is the environment it needs, not something it defines.
        let temp = c[1].to_lowercase().split_whitespace().any(|m| matches!(m, "temp" | "temporary"));
        if !temp && !(is_test && c[2].eq_ignore_ascii_case("extension")) {
            add(&c[3]);
        }
    }
    // `drop table a, b, c` and `drop function f(int), g(text)`: every comma-separated name at paren depth 0.
    let mut drops: Vec<String> = Vec::new();
    for c in drop.captures_iter(cleaned) {
        let (mut depth, mut start) = (0i32, 0usize);
        let list = &c[1];
        let mut parts: Vec<&str> = Vec::new();
        for (i, ch) in list.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&list[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        parts.push(&list[start..]);
        for p in parts {
            if let Some(m) = re(&NAME_AT, &format!(r"\A\s*{NAME}")).captures(p) {
                drops.push(m[1].to_string());
            }
        }
    }
    for d in &drops {
        add(d);
    }
    for r in [dml, on, grant, rename, allin] {
        for c in r.captures_iter(cleaned) {
            add(&c[1]);
        }
    }
    out
}

/// Does the script build SQL at run time? `EXECUTE` (outside `GRANT EXECUTE`), `\gexec`, or a psql variable used as
/// a path (`\i :f`).
fn dynamic(cleaned: &str) -> bool {
    static EXEC: OnceLock<Regex> = OnceLock::new();
    static GEXEC: OnceLock<Regex> = OnceLock::new();
    static VARINC: OnceLock<Regex> = OnceLock::new();
    let exec = re(&EXEC, r"(?i)\bexecute\b");
    let gexec = re(&GEXEC, r"\\gexec\b");
    let varinc = re(&VARINC, r"(?im)^\\(?:i|ir|include|include_relative)\s+[^\n]*:'?\w");
    // `GRANT EXECUTE ON ..` and `CREATE TRIGGER .. EXECUTE FUNCTION f()` are not dynamic SQL.
    let benign = |m: &regex::Match| {
        let head = cleaned[..m.start()].trim_end().to_lowercase();
        let tail = cleaned[m.end()..].trim_start().to_lowercase();
        head.ends_with("grant") || head.ends_with("revoke") || head.ends_with(',') || tail.starts_with("function") || tail.starts_with("procedure")
    };
    exec.find_iter(cleaned).any(|m| !benign(&m)) || gexec.is_match(cleaned) || varinc.is_match(cleaned)
}

/// Does the script read the system catalogs (`pg_class`, `information_schema`) or ask pgTAP what exists
/// (`tables_are(..)`)? The answer depends on every object any file creates.
fn introspects(cleaned: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(
        &R,
        r"(?i)\bpg_(?:catalog|class|proc|type|namespace|attribute|attrdef|index|indexes|tables|views|matviews|trigger|constraint|extension|roles|policies|policy|depend|description|rewrite|sequence|sequences|stat_\w+|get_\w+|enum|language|operator|opclass|inherits|settings|available_extensions|publication\w*|subscription|database|authid|user|namespace|am|cast|collation|conversion|foreign_\w+|statistic\w*|locks|prepared_\w+)\b|\binformation_schema\b|\b[a-z_]+_are\s*\(",
    );
    r.is_match(cleaned)
}

/// `\i path` / `\ir path` includes, literal.
fn includes(cleaned: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r#"(?m)^\\(i|ir|include|include_relative)\s+(?:'([^']+)'|"([^"]+)"|([^\s:'"][^\s]*))(?:[ \t].*)?$"#);
    r.captures_iter(cleaned)
        .map(|c| {
            let rel = matches!(&c[1], "ir" | "include_relative");
            let path = c.get(2).or(c.get(3)).or(c.get(4)).map(|m| m.as_str()).unwrap_or("");
            format!("{}:{}", if rel { "ir" } else { "inc" }, path)
        })
        .collect()
}

/// Literal files `COPY .. FROM 'x'` / `\copy .. from 'x'` reads.
fn copy_reads(cleaned: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"(?i)\bcopy\b[^;\n]*?\bfrom\s+'([^']+)'");
    r.captures_iter(cleaned).map(|c| c[1].to_string()).collect()
}

impl Sql {
    fn bin(&self, tool: &[&str], args: Vec<String>) -> Command {
        let mut argv = self.prefix.clone();
        argv.extend(tool.iter().map(|s| s.to_string()));
        argv.extend(args);
        Command { cwd: self.root.clone(), argv }
    }
}

impl Adapter for Sql {
    fn name(&self) -> String {
        if self.root.is_empty() {
            "sql".into()
        } else {
            format!("sql@{}", self.root)
        }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        ext(rel) == "sql" && under_root(&self.root, rel)
    }
    fn shares_data(&self, rel: &str) -> bool {
        self.owns(rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        fp_sql(src)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let cleaned = clean(src);
        let is_test = is_test_file(rel, src);
        let mut imports: BTreeSet<String> = identifiers(&cleaned).into_iter().map(|t| format!("obj:{t}")).collect();
        imports.extend(includes(&cleaned));
        // `\i x.sql -- note`: psql reads the first argument, but trailing text is a shape we do not model.
        static TRAIL: OnceLock<Regex> = OnceLock::new();
        let trailing = re(&TRAIL, r#"(?m)^\\(?:i|ir|include|include_relative)\s+(?:'[^']+'|"[^"]+"|[^\s:'"][^\s]*)[ \t]+\S"#).is_match(&cleaned);
        if trailing || dynamic(&cleaned) || introspects(&cleaned) {
            imports.insert(ANY_SPEC.to_string());
        }
        // `runtests()` runs every function the database holds, including the ones other test files define.
        static RUNTESTS: OnceLock<Regex> = OnceLock::new();
        if re(&RUNTESTS, r"(?i)\bruntests\s*\(").is_match(&cleaned) {
            imports.insert("@all".to_string());
        }
        let provides: Vec<String> = provided_objects(&cleaned, is_test).into_iter().map(|o| format!("obj:{o}")).collect();
        let reads = copy_reads(&cleaned).into_iter().filter(|p| !p.starts_with('/')).filter_map(|p| normalize(&join(&self.root, &p))).collect();
        Extracted { imports: imports.into_iter().collect(), provides, is_test, reads }
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        if spec == "@all" {
            return idx.files.iter().cloned().collect();
        }
        let Some((kind, v)) = spec.split_once(':') else { return vec![] };
        match kind {
            "obj" => idx.provided(spec),
            "inc" | "ir" => {
                if v.starts_with('/') {
                    return idx.files.iter().cloned().collect();
                }
                // `\i` is relative to the directory psql runs in (the project root); `\ir` to the including file.
                let mut cands = vec![normalize(&join(parent(from), v))];
                if kind == "inc" {
                    cands.push(normalize(&join(&self.root, v)));
                }
                let found: Vec<String> = cands.into_iter().flatten().filter(|c| idx.has(c)).collect();
                // A path that names no known file (a generated or external script) could stand for any of them.
                if found.is_empty() {
                    idx.files.iter().cloned().collect()
                } else {
                    found
                }
            }
            _ => vec![],
        }
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let mut t: Vec<String> = ["sqitch.plan", "sqitch.conf", ".proverc", "pg_prove.conf", ".psqlrc", "schema.sql", "structure.sql"].iter().map(|s| s.to_string()).collect();
        // Migrations and sqitch change scripts reshape every object: rerun everything.
        for d in ["migrations", "migrate", "db/migrate", "deploy", "revert", "verify", "flyway", "liquibase"] {
            t.push(format!("{}/**", join(&self.root, d)));
        }
        // Migration tools keep their scripts in directories of their own at any depth: Flyway (`db/migration`,
        // `V1__x.sql`), Liquibase (changelogs, `liquibase.properties`), and generic `migrations/` folders.
        for g in [
            "**/migrations/**",
            "**/migration/**",
            "**/db/migrate/**",
            "**/V*__*.sql",
            "**/R__*.sql",
            "**/U*__*.sql",
            "**/db.changelog*",
            "**/changelog*.sql",
            "**/changelog*.xml",
            "**/changelog*.yaml",
            "**/changelog*.yml",
            "**/changelog*.json",
            "**/liquibase/**",
            "**/liquibase.properties",
            "**/flyway.conf",
            "**/flyway.toml",
        ] {
            t.push(join(&self.root, g));
        }
        t
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let files = if all { discover(&self.repo, &self.root) } else { tests.to_vec() };
        let mut pgtap: Vec<String> = Vec::new();
        let mut plain: Vec<String> = Vec::new();
        for f in files {
            let src = std::fs::read_to_string(self.repo.join(&f)).unwrap_or_default();
            let rel = safe_arg(strip_root(&self.root, &f));
            if is_pgtap(&src) {
                pgtap.push(rel)
            } else {
                plain.push(rel)
            }
        }
        let mut cmds = Vec::new();
        if !pgtap.is_empty() {
            cmds.push(self.bin(&["pg_prove"], pgtap));
        }
        for p in plain {
            cmds.push(self.bin(&["psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-f"], vec![p]));
        }
        cmds
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sql() -> Sql {
        Sql { root: String::new(), repo: PathBuf::new(), prefix: vec![] }
    }

    fn idx(files: &[(&str, &str)]) -> Index {
        let a = sql();
        let mut i = Index::default();
        for (p, src) in files {
            i.files.insert(p.to_string());
            for s in a.extract(p, src).provides {
                i.provides.entry(s).or_default().push(p.to_string());
            }
        }
        i
    }

    #[test]
    fn comments_and_whitespace_do_not_change_the_fingerprint() {
        let a = fp_sql("-- c\ncreate table t (\n  id int, -- pk\n  /* x /* nested */ y */ name text\n);\n");
        let b = fp_sql("create   table t (id int,\n\n name text);");
        assert_eq!(a, b);
        assert_ne!(a, fp_sql("create table t (id int, name text, x int);"));
    }

    #[test]
    fn strings_dollar_bodies_and_meta_commands_are_content() {
        assert_ne!(fp_sql("select 'a -- b';"), fp_sql("select 'a';"));
        assert_ne!(fp_sql("select 'it''s -- x';"), fp_sql("select 'it''s';"));
        assert_ne!(fp_sql("create function f() returns int as $$ select 1 -- c\n $$ language sql;"), fp_sql("create function f() returns int as $$ select 1 $$ language sql;"));
        assert_ne!(fp_sql("select $tag$ -- x $tag$;"), fp_sql("select $tag$ $tag$;"));
        assert_ne!(fp_sql("select e'a\\' -- b';"), fp_sql("select e'a\\'';"));
        assert_ne!(fp_sql("\\set x 'it's\nselect 1;"), fp_sql("\\set x 'its'\nselect 1;"));
        // A `$1` parameter is not a dollar quote.
        assert_eq!(fp_sql("select $1 -- a\n, $2;"), fp_sql("select $1 , $2;"));
        // An optimizer hint is a comment to the parser but not to the planner.
        assert_ne!(fp_sql("select /*+ SeqScan(t) */ * from t;"), fp_sql("select * from t;"));
        // Unterminated input and multibyte text never panic.
        let _ = fp_sql("select 'é → 日本' /* ✓");
        let _ = fp_sql("select $a$ é");
    }

    #[test]
    fn provides_and_imports() {
        let a = sql();
        let ex = a.extract("sql/a.sql", "create or replace function app.greet(u text) returns text as $$ select u $$ language sql;\ncreate table if not exists \"Users\" (id int);\nalter table orders add column x int;\ninsert into items values (1);\ncreate index i on app.t (c);\n");
        for want in ["obj:app.greet", "obj:greet", "obj:app", "obj:users", "obj:orders", "obj:items", "obj:app.t", "obj:t"] {
            assert!(ex.provides.contains(&want.to_string()), "{want} in {:?}", ex.provides);
        }
        assert!(!ex.provides.contains(&"obj:id".to_string()), "a column is not an object");
        assert!(ex.imports.contains(&"obj:orders".to_string()));
        assert!(!ex.is_test);
    }

    #[test]
    fn temp_objects_and_rolled_back_scripts_provide_nothing() {
        let a = sql();
        assert!(a
            .extract("sql/a.sql", "create temp table scratch (id int); create temporary view v as select 1; create unlogged table kept (id int);")
            .provides
            .iter()
            .all(|p| p != "obj:scratch" && p != "obj:v"));
        assert!(a.extract("sql/a.sql", "create unlogged table kept (id int);").provides.contains(&"obj:kept".to_string()));
        let rolled = "\\set QUIET 1\nbegin;\ncreate extension if not exists pgtap;\ncreate table t (id int);\nselect plan(1);\nselect * from finish();\nrollback;\n";
        assert!(a.extract("test/a_test.sql", rolled).provides.is_empty(), "a script that rolls everything back leaves nothing to depend on");
        assert!(!a.extract("test/a_test.sql", rolled).imports.is_empty(), "it still depends on what it names");
        // Anything else keeps its objects: no rollback, a commit, or work before `begin`.
        for src in [
            "create table t (id int);\nselect 1;",
            "begin;\ncreate table t (id int);\ncommit;",
            "create table t (id int);\nbegin;\nselect 1;\nrollback;",
            "begin;\ncreate table t (id int);\nrollback;\ncreate table u (id int);",
        ] {
            assert!(!a.extract("test/a_test.sql", src).provides.is_empty(), "{src}");
        }
        // The extension is environment, not content, in a test that does not roll back.
        assert!(!a.extract("test/a_test.sql", "create extension if not exists pgtap; create table t (id int);").provides.contains(&"obj:pgtap".to_string()));
        assert!(a.extract("sql/ext.sql", "create extension if not exists pgcrypto;").provides.contains(&"obj:pgcrypto".to_string()), "a source file's extension still counts");
    }

    #[test]
    fn keywords_after_dml_words_are_not_objects() {
        let ex = sql().extract("sql/a.sql", "select * from t for update of t; insert into x values (1) on conflict do update set a = 1;");
        assert!(!ex.provides.contains(&"obj:of".to_string()) && !ex.provides.contains(&"obj:set".to_string()), "{:?}", ex.provides);
        assert!(ex.provides.contains(&"obj:x".to_string()));
    }

    #[test]
    fn test_files_by_path_and_by_pgtap_content() {
        for p in ["test/a.sql", "tests/x/b.sql", "db/t/c.sql", "sql/users_test.sql", "sql/test_users.sql", "sql/a.test.sql"] {
            assert!(is_test_file(p, "select 1;"), "{p}");
        }
        for p in ["sql/users.sql", "test/setup.sql", "test/fixtures/data.sql", "test/helpers/h.sql", "migrations/001.sql"] {
            assert!(!is_test_file(p, "select 1;"), "{p}");
        }
        assert!(is_test_file("sql/anything.sql", "select plan(2); select * from finish();"));
        assert!(is_test_file("sql/anything.sql", "SELECT * FROM runtests();"));
        assert!(!is_test_file("test/fixtures/x.sql", "select plan(1);"), "fixtures stay data");
        assert!(!is_pgtap("select planet from t;"));
    }

    #[test]
    fn includes_are_literal_file_edges_and_variables_are_dynamic() {
        let c = clean("\\i sql/a.sql\n\\ir '../b.sql'\n\\include \"c d.sql\"\n");
        assert_eq!(includes(&c), vec!["inc:sql/a.sql", "ir:../b.sql", "inc:c d.sql"]);
        let ex = sql().extract("test/t_test.sql", "\\set f x.sql\n\\i :f\n");
        assert!(ex.imports.contains(&ANY_SPEC.to_string()));
        assert!(!sql().extract("test/t_test.sql", "\\i sql/a.sql\n").imports.contains(&ANY_SPEC.to_string()));
    }

    #[test]
    fn execute_is_dynamic_but_grant_execute_is_not() {
        let any = ANY_SPEC.to_string();
        assert!(sql().extract("sql/f.sql", "create function f() returns void as $$ begin execute format('x %s', 1); end $$ language plpgsql;").imports.contains(&any));
        assert!(sql().extract("t/a.sql", "select 1 \\gexec\n").imports.contains(&any));
        assert!(!sql().extract("sql/g.sql", "grant execute on function f() to app;\nrevoke execute on function f() from public;").imports.contains(&any));
    }

    #[test]
    fn copy_from_a_literal_path_is_a_read() {
        let ex = sql().extract("db/a.sql", "copy t from 'data/in.csv' csv;\n\\copy u from 'data/u.csv'\n");
        assert_eq!(ex.reads, vec!["data/in.csv", "data/u.csv"]);
    }

    #[test]
    fn resolve_follows_objects_and_includes() {
        let a = sql();
        let i = idx(&[("sql/users.sql", "create table users (id int);"), ("test/a_test.sql", "select 1;"), ("sql/lib.sql", "select 1;")]);
        assert_eq!(a.resolve("test/a_test.sql", "obj:users", &i), vec!["sql/users.sql"]);
        assert!(a.resolve("test/a_test.sql", "obj:nothing", &i).is_empty());
        assert_eq!(a.resolve("test/a_test.sql", "inc:sql/lib.sql", &i), vec!["sql/lib.sql"]);
        assert_eq!(a.resolve("test/a_test.sql", "ir:../sql/lib.sql", &i), vec!["sql/lib.sql"]);
        // `\ir` is relative to the including file, so `sql/lib.sql` is not found there; an include that finds nothing widens.
        let miss = a.resolve("test/a_test.sql", "ir:sql/lib.sql", &i);
        assert_eq!(miss.len(), 3, "{miss:?}");
        assert_eq!(a.resolve("test/a_test.sql", "inc:/etc/x.sql", &i).len(), 3, "an absolute include is outside the graph, so it widens");
    }

    #[test]
    fn migrations_and_sqitch_are_full_run_triggers_below_the_root() {
        let a = Sql { root: "db".into(), repo: PathBuf::new(), prefix: vec![] };
        let t = a.full_run_triggers();
        let hit = |p: &str| t.iter().any(|g| trimtest_core::glob::matches(g, p));
        assert!(hit("db/migrations/001.sql") && hit("db/sqitch.plan") && hit("db/deploy/x.sql"));
        assert!(!hit("db/sql/users.sql"));
    }

    #[test]
    fn execute_function_in_a_trigger_is_not_dynamic_sql() {
        let ex = sql().extract("sql/trg.sql", "create trigger g after insert on t for each row execute function f();\ncreate trigger h after insert on t for each row execute procedure f();");
        assert!(!ex.imports.contains(&ANY_SPEC.to_string()), "{:?}", ex.imports);
    }

    fn prov(src: &str) -> BTreeSet<String> {
        sql().extract("sql/a.sql", src).provides.into_iter().collect()
    }

    fn any(rel: &str, src: &str) -> bool {
        sql().extract(rel, src).imports.contains(&ANY_SPEC.to_string())
    }

    #[test]
    fn catalog_introspection_widens() {
        for src in
            ["select * from pg_class where relname = 'x';", "select * from information_schema.tables;", "select tables_are(ARRAY['users']);", "select has_table('t'), pg_get_viewdef('v'::regclass);"]
        {
            assert!(any("test/c_test.sql", src), "{src}");
        }
        assert!(!any("test/c_test.sql", "select pg_sleep(1); select 1;"));
        assert!(!any("test/c_test.sql", "select has_table('users');"));
    }

    #[test]
    fn runtests_links_every_sql_file_including_tests() {
        let a = sql();
        let ex = a.extract("test/all_test.sql", "select * from runtests();");
        assert!(ex.imports.contains(&"@all".to_string()), "{:?}", ex.imports);
        let i = idx(&[("sql/a.sql", "select 1;"), ("test/x_test.sql", "select 1;"), ("test/all_test.sql", "select 1;")]);
        let r = a.resolve("test/all_test.sql", "@all", &i);
        assert!(r.contains(&"sql/a.sql".to_string()) && r.contains(&"test/x_test.sql".to_string()), "{r:?}");
        assert!(a.extract("test/all_test.sql", "select * from runtests('app'::name);").imports.contains(&"@all".to_string()));
        assert!(!a.extract("test/t.sql", "select 1;").imports.contains(&"@all".to_string()));
    }

    #[test]
    fn ddl_variants_provide_their_objects() {
        assert!(prov("alter table only public.orders add constraint c primary key (id);").contains("obj:orders"));
        assert!(prov("alter table if exists only orders drop column x;").contains("obj:orders"));
        let d = prov("drop table a, b, if_not_this;");
        assert!(d.contains("obj:a") && d.contains("obj:b") && d.contains("obj:if_not_this"), "{d:?}");
        let f = prov("drop function if exists f(int), g(text) cascade;");
        assert!(f.contains("obj:f") && f.contains("obj:g"), "{f:?}");
        assert!(prov("alter table old rename to fresh;").contains("obj:fresh"));
        assert!(prov("alter table old rename to fresh;").contains("obj:old"));
        assert!(prov("grant select on all tables in schema reporting to app;").contains("obj:reporting"));
        for (src, name) in [
            ("create aggregate agg(int) (sfunc = f, stype = int);", "obj:agg"),
            ("create tablespace ts location '/x';", "obj:ts"),
            ("create server s foreign data wrapper w;", "obj:s"),
            ("create statistics st on a, b from t;", "obj:st"),
            ("create text search configuration cfg (copy = english);", "obj:cfg"),
            ("create database d;", "obj:d"),
            ("create user u;", "obj:u"),
            ("create foreign data wrapper w;", "obj:w"),
        ] {
            assert!(prov(src).contains(name), "{src}: {:?}", prov(src));
        }
    }

    #[test]
    fn unicode_identifiers_are_objects() {
        let p = prov("create table \"Straße\" (id int);\ncreate table café (id int);\ncreate table 表 (id int);");
        for n in ["obj:straße", "obj:café", "obj:表"] {
            assert!(p.contains(n), "{n}: {p:?}");
        }
    }

    #[test]
    fn unresolved_or_comment_trailed_include_widens() {
        let a = sql();
        let ex = a.extract("test/t_test.sql", "\\i sql/a.sql -- the schema\n");
        assert!(ex.imports.contains(&ANY_SPEC.to_string()) && ex.imports.contains(&"inc:sql/a.sql".to_string()), "{:?}", ex.imports);
        let i = idx(&[("sql/a.sql", "select 1;"), ("sql/b.sql", "select 1;")]);
        let r = a.resolve("test/t_test.sql", "inc:sql/missing.sql", &i);
        assert!(r.contains(&"sql/a.sql".to_string()) && r.contains(&"sql/b.sql".to_string()), "an include that names no known file widens: {r:?}");
    }

    #[test]
    fn an_include_followed_by_another_statement_line_does_not_widen() {
        assert!(!any("test/t_test.sql", "\\ir ../sql/a.sql\nselect plan(1);\n"));
    }

    #[test]
    fn migration_tools_trigger_full_runs_anywhere() {
        let t = sql().full_run_triggers();
        let hit = |p: &str| t.iter().any(|g| trimtest_core::glob::matches(g, p));
        for p in [
            "app/migrations/0001.sql",
            "db/migration/V1__init.sql",
            "svc/db/migration/R__views.sql",
            "db/changelog/db.changelog-master.xml",
            "changelog.sql",
            "liquibase.properties",
            "flyway.conf",
            "src/main/resources/db/migration/V2__x.sql",
        ] {
            assert!(hit(p), "{p}");
        }
        assert!(!hit("sql/users.sql"));
    }

    #[test]
    fn pgtap_detection_handles_schema_qualified_plan_and_comments() {
        assert!(is_pgtap("select tap.plan(1);"));
        assert!(is_pgtap("SELECT * FROM tap.finish();"));
        assert!(!is_pgtap("-- select plan(1);\nselect 1;"));
        assert!(!is_pgtap("/* select * from finish(); */ select 1;"));
        assert!(is_pgtap("-- c\nselect plan(1);"));
    }
}
