//! Which shell scripts of a repository are tests, and how each one is run.
use super::learned::{Asked, Learned};
use super::lex;
use super::reach::{ends_in, uses, uses_asking, variables, Here, Known, Uses, MAX_ROUNDS};
use super::start;
use crate::util::{ext, file_name, re};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::OnceLock;
use trimtest_core::adapter::{join, normalize, parent, to_key};
use trimtest_core::{glob, hash_str};

/// Following one script can take a tenth of a second, so a few are worth a core.
const SCRIPTS_A_CORE: usize = 4;
const SHELL_EXT: &[&str] = &["sh", "bash", "zsh", "ksh", "bats"];
/// Folders of somebody else's code.
const VENDORED: &[&str] =
    &["vendor", "vendored", "third_party", "third-party", "thirdparty", "external", "extern", "submodules", "node_modules", "bats-core", "bats-support", "bats-assert", "bats-file", "bats-mock"];
/// Folders with files that tests work on.
const DATA_DIRS: &[&str] = &["fixture", "fixtures", "__fixtures__", "testdata", "test_data", "test-data", "golden", "snapshots", "mocks", "stubs"];
/// Folders with scripts that tests use. A bats file there is still a test.
const SUPPORT: &[&str] = &["helpers", "helper", "support", "lib", "libs", "libexec", "manual", "templates"];
const TEST_DIRS: &[&str] = &["test", "tests", "__tests__", "spec", "specs"];

/// What the repository says about its shell tests, apart from the scripts themselves.
#[derive(Default)]
pub struct Named {
    /// Scripts that a test command of a Makefile or `package.json` names.
    pub by_build: BTreeSet<String>,
    /// Those, and the scripts a CI workflow names.
    pub by_ci: BTreeSet<String>,
    /// A build file or CI workflow names bashunit.
    pub bashunit: bool,
    /// Scripts that are always started with arguments there: each list of them, an empty one for a start without.
    pub args: BTreeMap<String, BTreeSet<Vec<String>>>,
    /// Files that bashunit loads first, and whether it has to be told.
    pub bootstraps: BTreeSet<(String, bool)>,
}

/// Everything read from the repository at once.
pub struct Files {
    /// What the functions do was worked out to the end.
    pub settled: bool,
    /// What each script uses, by the hash of its text.
    pub read: HashMap<String, Uses>,
    pub known: Known,
    pub named: Named,
    /// First lines (`#!`) of the shell scripts that have one.
    pub shebang: BTreeMap<String, String>,
    /// Scripts (by path) and functions (by name) that can use any file below the folder they are started in, and why.
    pub anywhere: BTreeMap<String, String>,
    pub anywhere_in: BTreeMap<String, String>,
    /// Scripts that start builds or other test runners.
    pub runners: BTreeSet<String>,
    /// Scripts that work on another machine, themselves or through a script they run.
    pub remote: BTreeSet<String>,
    /// Folders that hold a copy of bats, and files that are a copy of bashunit.
    pub bats: BTreeSet<String>,
    /// Tests that only define functions, which bashunit calls.
    pub bashunit: BTreeSet<String>,
}

pub fn is_shell_line(line: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^#!.*[/ ](?:ba|z|da|k|a|mk)?sh\b|^#!.*[/ ]bats\b").is_match(line)
}

/// Files that are no script, whatever sources or names them.
fn is_data(name: &str) -> bool {
    const DATA: &[&str] = &[
        "md", "mdx", "rst", "txt", "adoc", "html", "htm", "css", "scss", "less", "svg", "png", "jpg", "jpeg", "gif", "ico", "webp", "pdf", "json", "jsonl", "json5", "yml", "yaml", "toml", "xml",
        "csv", "tsv", "sql", "lock", "snap", "log", "diff", "patch", "map", "zip", "gz", "tar", "tgz", "xz", "bz2", "jar", "wasm", "so", "a", "o", "exe", "dll", "dylib", "woff", "woff2", "ttf",
        "otf", "eot", "mp3", "mp4", "webm", "wav", "bin", "po", "mo", "pot", "ipynb", "proto", "graphql",
    ];
    DATA.contains(&ext(name).to_ascii_lowercase().as_str()) || trimtest_core::select::CODE_EXT.contains(&ext(name))
}

/// Can a file with this name be a script without saying so in its extension?
fn may_be_script(name: &str) -> bool {
    !name.starts_with('.') && (!name.contains('.') || !is_data(name))
}

pub fn first_line(path: &Path) -> String {
    use std::io::Read;
    let mut buf = [0u8; 160];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut buf)).unwrap_or(0);
    if !buf[..n].starts_with(b"#!") {
        return String::new();
    }
    String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string()
}

fn text(repo: &Path, rel: &str) -> String {
    std::fs::read(repo.join(rel)).map(|b| trimtest_core::adapter::normalize_eol(&String::from_utf8_lossy(&b)).into_owned()).unwrap_or_default()
}

