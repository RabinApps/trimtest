//! What a configured CMake build says about a project: its targets, the test programs among them, and every file each
//! test program is built from or is handed. Read from CMake's File API, the CTest files and the build files.
use super::{rules, testfile};
use crate::cfamily;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use trimtest_core::adapter::{norm_slashes, normalize};

/// The question trimtest leaves in the build directory; CMake answers it each time it configures.
const QUERY: &str = r#"{"requests":[{"kind":"codemodel","version":2},{"kind":"cmakeFiles","version":1}]}"#;
const CONFIGURE_LIMIT: std::time::Duration = std::time::Duration::from_secs(600);

/// The tests one source file stands for: every CTest test that runs a program whose main source it is.
#[derive(Clone, Debug, Default)]
pub struct Unit {
    /// Targets that must be built before the tests can run, fixtures included.
    pub build: BTreeSet<String>,
    /// Targets whose program these tests run.
    pub runs: BTreeSet<String>,
    /// Names of registered tests that run no program of the project (a script), so nothing else identifies them.
    pub scripts: BTreeSet<String>,
    /// Repo-relative files the programs are built from.
    pub deps: BTreeSet<String>,
    /// Globs of files the tests are handed: arguments, environment, compile definitions, working directory.
    pub reads: BTreeSet<String>,
    /// What the tests use is not known, so they depend on every file.
    pub any: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    pub build: PathBuf,
    /// The configuration to build and test, for a multi-configuration generator.
    pub config: Option<String>,
    pub units: BTreeMap<String, Unit>,
    /// Every repository file some target lists or is generated from.
    pub sources: BTreeSet<String>,
    /// Repository files CMake read while configuring.
    pub inputs: BTreeSet<String>,
    /// Include directories (repo-relative) of each compiled source, and all of them together, for headers.
    pub includes: BTreeMap<String, BTreeSet<String>>,
    pub all_includes: BTreeSet<String>,
    /// Test program (absolute path) -> target.
    pub programs: BTreeMap<String, String>,
}

/// Paths of this build in terms of the repository.
struct Paths {
    /// Spellings of the repository's root, with `/` separators and no trailing one.
    repos: Vec<String>,
    source: String,
    build: String,
}

impl Paths {
    fn absolute(&self, p: &str, base: &str) -> String {
        let p = norm_slashes(p);
        if p.starts_with('/') || p.as_bytes().get(1) == Some(&b':') {
            clean(&p)
        } else {
            clean(&format!("{base}/{p}"))
        }
    }
    /// The repo-relative key of an absolute path; `None` for a file elsewhere or in the build directory.
    fn key(&self, abs: &str) -> Option<String> {
        if self.in_build(abs) {
            return None;
        }
        self.repos.iter().find_map(|r| if abs == r { Some(String::new()) } else { abs.strip_prefix(r.as_str())?.strip_prefix('/').map(String::from) })
    }
    fn source_key(&self, p: &str) -> Option<String> {
        self.key(&self.absolute(p, &self.source))
    }
    fn in_build(&self, abs: &str) -> bool {
        // An in-source build has no directory of its own.
        self.build != self.source && (abs == self.build || abs.strip_prefix(&self.build).is_some_and(|r| r.starts_with('/')))
    }
}

/// Lexical clean-up of an absolute path.
fn clean(p: &str) -> String {
    match normalize(p) {
        Some(n) if p.starts_with('/') => format!("/{n}"),
        Some(n) => n,
        None => p.to_string(),
    }
}

fn slashes(p: &Path) -> String {
    norm_slashes(&p.to_string_lossy()).trim_end_matches('/').to_string()
}

