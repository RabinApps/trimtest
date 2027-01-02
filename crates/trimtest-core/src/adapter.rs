use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// What an adapter learns about one file. Cached in the map by fingerprint.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Extracted {
    /// Opaque, adapter-defined import specs (resolved later by `Adapter::resolve`).
    pub imports: Vec<String>,
    /// Symbols this file provides (e.g. fully qualified class names).
    pub provides: Vec<String>,
    /// True when this file is a test unit (a test file, or a source file with inline tests).
    pub is_test: bool,
    /// Globs (repo-relative) of files this file reads at build or run time without importing them
    /// (`//go:embed`, `include_str!`): a change to a matching file selects like a change here.
    #[serde(default)]
    pub reads: Vec<String>,
}

/// Prefix of the import that links an end-to-end test to a script of the server it talks to. A change there reaches the
/// test, but a server that starts processes does not make the test depend on every file: the dev server of nearly
/// every project does, and a file nothing links to the test is reported anyway.
pub const SERVER_SPEC: &str = "server:";

/// Reserved import spec: "this file loads code through a computed path (`require(x)`, `importlib.import_module(x)`,
/// `Class.forName(x)`, `plugin.Open(x)`), so it may use any file". `select::scan` makes the file depend on
/// every non-test file the adapter owns (the [`ANY_SOURCE_SPEC`] edge), on top of whatever the adapter's own `resolve`
/// returns for it. Adapters emit it from `extract`, for test files and only when the argument is not a literal; a
/// literal load resolves precisely.
pub const ANY_SPEC: &str = "trimtest:any";

/// Reserved edge: [`ANY_SPEC`] without the files only run from build output ([`Adapter::runs_only_when_built`]). A
/// test that starts processes but never looks for that output gets this one.
pub const ANY_UNBUILT_SPEC: &str = "trimtest:any-unbuilt";

/// Reserved edge: what an [`ANY_SPEC`] import resolves to, every non-test file of the adapter but the file itself.
/// `select::scan` stores this one marker instead of an edge to each such file: one computed load in every file of a
/// large project would otherwise cost files² edges in every adapter. Each reader of `edges` expands it (selection,
/// renames, the result cache, `record`): it covers the files that are not tests in the graph the edge belongs to.
pub const ANY_SOURCE_SPEC: &str = "trimtest:any-source";

/// All files an adapter owns, plus a symbol -> files table.
#[derive(Default)]
pub struct Index {
    pub files: BTreeSet<String>,
    pub provides: BTreeMap<String, Vec<String>>,
}

impl Index {
    pub fn has(&self, path: &str) -> bool {
        self.files.contains(path)
    }
    pub fn in_dir(&self, dir: &str) -> Vec<String> {
        let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir.trim_end_matches('/')) };
        self.files.iter().filter(|f| f.starts_with(&prefix) && !f[prefix.len()..].contains('/')).cloned().collect()
    }
    pub fn under(&self, dir: &str) -> Vec<String> {
        let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir.trim_end_matches('/')) };
        self.files.iter().filter(|f| f.starts_with(&prefix)).cloned().collect()
    }
    pub fn provided(&self, sym: &str) -> Vec<String> {
        self.provides.get(sym).cloned().unwrap_or_default()
    }
}

/// A process to spawn: working directory (repo-relative, "" = repo root) and argv.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub cwd: String,
    pub argv: Vec<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum UnitKind {
    /// Function/method: only its body runs when called.
    Func,
    /// Class header (bases, decorators, class-level statements).
    Class,
    /// Module-level statement that runs at import.
    Stmt,
    /// A type that is removed before the file runs (TypeScript). See [`Adapter::types_matter`].
    Type,
}