impl Files {
    pub fn load(repo: &Path) -> Files {
        static ASSERT: OnceLock<Regex> = OnceLock::new();
        let mut all: Vec<String> = Vec::new();
        let walker = ignore::WalkBuilder::new(repo).hidden(false).require_git(false).follow_links(true).filter_entry(|e| !trimtest_core::select::skip_entry(e)).build();
        for e in walker.flatten() {
            if e.file_type().is_some_and(|t| t.is_file()) {
                all.extend(to_key(repo, e.path()));
            }
        }
        all.sort();
        // Not by `bin/bats`, which a `.gitignore` can hide.
        let mut bats: BTreeSet<String> = all
            .iter()
            .filter_map(|f| f.strip_suffix("libexec/bats-core/bats-exec-test").or_else(|| f.strip_suffix("libexec/bats-exec-test")))
            .map(|d| d.trim_end_matches('/').to_string())
            .filter(|d| !d.is_empty())
            .collect();
        // Its release is one file with everything in it. In its own repository that file loads the others.
        bats.extend(all.iter().filter(|f| file_name(f) == "bashunit" && re(&ASSERT, r"(?m)^(?:function\s+)?assert_same\s*\(").is_match(&text(repo, f))).cloned());
        let lines = trimtest_core::select::in_parallel(&all, |f| if SHELL_EXT.contains(&ext(f)) || may_be_script(file_name(f)) { first_line(&repo.join(f)) } else { String::new() });
        let mut known = Known::default();
        let mut shebang = BTreeMap::new();
        for (f, line) in all.iter().zip(&lines) {
            let name = file_name(f);
            known.by_name.entry(name.to_string()).or_default().push(f.clone());
            known.dirs.extend(parent(f).split('/').filter(|c| !c.is_empty()).map(String::from));
            if bats.iter().any(|d| trimtest_core::adapter::under_root(d, f)) {
                // A change there runs every test, and nothing else is to be learned from it.
                continue;
            }
            if SHELL_EXT.contains(&ext(f)) || is_shell_line(line) {
                known.shell.insert(f.clone());
                if !line.is_empty() {
                    shebang.insert(f.clone(), line.clone());
                }
            } else if !line.is_empty() || trimtest_core::select::CODE_EXT.contains(&ext(f)) || matches!(ext(f), "pl" | "pm" | "lua" | "ps1" | "cmd" | "bat" | "tcl" | "r" | "R") {
                known.programs.insert(f.clone());
            }
        }
        (known.built, known.declared) = built(repo, &all);

        // A sourced file is a script whatever it is called, and can source others.
        let mut scripts: BTreeMap<String, (String, lex::Script)> = BTreeMap::new();
        for _ in 0..5 {
            let new: Vec<String> = known.shell.iter().filter(|f| !scripts.contains_key(*f)).cloned().collect();
            let parsed = trimtest_core::select::in_parallel_from(SCRIPTS_A_CORE, &new, |f| {
                let src = text(repo, f);
                (hash_str(&src), lex::parse(&src))
            });
            let named = trimtest_core::select::in_parallel_from(SCRIPTS_A_CORE, &parsed, |(_, s)| uses(s, &known).scripts);
            let before = known.shell.len();
            for p in named.into_iter().flatten().filter(|p| !p.is_empty()) {
                let found = known.matching(&p.split('/').map(String::from).collect::<Vec<_>>());
                known.shell.extend(found.iter().filter(|f| !known.programs.contains(*f) && !is_data(f)).cloned().collect::<Vec<_>>());
            }
            scripts.extend(new.into_iter().zip(parsed));
            if known.shell.len() == before {
                break;
            }
        }
        let shell: Vec<String> = scripts.keys().cloned().collect();
        let (hashes, scripts): (Vec<String>, Vec<lex::Script>) = scripts.into_values().unzip();
        let mut remote: BTreeSet<String> = BTreeSet::new();
        let (mut runners, mut anywhere, mut anywhere_in): (BTreeSet<String>, BTreeMap<String, String>, BTreeMap<String, String>) = Default::default();
        known.funcs = scripts.iter().flat_map(|s| s.funcs.iter().cloned()).collect();
        for (f, s) in shell.iter().zip(&scripts).filter(|(f, _)| ext(f) != "bats") {
            for n in &s.funcs {
                known.defined.entry(n.clone()).or_default().push(f.clone());
            }
        }
        let vars = trimtest_core::select::in_parallel_from(SCRIPTS_A_CORE, &scripts, |s| variables(s, &known));
        for v in vars {
            for (name, values) in v {
                known.vars.entry(name).or_default().extend(values);
            }
        }
        for values in known.vars.values_mut().filter(|v| v.len() > 16) {
            *values = BTreeSet::from(["*".to_string()]);
        }
        let mut settled = false;
        // What each script was found to use, and what that depends on.
        let mut found: Vec<(Uses, Asked)> = Vec::new();
        let mut stale: Vec<usize> = (0..scripts.len()).collect();
        for _ in 0..MAX_ROUNDS {
            // What a function does decides where its callers go on, and what they can use through it. Nothing is
            // taken for granted at first, and every round adds what the one before has shown.
            let read = trimtest_core::select::in_parallel_from(SCRIPTS_A_CORE, &stale, |i| {
                let asked = Asked::default();
                (uses_asking(&scripts[*i], &known, &asked), asked)
            });
            if found.is_empty() {
                found = read;
            } else {
                stale.iter().zip(read).for_each(|(i, r)| found[*i] = r);
            }
            let of: BTreeMap<&String, &Uses> = shell.iter().zip(&found).map(|(f, (u, _))| (f, u)).collect();
            remote =
                of.iter().filter(|(_, u)| u.remote || u.here.scripts.iter().chain(&u.there.scripts).any(|p| known.named(p).iter().any(|f| remote.contains(f)))).map(|(f, _)| f.to_string()).collect();
            runners = of.iter().filter(|(_, u)| u.starts_tools).map(|(f, _)| f.to_string()).collect();
            (anywhere, anywhere_in) = reach_current(&of, &known);
            let all: Vec<_> = shell.iter().zip(&scripts).zip(&found).map(|((f, s), (u, _))| (f, &s.funcs, u)).collect();
            let new = Learned::new(&all, |p| known.named(p).to_vec());
            if known.learned == new {
                settled = true;
                break;
            }
            let changed = known.learned.changed(&new);
            stale = (0..found.len()).filter(|i| found[*i].1.is_stale(&changed)).collect();
            known.learned = new;
        }
        let named = Named::load(repo, &all, &known);
        let uses_bashunit = named.bashunit || all.iter().any(|f| matches!(file_name(f), "bashunit" | ".bashunitrc"));
        let bashunit = shell.iter().zip(&scripts).filter(|(f, s)| uses_bashunit && ext(f) != "bats" && stem(f).ends_with("test") && start::leaves_tests_uncalled(s)).map(|(f, _)| f.clone()).collect();
        // What was read last is what every later reading would find. Without an end to it, that is not so.
        let read = if settled { hashes.into_iter().zip(found.into_iter().map(|(u, _)| u)).collect() } else { HashMap::new() };
        Files { settled, read, known, named, shebang, anywhere, anywhere_in, runners, remote, bats, bashunit }
    }