/// The value of a `CMakeCache.txt` entry.
pub fn cache_value(cache: &str, name: &str) -> Option<String> {
    cache.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':')?.split_once('=').map(|(_, v)| v.trim().to_string()))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (dunce::canonicalize(a), dunce::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Is `build` a build directory of the project at `source`?
fn builds(build: &Path, source: &Path) -> bool {
    let cache = std::fs::read_to_string(build.join("CMakeCache.txt")).unwrap_or_default();
    cache_value(&cache, "CMAKE_HOME_DIRECTORY").is_some_and(|h| same_dir(Path::new(&h), source))
}

/// The build directory to read: the one the owner names, or the one found where people put them. `build` wins, then
/// one that has tests, then the most recently configured.
pub fn find_build(source: &Path, named: Option<&Path>) -> Option<PathBuf> {
    if let Some(n) = named {
        return builds(n, source).then(|| n.to_path_buf());
    }
    let children = |d: &Path| -> Vec<PathBuf> { std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect() };
    let mut dirs = vec![source.to_path_buf()];
    for c in children(source) {
        if ["build", "out", "builds", "_build", "_builds", ".build"].iter().any(|n| c.ends_with(n)) {
            for g in children(&c) {
                if c.ends_with("out") {
                    dirs.extend(children(&g));
                }
                dirs.push(g);
            }
        }
        dirs.push(c);
    }
    let rank = |d: &PathBuf| {
        let when = std::fs::metadata(d.join("CMakeCache.txt")).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        (d.join("CTestTestfile.cmake").exists(), *d == source.join("build"), when)
    };
    dirs.into_iter().filter(|d| d.join("CMakeCache.txt").exists() && builds(d, source)).max_by_key(rank)
}

struct Reply {
    dir: PathBuf,
    codemodel: Value,
    files: Value,
    generator: String,
    written: SystemTime,
}

fn json(p: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

/// CMake's latest answer, whoever asked.
fn reply(build: &Path) -> Option<Reply> {
    let dir = build.join(".cmake/api/v1/reply");
    let index = std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("index-"))).max()?;
    let v = json(&index)?;
    let object = |kind: &str| {
        let o = v["objects"].as_array()?.iter().find(|o| o["kind"] == kind)?;
        json(&dir.join(o["jsonFile"].as_str()?))
    };
    Some(Reply {
        codemodel: object("codemodel")?,
        files: object("cmakeFiles")?,
        generator: v["cmake"]["generator"]["name"].as_str().unwrap_or_default().to_string(),
        written: std::fs::metadata(&index).and_then(|m| m.modified()).ok()?,
        dir,
    })
}

/// Was a file CMake read changed (or removed) after it answered?
fn outdated(r: &Reply) -> bool {
    let source = PathBuf::from(r.files["paths"]["source"].as_str().unwrap_or_default());
    let project = |i: &&Value| i["isCMake"] != true && i["isGenerated"] != true && i["isExternal"] != true;
    r.files["inputs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(project)
        .filter_map(|i| i["path"].as_str())
        .any(|p| std::fs::metadata(source.join(p)).and_then(|m| m.modified()).map_or(true, |t| t > r.written))
}

/// Ask CMake to describe the build again. This is the configure step `cmake --build` itself runs when a
/// `CMakeLists.txt` changed; nothing is compiled.
fn reconfigure(build: &Path) -> Result<(), String> {
    let q = build.join(".cmake/api/v1/query/client-trimtest");
    std::fs::create_dir_all(&q).and_then(|_| std::fs::write(q.join("query.json"), QUERY)).map_err(|e| format!("cannot write to {}: {e}", build.display()))?;
    let argv = ["cmake".to_string(), build.to_string_lossy().into_owned()];
    let o = trimtest_core::proc::output_with_timeout(&mut trimtest_core::proc::command(&argv, build), CONFIGURE_LIMIT).map_err(|e| format!("`cmake {}` could not run: {e}", build.display()))?;
    if o.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&o.stderr);
    // `CMake Error at x.cmake:5 (message):`, then the message on the lines below it.
    let from = err.find("CMake Error").map_or(err.as_ref(), |at| &err[at..]);
    let said: Vec<&str> = from.lines().map(str::trim).filter(|l| !l.is_empty()).take(2).collect();
    Err(format!("`cmake {}` failed: {}", build.display(), said.join(" ")))
}

struct Target {
    name: String,
    /// Compiled sources first in target order, then the rest: repo-relative.
    compiled: Vec<String>,
    sources: BTreeSet<String>,
    /// Absolute paths of generated files.
    generated: BTreeSet<String>,
    depends: Vec<String>,
    /// Text of the compile definitions and options.
    defines: Vec<String>,
}