/// A separately fingerprinted piece of a file (function-level tracking).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Unit {
    pub key: String,
    pub kind: UnitKind,
    pub hash: String,
    /// Names bound at module/class level.
    pub names: Vec<String>,
    /// Identifiers the unit mentions (`*` = wildcard import). A function whose return type is written out also lists
    /// `->`, and `->name` for each name in its signature (TypeScript).
    pub refs: Vec<String>,
    /// 1-based inclusive body lines for functions, (0, 0) otherwise.
    pub lines: (u32, u32),
    /// No other file can read its names, and running it (a type does not run) does nothing but bind them: only code of
    /// the file itself that mentions a name can notice a change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

/// `src` with the bodies of the functions that did not run blanked, given the keys of those that did.
pub fn without_unexecuted(src: &str, units: &[Unit], executed: &[String]) -> String {
    let skipped: Vec<(u32, u32)> = units.iter().filter(|u| u.kind == UnitKind::Func && u.lines.0 > 0 && !executed.contains(&u.key)).map(|u| u.lines).collect();
    src.lines().zip(1u32..).map(|(line, n)| if skipped.iter().any(|&(a, b)| (a..=b).contains(&n)) { "" } else { line }).collect::<Vec<_>>().join("\n")
}

/// Keys of the function units whose body contains at least one executed line.
pub fn executed_units(units: &[Unit], lines: &std::collections::BTreeSet<u32>) -> Vec<String> {
    units.iter().filter(|u| u.kind == UnitKind::Func && u.lines.0 > 0 && lines.range(u.lines.0..=u.lines.1).next().is_some()).map(|u| u.key.clone()).collect()
}

pub type EnvVars = Vec<(String, String)>;

/// Function names a runtime reported for one file (for tools without line data, like V8).
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct FuncNames {
    /// Names of functions that were called.
    pub ran: BTreeSet<String>,
    /// Names of every function the runtime listed (called or not).
    pub all: BTreeSet<String>,
    /// For every time a script was loaded: its functions at depth 1 and 2 in source order, as (depth, name, was it
    /// called). A callback has no name, so only its place tells which one it is.
    pub outer: Vec<Vec<(u8, String, bool)>>,
}

/// Names a function unit may appear under in a runtime's function list (`Cls.m` -> `m`;
/// a constructor is reported under the class name).
fn unit_names(key: &str) -> Vec<&str> {
    match key.rsplit_once('.') {
        Some((cls, "constructor")) => vec!["constructor", cls.rsplit('.').next().unwrap_or(cls)],
        Some((_, m)) => vec![m],
        None => vec![key],
    }
}

/// Function units that ran, judged by name. Conservative: a unit the runtime never listed under
/// any of its names counts as executed, and when no unit is recognised at all (names were mangled
/// by a transform) the result is `None` so the caller keeps file-level tracking.
pub fn executed_by_name(units: &[Unit], names: &FuncNames) -> Option<Vec<String>> {
    let funcs: Vec<&Unit> = units.iter().filter(|u| u.kind == UnitKind::Func).collect();
    if funcs.is_empty() {
        return Some(vec![]);
    }
    let recognised = funcs.iter().any(|u| unit_names(&u.key).iter().any(|n| names.all.contains(*n)));
    if !recognised {
        return None;
    }
    Some(
        funcs
            .iter()
            .filter(|u| {
                let n = unit_names(&u.key);
                n.iter().any(|x| names.ran.contains(*x)) || !n.iter().any(|x| names.all.contains(*x))
            })
            .map(|u| u.key.clone())
            .collect(),
    )
}