    /// Is every file with this path ending a shell script, and is there one?
    pub fn only_scripts(&self, end: &str) -> bool {
        let found = self.known.matching(&end.split('/').map(String::from).collect::<Vec<_>>());
        !found.is_empty() && found.iter().all(|f| self.known.shell.contains(f))
    }

    /// Is this file part of a copy of bats?
    pub fn is_framework(&self, rel: &str) -> bool {
        self.bats.iter().any(|d| trimtest_core::adapter::under_root(d, rel))
    }

    fn vendored(&self, rel: &str) -> bool {
        parent(rel).split('/').any(|c| VENDORED.contains(&c)) || self.is_framework(rel)
    }

    /// Is this script a test that runs on its own?
    pub fn is_test(&self, rel: &str, src: &str) -> bool {
        let dirs: Vec<&str> = parent(rel).split('/').filter(|c| !c.is_empty()).collect();
        if !self.known.shell.contains(rel) || self.vendored(rel) || dirs.iter().any(|d| DATA_DIRS.contains(d)) {
            return false;
        }
        if self.is_bats(rel) || self.bashunit.contains(rel) {
            return true;
        }
        if self.named.bootstraps.iter().any(|(b, _)| b == rel) {
            return false;
        }
        if dirs.iter().any(|d| SUPPORT.contains(d)) {
            return false;
        }
        let stem = stem(rel);
        if file_name(rel) == "shunit2" {
            return false;
        }
        if is_shunit2(src) {
            return true;
        }
        // `test_config.sh` can be either: it is a test when it is run as one, or when nothing sources it.
        let run = self.named.by_build.contains(rel) && !stem.contains("helper");
        if is_helper(&stem) && !run && (stem.contains("helper") || self.known.learned.loaders(rel).any(|f| !runs_tests(&self::stem(f)))) {
            return false;
        }
        // `edit-failed-tests` is a command for people, `list_tests.sh` tests a list.
        let works_on_tests = || {
            ext(rel).is_empty()
                && !self.named.by_ci.contains(rel)
                && ["edit", "list", "generate", "create", "new", "add", "update", "clean"].iter().any(|v| stem.strip_prefix(v).is_some_and(|r| r.starts_with(['-', '_'])))
                && stem.ends_with("tests")
        };
        let runner = is_runner(&stem) || works_on_tests();
        let prepares = ["setup", "install", "build", "start", "prepare"].iter().any(|p| stem.starts_with(p));
        if dirs.iter().any(|d| TEST_DIRS.contains(d)) {
            return !runner && (is_test_name(&stem) || !prepares && self.named.by_build.contains(rel) && !self.runners.contains(rel));
        }
        // Elsewhere a name is not enough: `scripts/test-mail.sh` may send a mail. CI has to run it too.
        !runner && starts_like_test(&stem) && self.named.by_ci.contains(rel) && !self.runners.contains(rel) && !self.remote.contains(rel)
    }