fn strings<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    let key = key.to_string();
    v.as_array().into_iter().flatten().filter_map(move |x| x[key.as_str()].as_str())
}

impl Model {
    /// Read the build at `build` of the project at `source`, a directory of `repo`. CMake is asked again when it has not
    /// answered yet or something it read has changed since.
    pub fn load(repo: &Path, source: &Path, build: &Path) -> Result<Model, String> {
        let fresh = reply(build).filter(|r| !outdated(r));
        let r = match fresh {
            Some(r) => r,
            None => {
                reconfigure(build)?;
                reply(build).ok_or("CMake did not describe the build (its File API needs CMake 3.14 or newer)")?
            }
        };
        let m = Model::from_reply(repo, build, &r);
        // A new source that no target lists may be one a `file(GLOB)` takes up at the next configure.
        if new_source(source, build, &m, repo, r.written) {
            reconfigure(build)?;
            if let Some(r) = reply(build) {
                return Ok(Model::from_reply(repo, build, &r));
            }
        }
        Ok(m)
    }

    fn from_reply(repo: &Path, build: &Path, r: &Reply) -> Model {
        let text = |k: &str| clean(&norm_slashes(r.codemodel["paths"][k].as_str().unwrap_or_default()));
        let mut repos = vec![slashes(repo)];
        repos.extend(dunce::canonicalize(repo).ok().map(|p| slashes(&p)));
        repos.dedup();
        let paths = Paths { repos, source: text("source"), build: text("build") };
        let configs: Vec<&Value> = r.codemodel["configurations"].as_array().into_iter().flatten().collect();
        let cache = std::fs::read_to_string(build.join("CMakeCache.txt")).unwrap_or_default();
        let wanted = cache_value(&cache, "CMAKE_DEFAULT_BUILD_TYPE").unwrap_or_default();
        let multi = configs.len() > 1 || r.generator.contains("Multi-Config") || r.generator.starts_with("Visual Studio") || r.generator == "Xcode";
        let config = configs.iter().find(|c| multi && c["name"] == wanted.as_str()).or(configs.first()).copied().unwrap_or(&Value::Null);

        let mut m = Model { build: build.to_path_buf(), config: multi.then(|| config["name"].as_str().unwrap_or("Debug").to_string()), ..Model::default() };
        for i in r.files["inputs"].as_array().into_iter().flatten() {
            if let Some(k) = i["path"].as_str().and_then(|p| paths.source_key(p)) {
                m.inputs.insert(k);
            }
        }
        let mut targets: BTreeMap<String, Target> = BTreeMap::new();
        for c in &configs {
            let chosen = std::ptr::eq(*c, config);
            for (id, file) in strings(&c["targets"], "id").zip(strings(&c["targets"], "jsonFile")) {
                let Some(t) = json(&r.dir.join(file)) else { continue };
                for a in strings(&t["artifacts"], "path") {
                    m.programs.insert(paths.absolute(a, &paths.build), t["name"].as_str().unwrap_or_default().to_string());
                }
                if chosen {
                    targets.insert(id.to_string(), m.read_target(&t, &paths));
                }
            }
        }
        let registered = testfile::read(build);
        m.collect_units(&targets, &registered, &paths, &rules::read(build, &r.generator), repo);
        m
    }