/// What a measured test run executed.
#[derive(Default)]
pub struct Covered {
    /// Function names per file, when the tool reports names rather than lines.
    pub funcs: BTreeMap<String, FuncNames>,
    pub files: BTreeSet<String>,
    /// Executed lines per file, when the tool reports them (enables function-level tracking).
    pub lines: BTreeMap<String, BTreeSet<u32>>,
    /// Files whose use coverage cannot prove (statement-less classes, inlined constants, test
    /// helpers outside the measured classes). Selection treats the ones a test statically
    /// depends on as executed.
    pub opaque: BTreeSet<String>,
    /// Files the report leaves out whatever runs in them (test helpers, macros that run in the compiler). That none of
    /// their functions is listed says nothing, so any change to one counts for a test that depends on it. Only for
    /// files that are in `opaque`, or that `extends_static` keeps.
    pub unmeasured: BTreeSet<String>,
    /// Functions (unit keys) of opaque files that certainly did not run. What only they do, such as starting a
    /// process, says nothing about the test; every change to the file still does.
    pub idle: BTreeMap<String, BTreeSet<String>>,
    /// Opaque files that only a type check reads: were they needed to run the test, the measurement would list them.
    pub checked: BTreeSet<String>,
    /// The measurement can only add to what the static graph already says (browser coverage cannot see
    /// backend code, markup, styles or config): the test keeps every file it statically depends on.
    pub extends_static: bool,
    /// The files the test's own process loaded, when `funcs` covers all of that process: nothing else in the static
    /// closure ran there, so nothing else can have started a process from it.
    pub loaded: Option<BTreeSet<String>>,
    /// Files that ran somewhere the function names are not known (a minified script): `funcs` is not the whole story.
    pub unnamed: BTreeSet<String>,
    /// Something ran that coverage cannot trace to files: the test depends on every project file.
    pub unmapped: bool,
    /// Part of the run was not measured (a WebKit page): `files` only adds, it never shows that a file was not used.
    pub partial: bool,
    /// Every access to the repository was seen. Then only this and `partial` count.
    pub accesses: Option<Accesses>,
}

/// Every access of a measured test run to the repository, as paths below its root. Other measurements see one language;
/// this one sees all programs the test started and the data they read, so nothing else can matter to the test.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Accesses {
    /// Files that were there before the test and that it opened, ran or checked.
    pub files: BTreeSet<String>,
    /// Links that led there, and the names that files have below a linked folder.
    pub links: BTreeSet<String>,
    /// Files outside the repository that were read, and whether each was run as a program.
    pub outside: BTreeMap<std::path::PathBuf, bool>,
    /// Where each link of the repository that was met leads.
    pub targets: BTreeMap<String, String>,
    /// Folders whose content was listed.
    pub listed: BTreeSet<String>,
    /// Folders that were used in another way.
    pub folders: BTreeSet<String>,
    /// Paths that were looked for and not found.
    pub absent: BTreeSet<String>,
    /// Why the test can use any file all the same, worded to follow its name.
    pub every: Option<String>,
}

/// A measured execution of one test unit: run the steps, then `parse` yields the
/// repo-relative files that were executed.
pub struct CoverageRun {
    /// Cleanup/prep run just before the steps (e.g. removing stale profiles).
    pub before: Box<dyn Fn() + Send + Sync>,
    pub steps: Vec<(Command, EnvVars)>,
    pub parse: Box<dyn Fn() -> anyhow::Result<Covered> + Send + Sync>,
}