    pub fn is_bats(&self, rel: &str) -> bool {
        ext(rel) == "bats" || self.shebang.get(rel).is_some_and(|l| l.contains("bats"))
    }
}

/// `tests/a_test.sh` is `a_test`, `a.test.zsh` is `a.test`.
fn stem(rel: &str) -> String {
    let n = file_name(rel);
    let n = if SHELL_EXT.contains(&ext(n)) { n.rsplit_once('.').map_or(n, |(s, _)| s) } else { n };
    n.to_ascii_lowercase()
}

fn is_helper(stem: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^tests?[-_.]?(?:helpers?|utils?|lib|library|common|functions?|funcs|fixtures?|setup|env|harness|data|config|mocks?|support|base|init|framework)$|[-_](?:helpers?|utils?|lib|common)$|^setup_suite$").is_match(stem)
}

fn is_runner(stem: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^(?:run|all|ci)(?:[-_.]|tests?$)|^tests?[-_](?:all|runner)$|[-_]runner$").is_match(stem)
}

/// `run.sh` sources tests to run them, not because they are helpers.
fn runs_tests(stem: &str) -> bool {
    is_runner(stem) || matches!(stem, "run" | "all" | "ci" | "test" | "tests")
}

fn starts_like_test(stem: &str) -> bool {
    stem.starts_with("test-") || stem.starts_with("test_") || stem.ends_with(".test")
}

fn is_test_name(stem: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^tests?$|^tests?[-_.]|[-_.](?:tests?|spec)$").is_match(stem)
}

/// Does the script load shunit2, which runs the `test*` functions of the file that loads it?
fn is_shunit2(src: &str) -> bool {
    static LOADS: OnceLock<Regex> = OnceLock::new();
    static TESTS: OnceLock<Regex> = OnceLock::new();
    re(&LOADS, r"(?m)^\s*(?:\.|source)\s+[^#\n]*(?:shunit2|SHUNIT2?)\b").is_match(src) && re(&TESTS, r"(?m)^\s*(?:function\s+)?test\w*\s*(?:\(\s*\)|\{)").is_match(src)
}

/// Why a script or function can use any file below the folder it is started in, itself or through what it goes on with.
pub fn from_here(h: &Here, known: &Known, scripts: &BTreeMap<String, String>, funcs: &BTreeMap<String, String>) -> Option<String> {
    let ends = |p: &String| known.matching(&p.split('/').map(String::from).collect::<Vec<_>>()).iter().find_map(|f| scripts.get(f).cloned());
    h.any.clone().or_else(|| h.funcs.iter().find_map(|f| funcs.get(f).cloned())).or_else(|| h.scripts.iter().find_map(ends))
}

fn reach_current(of: &BTreeMap<&String, &Uses>, known: &Known) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let (mut scripts, mut funcs) = (BTreeMap::new(), BTreeMap::new());
    loop {
        let before = scripts.len() + funcs.len();
        for (f, u) in of {
            if !scripts.contains_key(*f) {
                if let Some(why) = from_here(&u.here, known, &scripts, &funcs) {
                    scripts.insert(f.to_string(), why);
                }
            }
            // Nothing calls into a bats file but bats.
            for (n, h) in u.funcs.iter().filter(|_| ext(f) != "bats") {
                if !funcs.contains_key(n) {
                    if let Some(why) = from_here(h, known, &scripts, &funcs) {
                        funcs.insert(n.clone(), why);
                    }
                }
            }
        }
        if scripts.len() + funcs.len() == before {
            return (scripts, funcs);
        }
    }
}