    fn read_target(&mut self, t: &Value, paths: &Paths) -> Target {
        let groups: Vec<&Value> = t["compileGroups"].as_array().into_iter().flatten().collect();
        let mut out = Target {
            name: t["name"].as_str().unwrap_or_default().to_string(),
            compiled: Vec::new(),
            sources: BTreeSet::new(),
            generated: BTreeSet::new(),
            depends: strings(&t["dependencies"], "id").map(String::from).collect(),
            defines: Vec::new(),
        };
        for g in &groups {
            out.defines.extend(strings(&g["defines"], "define").map(String::from));
            for f in strings(&g["compileCommandFragments"], "fragment") {
                // A header forced in from the command line is a source like any other.
                let mut words = f.split_whitespace().map(|w| w.trim_matches('"'));
                while let Some(w) = words.next() {
                    let forced = if matches!(w, "-include" | "-imacros" | "/FI" | "-FI") { words.next() } else { w.strip_prefix("/FI") };
                    out.sources.extend(forced.and_then(|p| paths.source_key(p)).filter(|k| !k.is_empty()));
                }
                out.defines.push(f.to_string());
            }
            out.sources.extend(strings(&g["precompileHeaders"], "header").filter_map(|p| paths.source_key(p)));
            self.all_includes.extend(strings(&g["includes"], "path").filter_map(|p| paths.source_key(p)));
        }
        for s in t["sources"].as_array().into_iter().flatten() {
            let Some(p) = s["path"].as_str() else { continue };
            let abs = paths.absolute(p, &paths.source);
            let group = s["compileGroupIndex"].as_u64().and_then(|i| groups.get(i as usize));
            match paths.key(&abs) {
                Some(k) if s["isGenerated"] != true => {
                    if let Some(g) = group {
                        let dirs = strings(&g["includes"], "path").filter_map(|p| paths.source_key(p));
                        self.includes.entry(k.clone()).or_default().extend(dirs);
                        out.compiled.push(k.clone());
                    }
                    out.sources.insert(k);
                }
                _ => {
                    out.generated.insert(abs.strip_suffix(".rule").unwrap_or(&abs).to_string());
                }
            }
        }
        self.sources.extend(out.sources.iter().cloned());
        out
    }

    fn collect_units(&mut self, targets: &BTreeMap<String, Target>, reg: &testfile::Registered, paths: &Paths, rules: &rules::Rules, repo: &Path) {
        let by_name: BTreeMap<&str, &str> = targets.iter().map(|(id, t)| (t.name.as_str(), id.as_str())).collect();
        let built = Built { targets, paths, rules, repo };
        let mut closures: BTreeMap<&str, Unit> = BTreeMap::new();
        // A header made at configure time is made from a template that no source includes by name.
        let templates: BTreeSet<String> = self.inputs.iter().filter(|i| i.strip_suffix(".in").is_some_and(cfamily::owns_ext)).flat_map(|i| included_files(&repo.join(i), i, repo)).collect();

        let mut tests: Vec<testfile::Test> = reg.tests.clone();
        for text in &reg.deferred {
            for (program, target) in self.programs.iter().filter(|(p, _)| text.contains(p.as_str())) {
                tests.push(testfile::Test { name: format!("{target}_NOT_BUILT"), argv: vec![program.clone()], props: BTreeMap::new() });
            }
        }
        // First what each test needs by itself, then what its fixtures add.
        let mut needs: Vec<(String, Unit)> = Vec::new();
        for t in &tests {
            let program = t.stands_in_for().map(String::from).or_else(|| self.program_of(&t.argv).cloned());
            let mut u = Unit::default();
            let main = program.as_ref().and_then(|n| by_name.get(n.as_str())).map(|id| (*id, &targets[*id]));
            let key = main.and_then(|(_, t)| main_source(t, repo)).map(String::from);
            let mut use_target = |u: &mut Unit, id: &str| {
                let Some((id, t)) = targets.get_key_value(id) else { return };
                let c = closures.entry(id.as_str()).or_insert_with(|| built.closure(id));
                u.deps.extend(c.deps.iter().cloned());
                u.any |= c.any;
                u.build.insert(t.name.clone());
            };
            if let Some((id, t)) = main {
                use_target(&mut u, id);
                u.runs.insert(t.name.clone());
                t.defines.iter().for_each(|d| u.reads.extend(handed(d, paths, repo)));
            }
            // A script may use anything that was built, and any file beside it.
            if key.is_none() {
                u.any = true;
                u.scripts.insert(t.name.clone());
            }
            let handed_over = t.argv.iter().chain(t.prop("ENVIRONMENT")).chain(t.prop("REQUIRED_FILES")).chain(t.prop("WORKING_DIRECTORY"));
            for a in handed_over {
                u.reads.extend(handed(a, paths, repo));
                for (_, name) in self.programs.iter().filter(|(p, _)| a.contains(p.as_str())) {
                    if let Some(id) = by_name.get(name.as_str()) {
                        use_target(&mut u, id);
                    }
                }
            }
            let key = key.or_else(|| t.declared_in().and_then(|f| paths.source_key(f))).unwrap_or_else(|| self.top_file(paths));
            needs.push((key, u));
        }
        for i in 0..tests.len() {
            let (key, mut u) = needs[i].clone();
            // Fixtures run first and leave something behind for the test, and may need others in turn.
            let mut seen = BTreeSet::from([i]);
            let mut queue = vec![i];
            while let Some(at) = queue.pop() {
                let (wanted, after) = (tests[at].prop("FIXTURES_REQUIRED"), tests[at].prop("DEPENDS"));
                if wanted.is_empty() && after.is_empty() {
                    continue;
                }
                for (j, f) in tests.iter().enumerate() {
                    let fixture = f.prop("FIXTURES_SETUP").iter().chain(f.prop("FIXTURES_CLEANUP")).any(|s| wanted.contains(s));
                    if !(fixture || after.contains(&f.name)) || !seen.insert(j) {
                        continue;
                    }
                    queue.push(j);
                    let other = &needs[j].1;
                    u.deps.extend(other.deps.iter().cloned());
                    u.reads.extend(other.reads.iter().cloned());
                    u.any |= other.any;
                    // CTest runs the fixtures of a selected test by itself, so they must have been built.
                    if fixture {
                        u.build.extend(other.build.iter().cloned());
                    }
                    u.deps.insert(needs[j].0.clone());
                }
            }
            let e = self.units.entry(key).or_default();
            e.build.extend(u.build);
            e.runs.extend(u.runs);
            e.scripts.extend(u.scripts);
            e.deps.extend(u.deps);
            e.reads.extend(u.reads);
            e.any |= u.any;
        }
        let keys: Vec<String> = self.units.keys().cloned().collect();
        for (key, u) in &mut self.units {
            u.deps.extend(templates.iter().cloned());
            if u.any {
                // "Every file" does not cover other tests' sources, and a script can run their programs.
                u.deps.extend(keys.iter().cloned());
                u.reads.insert("**".into());
            }
            u.deps.remove(key);
            self.sources.extend(u.deps.iter().cloned());
        }
        self.sources.extend(keys);
    }