pub trait Adapter: Send + Sync {
    /// Display name, unique per project, e.g. `vitest@web`.
    fn name(&self) -> String;
    /// Project root relative to the repo ("" for the repo root).
    fn root(&self) -> &str;
    /// Is a file below [`Adapter::root`] part of this project alone? Not when the adapter lies over other projects, as a
    /// Claude Code plugin and the shell scripts of a repository do: what it says about a file must not take a test away from
    /// them, and a `Dockerfile` outside every project must still run all of them.
    fn holds_projects(&self) -> bool {
        true
    }
    /// Do the tests here run for every file below the root, because nothing says what they read? Then no file is theirs by
    /// lying near them, and that they run doesn't show that a file is tested.
    fn runs_for_any_file(&self) -> bool {
        false
    }
    /// Advisory text about this adapter's view of the project, one entry per finding. `select` prints each on
    /// stderr as `trimtest: {adapter}: {note}` and `explain` shows them. A note never changes what is selected.
    fn notes(&self) -> Vec<String> {
        Vec::new()
    }
    /// Does this adapter parse/track this repo-relative file?
    fn owns(&self, rel: &str) -> bool;
    /// Is this owned file one of another project, tracked here only because something in this project imports it? An
    /// end-to-end suite that does not reach it is not a reason to call a change to it untraced.
    fn borrows(&self, _rel: &str) -> bool {
        false
    }
    /// True when this read glob must not count as reading `changed`, e.g. a catch-all glob (`**`, from a path built
    /// at run time) and a source file: source is code, never data, so such a reader must not pull in every test
    /// that imports it. Data files and globs with a literal directory still match.
    fn reads_skip(&self, _glob: &str, _changed: &str) -> bool {
        false
    }
    /// Can this file read others only when a process runs it, or not at all (`tsconfig.json`, whose globs say what to
    /// type-check)? When it did not run in a measured test, its globs are no evidence that the test read anything.
    fn reads_only_when_run(&self, _rel: &str) -> bool {
        false
    }
    /// Can a change to a type that is removed before the file runs (`UnitKind::Type`) change a test's result? Yes, unless
    /// the adapter knows that nothing type-checks the code or compiles its types into it. `sources` is the project.
    fn types_matter(&self, _sources: &BTreeMap<String, String>) -> bool {
        true
    }
    /// Is a type check, separate from running the tests, the only thing that reads the types of this project? Then a
    /// test whose checks [`Adapter::type_checks`] knows is selected for the code it ran, and any one test that starts
    /// a check covers what the check alone can notice.
    fn checks_types_apart(&self, _sources: &BTreeMap<String, String>) -> bool {
        false
    }
    /// The type checks that running `test` starts, by name. Each must cover its whole project whichever of its tests starts it,
    /// and fail on an error in any file. `None` when that is not certain.
    fn type_checks(&self, _test: &str) -> Option<Vec<String>> {
        None
    }
    /// Semantic fingerprint: must not change for formatting/comment-only edits,
    /// and must change for anything that can alter behavior.
    fn fingerprint(&self, rel: &str, src: &str) -> String;
    fn extract(&self, rel: &str, src: &str) -> Extracted;
    /// Function-level breakdown of a file. `None` = track the file as a whole.
    fn units(&self, _rel: &str, _src: &str) -> Option<Vec<Unit>> {
        None
    }
    /// Is this owned file also plain data that other projects' tests may read by name (a `.sql` seed that a
    /// Python test loads)? Owning it must not hide it from the "a test mentions this file" rule of the other
    /// adapters, or their tests would be missed.
    fn shares_data(&self, _rel: &str) -> bool {
        false
    }
    /// Resolve one import spec from `from` to files in `idx`.
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String>;
    /// Globs (see `glob::matches`) that force a full run of this project when changed.
    fn full_run_triggers(&self) -> Vec<String>;
    /// Does a change to this file run everything here, although it lies outside the project?
    fn is_trigger_outside(&self, _rel: &str) -> bool {
        false
    }
    /// Do this adapter's edges say exactly what this file changes, although its name is one of the full-run triggers? A BUILD file is a build file like any other, except to the adapter that reads it.
    fn traces(&self, _rel: &str) -> bool {
        false
    }
    /// Is this a build file of this adapter's tool alone, which nothing in the project of `other` reads? Then it does not
    /// matter to that one, which lies in another folder. Every other build file outside all projects runs them all.
    fn keeps_from(&self, _rel: &str, _other: &dyn Adapter) -> bool {
        false
    }
    /// Files whose change affects every test below the returned directory (conftest.py, ...).
    fn scope_dir(&self, _rel: &str) -> Option<String> {
        None
    }
    /// Directories outside the project root whose files the project builds from (a path dependency), relative to
    /// the repo root the scan started from and starting with `../`. A change in one forces a full run.
    fn external_roots(&self) -> Vec<String> {
        Vec::new()
    }
    /// Repo-relative directories of other projects in the repo at `repo` that this one builds from (a path dependency
    /// such as `../core`), closed transitively. A change to the code in one can change any test here, so it forces a
    /// full run unless the edges of this adapter reach into it.
    fn path_dependencies(&self, _repo: &std::path::Path) -> Vec<String> {
        Vec::new()
    }
    /// Is this non-zero exit a pass of the runner itself, not a failure? A runner that exits non-zero when a filter
    /// matches no test (`dart test` with a tag that selects nothing: "No tests ran") says nothing about the tests.
    /// Such a run counts as clean, and `verify_ran` still has to prove the tests ran. `output_tail` is the end of
    /// the command's output.
    fn tolerates_exit(&self, _argv: &[String], _code: i32, _output_tail: &str) -> bool {
        false
    }
    /// Native commands that run `tests` (or everything when `all`).
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command>;
    /// Commands to run after those of [`Adapter::run_commands`] succeeded, worked out only then: the names of a compiled
    /// project's tests can be known only once it is built.
    fn follow_up_commands(&self, _tests: &[String], _all: bool) -> Vec<Command> {
        Vec::new()
    }
    /// Why any change this adapter owns must run its whole suite: it is configured, but what it runs
    /// is unknown (`total_tests` is what could be found). Such a suite runs even when that is nothing.
    fn run_all_reason(&self, _total_tests: usize) -> Option<String> {
        None
    }
    /// What outside a source file decides its extraction (test globs from a config). Cached extractions
    /// made under another key are discarded.
    fn discovery_key(&self) -> String {
        String::new()
    }
    /// Does `resolve` follow declared names, so that a removed declaration leaves its users with no edge?
    fn resolves_by_name(&self) -> bool {
        false
    }
    /// Declaration-level reach, for adapters whose files are split into `units` and whose `resolve` follows names. For each
    /// changed file `seeds` gives (with its entry at the baseline) the files holding a declaration that the change can
    /// reach are returned, each with the file whose declaration led to it (the seed itself is not listed). `graph` holds every
    /// file of this adapter. A seed missing from the answer cannot be followed declaration by declaration (a file that
    /// does not split, a change to something the compiler or a framework calls without naming it): the file-level edges
    /// decide for it, which selects more, never fewer.
    fn reach_units(&self, _seeds: &[(&str, Option<&crate::map::CacheEntry>)], _graph: &BTreeMap<String, crate::map::CacheEntry>) -> BTreeMap<String, Vec<(String, String)>> {
        BTreeMap::new()
    }
    /// For adapters whose `resolve` follows names: what the same import would mean module by module. A changed file
    /// no test reaches by name is traced through these instead, so a missed name never means "run nothing".
    /// A second way to measure `test`, tried when a step of `coverage` fails (a faster launch that does not suit
    /// this project, for example).
    fn coverage_fallback(&self, _test: &str, _abs_root: &std::path::Path, _scratch: &std::path::Path) -> Option<CoverageRun> {
        None
    }
    fn coarse_resolve(&self, _from: &str, _spec: &str, _idx: &Index) -> Option<Vec<String>> {
        None
    }
    /// `resolve` without the targets that are only guesses (any file may declare this name). The module fallback
    /// ([`Adapter::coarse_resolve`]) is skipped for a file some test names, and a guess does not name it.
    fn resolve_named(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        self.resolve(from, spec, idx)
    }
    /// When every test is selected, is the bare command the same run (so no filters are needed)?
    fn full_selection_is_unfiltered(&self) -> bool {
        false
    }
    /// Most tests one command may name, when it differs from the default.
    fn batch_size(&self) -> Option<usize> {
        None
    }
    /// Must a full run still name every test file (the bare command would pick up other runners' files)?
    fn full_run_needs_files(&self) -> bool {
        false
    }
    /// Selected tests this adapter cannot run (no owning crate, no matching task, ...). They are
    /// reported instead of silently dropped.
    fn unrunnable(&self, _tests: &[String]) -> Vec<String> {
        Vec::new()
    }
    /// After a runner command exited 0: the selected `tests` that provably did not run anything. Some runners
    /// exit 0 when a filter matches nothing (a Maven reactor build must tolerate that); the result is then
    /// uncertain, never a pass. `started` is when the commands were launched, so output older than that is
    /// not evidence. Default: no check (the runner itself fails on an empty match).
    fn verify_ran(&self, _tests: &[String], _started: std::time::SystemTime) -> Vec<String> {
        Vec::new()
    }
    /// Why this file makes itself, or the tests that reach it, depend on every project file, worded to follow the
    /// file's name ("lib/jobs.ts, which starts processes"). `None` when it does not. Only `explain` reads this.
    fn every_file_cause(&self, _rel: &str, src: &str, _is_test: bool) -> Option<String> {
        self.spawns_processes(src).then(|| "which starts processes".to_string())
    }
    /// Does this test source start other processes (CLI binaries, scripts)? Coverage of the test
    /// process cannot see what children execute, so such a test is recorded as depending on
    /// every file of the project rather than on the measured subset.
    fn spawns_processes(&self, _src: &str) -> bool {
        false
    }
    /// Does [`Adapter::spawns_processes`] also find code that bundles files? A recording from before it did cannot rule
    /// out a test that reaches such code.
    fn bundles_code(&self) -> bool {
        false
    }
    /// Can a process run this file only after a build, from the build output (a test bundle, an executable)? A
    /// process started by a test does not depend on such a file unless the test finds that output.
    fn runs_only_when_built(&self, _rel: &str) -> bool {
        false
    }
    /// Is this an end-to-end runner (browser or device tests)? Its tests are not covered by another adapter's unit
    /// tests reaching the same source, so a changed file none of its own tests reached stays unobserved.
    fn is_e2e(&self) -> bool {
        let name = self.name();
        ["playwright", "cypress", "maestro", "detox", "patrol", "appium"].iter().any(|p| name.starts_with(p))
    }
    /// Do this end-to-end runner's tests drive an app that runs in another process? Then their imports do not say which
    /// of its files they use. Patrol tests import the app and run inside it.
    fn opens_running_app(&self) -> bool {
        self.is_e2e() && !self.name().starts_with("patrol")
    }
    /// The config that says these end-to-end tests open an app of their own (a `webServer`, a `baseURL`), if one does.
    /// `check` and `detect` use it to point out that nothing links the tests to the app.
    fn opened_app(&self) -> Option<String> {
        None
    }
    /// Is this file part of the tests (a test file, or a helper only tests use)?
    fn test_side(&self, _rel: &str) -> bool {
        false
    }
    /// Does this test-side file look for build output, so that a process it starts can run it?
    fn finds_build_output(&self, _rel: &str, _src: &str) -> bool {
        false
    }
    /// `src` with text that can never run (comments, docstrings) blanked, line numbers kept. Recording asks
    /// `spawns_processes` about this, so that a mention of processes does not count as starting one.
    fn runnable_source(&self, src: &str) -> String {
        src.to_string()
    }
    /// Does a valid recording of a test unit always list the test's own file? When true, a
    /// recording without it is rejected (the measurement did not see the test run).
    fn records_test_file(&self) -> bool {
        false
    }
    /// Version of the coverage tooling (empty = unknown). Stored with each recording; a changed
    /// tool invalidates it, since the files it reports may differ.
    fn tool_version(&self, _abs_root: &std::path::Path) -> String {
        String::new()
    }
    /// Did recordings of this adapter carry no version before, and can those miss files or functions? Then a recording
    /// without one is not used. Otherwise it is trusted.
    fn retires_unversioned_recordings(&self) -> bool {
        false
    }
    /// Can several units be measured at the same time? Only when a measurement writes nowhere but to its own scratch
    /// directory and the runner's own caches allow it: no build directory or report file that two would share.
    fn measures_side_by_side(&self) -> bool {
        false
    }
    /// Run one test unit under the ecosystem's coverage tooling. `scratch` is a private,
    /// empty directory for outputs. `None` = this adapter has no recorded tier.
    fn coverage(&self, _test: &str, _abs_root: &std::path::Path, _scratch: &std::path::Path) -> Option<CoverageRun> {
        None
    }
}