/// The words of the build files, and the programs that are called like their folder or file.
fn built(repo: &Path, all: &[String]) -> (BTreeSet<String>, BTreeSet<String>) {
    static NAME: OnceLock<Regex> = OnceLock::new();
    let is_build = |f: &str| {
        let n = file_name(f);
        matches!(
            n,
            "Cargo.toml"
                | "package.json"
                | "pyproject.toml"
                | "setup.py"
                | "setup.cfg"
                | "go.mod"
                | "CMakeLists.txt"
                | "meson.build"
                | "configure.ac"
                | "Makefile.am"
                | "GNUmakefile"
                | "Package.swift"
                | "build.zig"
                | "build.xml"
        ) || matches!(n, "justfile" | "Justfile" | "Taskfile.yml" | "Rakefile" | "SConstruct" | "BUILD" | "BUILD.bazel" | "pubspec.yaml" | "mix.exs" | "pom.xml")
            || n.to_ascii_lowercase().starts_with("makefile")
            || matches!(ext(n), "mk" | "cmake" | "gradle" | "kts" | "csproj" | "fsproj" | "cabal" | "gemspec" | "nix")
    };
    let (mut out, mut declared) = (BTreeSet::new(), BTreeSet::new());
    for f in all {
        if is_build(f) {
            let src = text(repo, f);
            match file_name(f) {
                "Cargo.toml" => declared.extend(re(&NAME, r#"(?m)^name\s*=\s*["']([^"']+)"#).captures_iter(&src).map(|c| c[1].to_string())),
                "package.json" => {
                    let pkg: serde_json::Value = serde_json::from_str(&src).unwrap_or_default();
                    match &pkg["bin"] {
                        serde_json::Value::Object(o) => declared.extend(o.keys().cloned()),
                        serde_json::Value::String(_) => declared.extend(pkg["name"].as_str().map(|n| file_name(n).to_string())),
                        _ => {}
                    }
                }
                "pyproject.toml" => declared.extend(
                    src.split("\n[")
                        .filter(|s| s.starts_with("project.scripts]") || s.starts_with("tool.poetry.scripts]"))
                        .flat_map(|s| s.lines().skip(1).filter_map(|l| l.split_once('=')).map(|(n, _)| n.trim().trim_matches(['"', '\'']).to_string())),
                ),
                "go.mod" => declared.extend(src.lines().find_map(|l| l.strip_prefix("module ")).map(|m| file_name(m.trim()).to_string())),
                _ => {}
            }
            out.extend(src.split(|c: char| !(c.is_alphanumeric() || "_-.+".contains(c))).filter(|w| w.len() > 1 && !w.starts_with(['-', '.'])).map(String::from));
            if file_name(f) == "configure.ac" {
                out.insert("configure".into());
            }
            out.insert(f.rsplit_once('.').map_or(f.as_str(), |(s, _)| file_name(s)).to_string());
        } else if f.ends_with("/main.go") || f.contains("src/bin/") || parent(f).contains("cmd/") && f.ends_with(".go") {
            declared.insert(file_name(parent(f)).to_string());
            declared.insert(file_name(f).split('.').next().unwrap_or("").to_string());
        }
    }
    declared.remove("main");
    declared.remove("");
    out.extend(declared.iter().cloned());
    (out, declared)
}

impl Named {
    fn load(repo: &Path, all: &[String], known: &Known) -> Named {
        let mut out = Named::default();
        let (mut make, mut aside, mut ci): (Vec<String>, Vec<String>, Vec<String>) = Default::default();
        let settings = [".env", ".bashunitrc"].map(|f| text(repo, f));
        let mut main: Vec<String> = Vec::new();
        for f in all {
            let n = file_name(f);
            if matches!(n, "Makefile" | "makefile" | "GNUmakefile" | "Makefile.am") || ext(n) == "mk" {
                let src = text(repo, f);
                out.by_build.extend(words(&make_tests(&src), parent(f), known));
                out.by_ci.extend(words(&src, parent(f), known));
                out.bashunit |= src.contains("bashunit");
                make.push(src.replace("\\\n", " "));
            } else if n == "package.json" {
                let pkg: serde_json::Value = serde_json::from_str(&text(repo, f)).unwrap_or_default();
                let scripts = pkg["scripts"].as_object().cloned().unwrap_or_default();
                let run: String = scripts.iter().filter(|(k, _)| is_test_target(k)).filter_map(|(_, v)| v.as_str()).collect::<Vec<_>>().join("\n");
                out.by_build.extend(words(&run, parent(f), known));
                out.bashunit |= run.contains("bashunit");
                for (k, v) in scripts.iter().filter(|(k, _)| is_test_target(k)) {
                    if is_main(k) { &mut main } else { &mut aside }.extend(v.as_str().map(String::from));
                }
            } else if (f.contains(".github/") || f.contains(".circleci/") || n == ".gitlab-ci.yml" || n == ".travis.yml" || n == "azure-pipelines.yml") && matches!(ext(f), "yml" | "yaml") {
                let src = text(repo, f);
                out.by_ci.extend(words(&src, "", known));
                out.bashunit |= src.contains("bashunit");
                ci.push(start::of_ci(&src));
            }
        }
        out.by_ci.extend(out.by_build.iter().cloned());
        let sets = start::make_sets(make.iter().map(|m| m.as_str()));
        let [all, other] = main_and_aside(&make.join("\n")).map(|r| start::of_make(&r, &sets));
        main.push(all);
        aside.push(other);
        out.bootstraps = settings.iter().chain(&main).chain(&aside).chain(&ci).flat_map(|c| start::bootstraps(c)).collect();
        let started = |path: &str| {
            // Without the variable or the dots that it starts with.
            let end = path.rsplit_once(['$', '}']).map_or(path, |(_, r)| r.split_once('/').map_or(r, |(_, r)| r)).trim_start_matches(['.', '/']);
            let same = known.by_name.get(file_name(end)).into_iter().flatten();
            same.filter(|f| trimtest_core::adapter::under_root(end, f) || f.ends_with(&format!("/{end}"))).cloned().collect::<Vec<_>>()
        };
        let found = |texts: &[String], is_aside: bool| {
            let mut found: BTreeMap<String, BTreeSet<Vec<String>>> = BTreeMap::new();
            for s in trimtest_core::select::in_parallel(texts, |c| start::starts(c)).into_iter().flatten() {
                // Where they are computed, or would rewrite what the test expects, it runs without them.
                let args = s.args.filter(|a| !a.iter().any(|a| start::rewrites(a, is_aside))).unwrap_or_default();
                for f in started(&s.path) {
                    found.entry(f).or_default().insert(args.clone());
                }
            }
            found
        };
        // `tests/a.sh --list` somewhere is no reason to test less, so a test always runs without arguments, too. Neither a
        // Makefile nor the script shows for certain that it never does.
        let mut starts = found(&ci, true);
        for (f, lists) in found(&aside, true).into_iter().chain(found(&main, false)) {
            starts.entry(f).or_default().extend(lists);
        }
        starts.retain(|f, lists| {
            lists.remove(&Vec::new());
            !lists.is_empty() && out.by_ci.contains(f) && ext(f) != "bats"
        });
        starts.values_mut().for_each(|lists| lists.extend([Vec::new()]));
        out.args = starts;
        out
    }
}

fn is_test_target(name: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^(?:[\w./-]*[-_.:/])?(?:tests?|check|bats|spec)(?:[-_.:/].*)?$").is_match(name)
}

/// The rules of a Makefile: the targets and the lines of each.
fn rules(src: &str) -> Vec<(Vec<&str>, Vec<&str>)> {
    static RULE: OnceLock<Regex> = OnceLock::new();
    let mut rules: Vec<(Vec<&str>, Vec<&str>)> = Vec::new();
    for line in src.lines() {
        if let Some(c) = re(&RULE, r"^([^\s#:=][^:=#]*):(?:[^=]|$)").captures(line) {
            rules.push((c.get(1).unwrap().as_str().split_whitespace().collect(), Vec::new()));
        }
        if let Some((_, lines)) = rules.last_mut() {
            lines.push(line);
        }
    }
    rules
}

fn recipes<'a>(rules: &[(Vec<&'a str>, Vec<&'a str>)], wanted: impl Fn(&str) -> bool) -> String {
    rules.iter().filter(|(ts, _)| ts.iter().any(|t| wanted(t))).flat_map(|(_, l)| l).flat_map(|l| [*l, "\n"]).collect()
}

/// A target that runs the tests, and not one thing about them (`test-update`).
fn is_main(target: &str) -> bool {
    matches!(target, "test" | "tests" | "check")
}

/// The recipes of `test` with those that it needs or calls, and then the ones of the other targets for tests.
fn main_and_aside(src: &str) -> [String; 2] {
    static CALL: OnceLock<Regex> = OnceLock::new();
    let rules = rules(src);
    let mut main: BTreeSet<&str> = rules.iter().flat_map(|(t, _)| t).filter(|t| is_main(t)).copied().collect();
    let mut todo: Vec<&str> = main.iter().copied().collect();
    while let Some(t) = todo.pop() {
        for (_, lines) in rules.iter().filter(|(ts, _)| ts.contains(&t)) {
            let needs = lines[0].split_once(':').map_or("", |(_, r)| r).split(';').next().unwrap_or("").split_whitespace();
            let calls = lines.iter().flat_map(|l| re(&CALL, r"(?:\$[({]MAKE[)}]|\bmake)\s+([^;|&\n]*)").captures_iter(l)).flat_map(|c| c.get(1).unwrap().as_str().split_whitespace());
            todo.extend(needs.chain(calls).filter(|n| main.insert(n)));
        }
    }
    [recipes(&rules, |t| main.contains(t)), recipes(&rules, |t| is_for_tests(t) && !main.contains(t))]
}

fn is_for_tests(target: &str) -> bool {
    is_test_target(target) || target.starts_with("test")
}

/// The recipes of the test targets of a Makefile, the variables they use, and the `TESTS` of automake.
fn make_tests(src: &str) -> String {
    static SET: OnceLock<Regex> = OnceLock::new();
    static USE: OnceLock<Regex> = OnceLock::new();
    let src = src.replace("\\\n", " ");
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    for c in re(&SET, r"(?m)^\s*(?:export\s+|override\s+)?([\w.-]+)\s*[:+?!]{0,2}=(.*)$").captures_iter(&src) {
        vars.entry(c[1].to_string()).or_default().push_str(&format!(" {}", &c[2]));
    }
    let mut out = recipes(&rules(&src), is_for_tests);
    for name in ["TESTS", "check_SCRIPTS", "dist_check_SCRIPTS", "TEST_PROGS"] {
        if let Some(v) = vars.get(name) {
            out.push_str(v);
            out.push('\n');
        }
    }
    // Variables can hold variables.
    for _ in 0..3 {
        out = re(&USE, r"\$[({]([\w.-]+)[)}]").replace_all(&out, |c: &regex::Captures| vars.get(&c[1]).cloned().unwrap_or_else(|| "$".to_string())).into_owned();
        if out.len() > 1 << 20 {
            break;
        }
    }
    out
}

/// The shell scripts of the repository that the words of `src` name, as seen from the folder `dir` or the top.
fn words(src: &str, dir: &str, known: &Known) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for w in src.split(|c: char| c.is_whitespace() || "\"'`;|&<>(),=".contains(c)).filter(|w| !w.is_empty()) {
        // `$(CURDIR)/tests/a.sh` and `$$dir/a.sh`.
        let w = w.rsplit_once(['$', '}', ')']).map_or(w, |(_, r)| r).trim_start_matches('/');
        for base in [dir, ""] {
            let Some(path) = normalize(&join(base, w)).filter(|p| !p.is_empty()) else { continue };
            if path.contains('*') {
                if path.trim_matches(['*', '/']).is_empty() {
                    continue;
                }
                out.extend(known.shell.iter().filter(|f| glob::matches_segments(&path, f)).cloned());
            } else if known.shell.contains(&path) {
                out.insert(path);
            }
        }
        // `cd tests && ./a.sh`: only when the name says which one it is.
        if let Some(name) = w.strip_prefix("./") {
            let mut same = known.by_name.get(name).into_iter().flatten().filter(|f| known.shell.contains(*f) && ends_in(f, &[name.to_string()]));
            if let (Some(one), None) = (same.next(), same.next()) {
                out.insert(one.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(files: &[(&str, &str)]) -> (tempfile::TempDir, Files) {
        let d = tempfile::tempdir().unwrap();
        for (p, src) in files {
            std::fs::create_dir_all(d.path().join(p).parent().unwrap()).unwrap();
            std::fs::write(d.path().join(p), src).unwrap();
        }
        let f = Files::load(d.path());
        (d, f)
    }

    fn tests_of(files: &[(&str, &str)]) -> Vec<String> {
        let (_d, f) = repo(files);
        files.iter().filter(|(p, src)| f.is_test(p, src)).map(|(p, _)| p.to_string()).collect()
    }

    #[test]
    fn bats_and_shunit2_files_are_tests_wherever_they_are() {
        let shunit = "testA() { assertTrue true; }\n. ./shunit2\n";
        let found = tests_of(&[
            ("src/a.bats", "@test \"a\" { true; }\n"),
            ("checks/b", "#!/usr/bin/env bats\n@test \"a\" { true; }\n"),
            ("src/c.sh", shunit),
            ("shunit2", "#!/bin/sh\n"),
            ("test/fixtures/d.bats", "@test \"a\" { false; }\n"),
            ("test/bats/bin/bats", "#!/usr/bin/env bash\n"),
            ("test/bats/libexec/bats-core/bats-exec-test", "#!/usr/bin/env bash\n"),
            ("test/bats/test/e.bats", "@test \"a\" { true; }\n"),
            ("vendor/x/f.bats", "@test \"a\" { true; }\n"),
        ]);
        assert_eq!(found, ["src/a.bats", "checks/b", "src/c.sh"]);
    }

    #[test]
    fn plain_scripts_need_a_test_folder_and_a_test_name() {
        let t = "#!/bin/sh\ntrue\n";
        let found = tests_of(&[
            ("tests/test-a.sh", t),
            ("tests/x/b_test.sh", t),
            ("plugins/c/tests/c.test.zsh", t),
            ("tests/d-test", t),
            ("tests/test-helpers.sh", t),
            ("tests/run-tests.sh", t),
            ("tests/smoke.sh", t),
            ("tests/notes-test", "no script\n"),
            ("scripts/test-mail.sh", t),
        ]);
        assert_eq!(found, ["tests/test-a.sh", "tests/x/b_test.sh", "plugins/c/tests/c.test.zsh", "tests/d-test"]);
    }

    #[test]
    fn a_test_script_outside_a_test_folder_counts_when_ci_runs_it() {
        let t = "#!/bin/sh\ntrue\n";
        let found = tests_of(&[
            ("scripts/test-a.sh", t),
            ("scripts/test-b.sh", t),
            ("scripts/test-all-code.sh", "#!/bin/sh\ncargo test\n"),
            ("scripts/deploy.sh", t),
            ("scripts/test-far.sh", "#!/bin/sh\n\"$(dirname \"$0\")/far.sh\" run\n"),
            ("scripts/far.sh", "#!/bin/sh\nssh host \"$@\"\n"),
            (".github/workflows/ci.yml", "      run: |\n        bash scripts/test-a.sh scripts/test-far.sh\n        scripts/test-all-code.sh\n        ./scripts/deploy.sh\n"),
        ]);
        assert_eq!(found, ["scripts/test-a.sh"]);
    }

    #[test]
    fn scripts_a_makefile_runs_as_tests_are_tests() {
        let t = "#!/bin/sh\ntrue\n";
        let make = "SMOKE = tests/smoke.sh \\\n  tests/more.sh\nbuild:\n\t./tests/prepare.sh\ntest: build\n\t$(SMOKE)\n\tfor t in tests/cases/*.sh; do sh $$t || exit 1; done\n\t./tests/run-all.sh\ncheck-style:\n\tsh tools/style.sh\n";
        let files = [("tests/smoke.sh", t), ("tests/more.sh", t), ("tests/prepare.sh", t), ("tests/cases/one.sh", t), ("tests/run-all.sh", t), ("tools/style.sh", t)];
        let mut all = files.to_vec();
        all.push(("Makefile", make));
        assert_eq!(tests_of(&all), ["tests/smoke.sh", "tests/more.sh", "tests/cases/one.sh"]);

        let mut all = files.to_vec();
        all.push(("Makefile.am", "TESTS = tests/smoke.sh\n"));
        all.push(("package.json", r#"{"scripts": {"test:shell": "bash tests/more.sh", "start": "sh tests/prepare.sh"}}"#));
        assert_eq!(tests_of(&all), ["tests/smoke.sh", "tests/more.sh"]);
    }

    #[test]
    fn a_sourced_file_is_a_script_whatever_it_is_called() {
        let (_d, f) = repo(&[("tests/test-a.sh", ". ./common\n"), ("tests/common", ". ../conf/more.inc\n"), ("conf/more.inc", "helper() { true; }\n"), ("conf/other.inc", "x\n")]);
        assert!(f.known.shell.contains("tests/common") && f.known.shell.contains("conf/more.inc") && !f.known.shell.contains("conf/other.inc"));
        assert!(f.known.funcs.contains("helper"));
    }

    /// A script is read again only when something it asked about has changed. So at the end, reading all of them once more
    /// must find nothing else, however they depend on each other.
    #[test]
    fn every_script_is_read_as_often_as_it_has_to_be() {
        const LINES: &[&str] = &[
            ". lib/NAME.sh",
            "source \"$(dirname \"$0\")/NAME.sh\"",
            "fNAME",
            "fNAME make",
            "run fNAME",
            "cd /tmp/x",
            "fNAME() { cd /tmp/x; }",
            "fNAME() { \"$@\"; }",
            "fNAME() { cat \"$1/$2\"; }",
            "fNAME() { make; }",
            "fNAME() { fOTHER; }",
            "fNAME() { fOTHER \"$@\"; }",
            "for t in $(compgen -A function); do \"$t\"; done",
            "fNAME() { for t in $(compgen -A function); do $t; done; }",
            "sh lib/NAME.sh \"$PWD\"",
            "fNAME \"$(dirname \"$0\")/..\"",
            "make",
            "fNAME() { . lib/OTHER.sh; }",
        ];
        let mut seed = 7u64;
        let mut pick = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let mut later = 0;
        for round in 0..150 {
            let d = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(d.path().join("lib")).unwrap();
            let names = ["a", "b", "c", "d", "e"];
            let mut texts = Vec::new();
            for n in names {
                let lines: Vec<String> = (0..1 + pick(5)).map(|_| LINES[pick(LINES.len())].replace("NAME", names[pick(5)]).replace("OTHER", names[pick(5)])).collect();
                let text = lines.join("\n") + "\n";
                std::fs::write(d.path().join(format!("lib/{n}.sh")), &text).unwrap();
                texts.push(text);
            }
            let mut f = Files::load(d.path());
            if !f.settled {
                continue;
            }
            for t in &texts {
                let script = lex::parse(t);
                assert_eq!(f.read[&hash_str(t)], uses(&script, &f.known), "round {round}: {t}\nof {texts:#?}");
            }
            f.known.learned = Learned::default();
            later += texts.iter().filter(|t| f.read[&hash_str(t)] != uses(&lex::parse(t), &f.known)).count();
        }
        assert!(later > 20, "only {later} scripts depend on what others do, so this says little");
    }
}