    fn top_file(&self, paths: &Paths) -> String {
        paths.source_key("CMakeLists.txt").unwrap_or_else(|| "CMakeLists.txt".into())
    }

    /// The target whose program a registered command runs, also behind `cmake -E env A=1`.
    pub fn program_of(&self, argv: &[String]) -> Option<&String> {
        let mut args = argv;
        let tool = args.first().map(|p| norm_slashes(p)).unwrap_or_default();
        if tool.rsplit('/').next().is_some_and(|n| n.trim_end_matches(".exe") == "cmake") && args.get(1).map(String::as_str) == Some("-E") && args.get(2).map(String::as_str) == Some("env") {
            args = &args[3..];
            while args.first().is_some_and(|a| a.starts_with("--") || a.contains('=')) {
                args = &args[1..];
            }
        }
        let p = clean(&norm_slashes(args.first()?));
        self.programs.get(&p).or_else(|| self.programs.get(&format!("{p}.exe")))
    }
}

/// The source that stands for a test program: the one named like it, else the one with `main`, else its first.
fn main_source<'a>(t: &'a Target, repo: &Path) -> Option<&'a str> {
    let plain = |s: &str| s.to_ascii_lowercase().replace(['-', '.'], "_");
    let named = t.compiled.iter().find(|s| plain(crate::util::stem(s)) == plain(&t.name));
    let has_main = |s: &&String| std::fs::read(repo.join(s)).is_ok_and(|b| crate::cfamily::defines_main(&String::from_utf8_lossy(&b)));
    named.or_else(|| t.compiled.iter().find(has_main)).or(t.compiled.first()).map(String::as_str)
}

struct Built<'a> {
    targets: &'a BTreeMap<String, Target>,
    paths: &'a Paths,
    rules: &'a rules::Rules,
    repo: &'a Path,
}