/// True when `rel` lies under `root` ("" matches everything).
pub fn under_root(root: &str, rel: &str) -> bool {
    root.is_empty() || rel == root || rel.strip_prefix(root.trim_end_matches('/')).is_some_and(|rest| rest.starts_with('/'))
}

/// Path relative to the project root.
pub fn strip_root<'a>(root: &str, rel: &'a str) -> &'a str {
    if root.is_empty() {
        rel
    } else {
        rel.strip_prefix(root).map(|s| s.trim_start_matches('/')).unwrap_or(rel)
    }
}

/// Normalize `a/b/../c` style paths (no filesystem access). Returns None if it escapes the root.
/// Backslashes count as separators: config files and source written on Windows use them, and a scanned
/// repo key never contains one (the scan converts them), so no real name is split by this.
pub fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split(['/', '\\']) {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

pub fn parent(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

pub fn join(dir: &str, rest: &str) -> String {
    if dir.is_empty() {
        rest.to_string()
    } else {
        format!("{dir}/{rest}")
    }
}

/// Backslashes to forward slashes. Repo-relative keys are always `/`-separated, whatever the OS.
pub fn norm_slashes(s: &str) -> String {
    s.replace('\\', "/")
}

/// The repo-relative key for `p` under `root`: the path below the root with `/` separators, or `None`
/// when `p` is not under `root` or is not valid UTF-8.
pub fn to_key(root: &std::path::Path, p: &std::path::Path) -> Option<String> {
    p.strip_prefix(root).ok()?.to_str().map(norm_slashes)
}

/// CRLF to LF, so a file checked out with `core.autocrlf` on Windows fingerprints and parses the same as
/// on Linux. Borrows when there is nothing to change.
pub fn normalize_eol(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains("\r\n") {
        std::borrow::Cow::Owned(s.replace("\r\n", "\n"))
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn keys_use_forward_slashes_and_stay_under_the_root() {
        assert_eq!(to_key(Path::new("/r"), Path::new("/r/a/b.py")).as_deref(), Some("a/b.py"));
        assert_eq!(to_key(Path::new("/r"), Path::new("/other/a.py")), None);
        assert_eq!(norm_slashes(r"a\b\c.rs"), "a/b/c.rs");
        assert_eq!(norm_slashes("a/b"), "a/b");
    }

    #[test]
    fn normalize_accepts_windows_separators() {
        assert_eq!(normalize(r"src\lib\..\util").as_deref(), Some("src/util"));
        assert_eq!(normalize(r".\a/b\c").as_deref(), Some("a/b/c"));
        assert_eq!(normalize(r"..\x"), None, "escaping the root is still refused");
        assert_eq!(normalize("a/b/../c").as_deref(), Some("a/c"));
    }

    #[test]
    fn eol_normalisation_only_touches_crlf() {
        assert_eq!(normalize_eol("a\r\nb\r\n"), "a\nb\n");
        assert_eq!(normalize_eol("a\nb\n"), "a\nb\n");
        assert_eq!(normalize_eol("lone\rcr"), "lone\rcr", "a lone CR is data, not a line ending");
        assert!(matches!(normalize_eol("plain"), std::borrow::Cow::Borrowed(_)));
    }
}