impl Built<'_> {
    /// Every repository file that goes into a target: its sources, those of all targets it depends on, and what their
    /// generated files are made from.
    fn closure(&self, id: &str) -> Unit {
        let mut u = Unit::default();
        let mut seen = BTreeSet::from([id.to_string()]);
        let mut queue = vec![id.to_string()];
        let mut generated: BTreeSet<&String> = BTreeSet::new();
        while let Some(id) = queue.pop() {
            let Some(t) = self.targets.get(&id) else { continue };
            u.deps.extend(t.sources.iter().cloned());
            generated.extend(&t.generated);
            queue.extend(t.depends.iter().filter(|d| seen.insert(d.to_string())).cloned());
        }
        let mut files: Vec<String> = generated.into_iter().cloned().collect();
        let mut done: BTreeSet<String> = files.iter().cloned().collect();
        while let Some(f) = files.pop() {
            let inputs = match self.rules {
                Some(r) => r.get(&f),
                // A build system whose files are not read here: what a generated file is made from is unknown.
                None => {
                    u.any = true;
                    continue;
                }
            };
            for i in inputs.into_iter().flatten() {
                match self.paths.key(i) {
                    Some(k) if self.repo.join(&k).is_dir() => u.any = true,
                    Some(k) => drop(u.deps.insert(k)),
                    None if self.paths.in_build(i) && done.insert(i.clone()) => files.push(i.clone()),
                    None => {}
                }
            }
            // Generated code includes files of the project that no source of the project mentions.
            if cfamily::owns_ext(&f) && inputs.is_some() {
                let path = Path::new(&f);
                if path.exists() {
                    u.deps.extend(included_files(path, "", self.repo));
                } else {
                    u.any = true;
                }
            }
        }
        u
    }
}

/// The repository files a file outside the graph includes, looked up beside `rel` and from the root. A name that is not
/// there is left to the include scan of the sources themselves.
fn included_files(file: &Path, rel: &str, repo: &Path) -> Vec<String> {
    let text = std::fs::read(file).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let dir = trimtest_core::adapter::parent(rel);
    cfamily::includes(&text)
        .iter()
        .map(|s| s.trim_start_matches("next").trim_matches(['"', '<', '>']).to_string())
        .flat_map(|p| [trimtest_core::adapter::join(dir, &p), p])
        .filter_map(|p| normalize(&p))
        .filter(|p| !p.is_empty() && repo.join(p).is_file())
        .collect()
}

/// Globs of the repository files and directories that an argument or definition names by absolute path. The project's
/// own root is left out: it says nothing, and the tests that use it name the file they open.
fn handed(text: &str, paths: &Paths, repo: &Path) -> Vec<String> {
    let text = norm_slashes(text);
    let mut out = Vec::new();
    for word in text.split(['"', '\'', '=', ';', ',', ' ', '\t']).flat_map(|w| if w.as_bytes().get(1) == Some(&b':') { vec![w] } else { w.split(':').collect() }) {
        // `-I/x` and `-DX=/x`: an include directory is not something the test reads.
        if !(word.starts_with('/') || word.as_bytes().get(1) == Some(&b':')) {
            continue;
        }
        let abs = clean(word);
        let Some(k) = paths.key(&abs).filter(|k| !k.is_empty() && abs != paths.source) else { continue };
        let glob = trimtest_core::glob::escape(&k);
        let at = repo.join(&k);
        if at.is_dir() {
            out.push(format!("{glob}/**"));
        } else if at.is_file() {
            out.push(glob);
        }
    }
    out
}

/// Is there a compiled-looking source, newer than the answer, that no target lists?
fn new_source(source: &Path, build: &Path, m: &Model, repo: &Path, written: SystemTime) -> bool {
    let compiled = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "c" | "cc" | "cpp" | "cxx" | "c++" | "cu" | "m" | "mm"));
    let build = build.to_path_buf();
    ignore::WalkBuilder::new(source)
        .hidden(false)
        .require_git(false)
        .filter_entry(move |e| !trimtest_core::select::skip_entry(e) && e.path() != build)
        .build()
        .flatten()
        .filter(|e| compiled(e.path()) && e.metadata().ok().and_then(|x| x.modified().ok()).is_some_and(|t| t > written))
        .any(|e| trimtest_core::adapter::to_key(repo, e.path()).is_some_and(|k| !m.sources.contains(&k)))
}
