//! Per-ecosystem adapters and project detection.
mod android_instr;
mod bazel;
mod cfamily;
mod claudeplugins;
mod cmake;
mod cov;
#[cfg(test)]
mod pw_cov_test;
#[cfg(all(test, unix))]
mod vitest_check_test;
pub use cov::{IncompleteCoverage, NotMeasured};
mod dart;
mod detox;
mod dotnet;
mod elixir;
#[cfg(fuzzing)]
#[doc(hidden)]
pub mod fuzzing;
mod go;
mod js;
mod jsconfig;
mod jsdiscovery;
mod jsreach;
mod jsrunners;
mod jswebserver;
mod jvm;
mod maestro;
mod meson;
mod mobile;
mod nodescripts;
mod pathdeps;
mod pbxproj;
mod pester;
mod php;
mod python;
mod ruby;
mod rust;
mod shell;
mod sql;
mod swift;
mod util;
mod workflow;
mod xcode;
mod zig;

use ignore::WalkBuilder;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use trimtest_core::adapter::{join, normalize, under_root};
use trimtest_core::Adapter;

pub use js::Flavor;

fn read(abs: &Path, rel: &str, name: &str) -> String {
    std::fs::read_to_string(abs.join(rel).join(name)).unwrap_or_default()
}

/// Command prefix for a runner: explicit `[runner]` config first, then the project's lockfile.
fn runner_prefix(cfg: &trimtest_core::config::Config, kinds: &[&str], root: &Path, dir: &str, lockfiles: &[(&str, &[&str])]) -> Vec<String> {
    for k in kinds {
        if let Some(v) = cfg.runner.get(*k) {
            return trimtest_core::proc::split_runner_prefix(v);
        }
    }
    // Lockfile in the project dir or any ancestor up to the repo root.
    let mut d = dir.to_string();
    loop {
        for (file, prefix) in lockfiles {
            if root.join(&d).join(file).exists() {
                return prefix.iter().map(|s| s.to_string()).collect();
            }
        }
        if d.is_empty() {
            break;
        }
        d = trimtest_core::adapter::parent(&d).to_string();
    }
    Vec::new()
}

/// Launchers for npm-installed tools, by the lockfile that says which package manager installed them.
const JS_LOCKFILES: &[(&str, &[&str])] = &[("pnpm-lock.yaml", &["pnpm", "exec"]), ("yarn.lock", &["yarn"]), ("bun.lock", &["bunx"]), ("bun.lockb", &["bunx"])];

/// The package manager the nearest `package.json` asks for, in `packageManager` (`"pnpm@9.1.0"`) or in
/// `devEngines.packageManager.name`. Looked up from the project directory to the repository root.
fn declared_package_manager(root: &Path, dir: &str) -> Option<String> {
    let mut d = dir.to_string();
    loop {
        let pkg: serde_json::Value = serde_json::from_str(&read(root, &d, "package.json")).unwrap_or_default();
        let spec = pkg["packageManager"].as_str().or_else(|| pkg["devEngines"]["packageManager"]["name"].as_str());
        // `pnpm@9.1.0+sha512...`; a scoped name keeps its leading `@`.
        let name = spec.map(|s| s.trim()).map(|s| match s.char_indices().skip(1).find(|(_, c)| *c == '@') {
            Some((at, _)) => &s[..at],
            None => s,
        });
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            return Some(name.to_string());
        }
        if d.is_empty() {
            return None;
        }
        d = trimtest_core::adapter::parent(&d).to_string();
    }
}

/// Command prefix for a tool installed from npm: explicit `[runner]` config first, then the package manager the
/// project declares, then its lockfile.
///
/// The declaration wins over the lockfile because a package manager refuses to run in a project that declares
/// another one: zod keeps a `pnpm-lock.yaml` and declares `nub`, and `pnpm exec vitest` exits at once there. A
/// declared manager trimtest has no launcher for gets `npx` (the empty prefix), which runs what is installed in
/// `node_modules/.bin` and does not check the declaration.
fn js_runner_prefix(cfg: &trimtest_core::config::Config, kinds: &[&str], root: &Path, dir: &str, lockfiles: &[(&str, &[&str])]) -> Vec<String> {
    let configured = kinds.iter().any(|k| cfg.runner.contains_key(*k));
    if !configured && !lockfiles.is_empty() {
        if let Some(name) = declared_package_manager(root, dir) {
            let launcher: &[&str] = match name.as_str() {
                "pnpm" => &["pnpm", "exec"],
                "yarn" => &["yarn"],
                "bun" => &["bunx"],
                _ => &[],
            };
            return launcher.iter().map(|s| s.to_string()).collect();
        }
    }
    runner_prefix(cfg, kinds, root, dir, lockfiles)
}

/// `project(":x").projectDir = file("modules/x")` overrides in settings.gradle(.kts): dir -> `:x`.
fn gradle_project_dirs(groovy: &str, kts: &str) -> BTreeMap<String, String> {
    let re = regex::Regex::new(r#"project\(\s*['"](:[\w:.-]+)['"]\s*\)\.projectDir\s*=\s*(?:new\s+)?(?:File|file)\(\s*['"]([^'"]+)['"]"#).unwrap();
    let mut out = BTreeMap::new();
    for text in [groovy, kts] {
        for c in re.captures_iter(text) {
            out.insert(c[2].trim_start_matches("./").trim_end_matches('/').to_string(), c[1].to_string());
        }
    }
    out
}

/// Import roots of a uv workspace: each `[tool.uv.workspace] members` directory (a flat package or a `src/` layout),
/// so `import a_pkg` from a test reaches `packages/a/src/a_pkg`. Supports `*` as a whole path segment, which is the
/// common `packages/*`. Any other glob shape is not expanded: no roots are added for it, so its modules fall back to
/// the widening every unresolved import already gets.
fn uv_workspace_roots(root: &Path, markers: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    let text = read(root, "", "pyproject.toml");
    let Some(section) = text.split_once("[tool.uv.workspace]").map(|(_, rest)| rest.split("\n[").next().unwrap_or("")) else {
        return Vec::new();
    };
    let members = regex::Regex::new(r"(?s)members\s*=\s*\[([^\]]*)\]").unwrap();
    let quoted = regex::Regex::new(r#"['"]([^'"]+)['"]"#).unwrap();
    let mut out = Vec::new();
    for c in members.captures_iter(section) {
        for p in quoted.captures_iter(&c[1]) {
            let pattern: Vec<&str> = p[1].trim_matches('/').split('/').collect();
            for dir in markers.keys() {
                let segs: Vec<&str> = dir.split('/').collect();
                let matches = !dir.is_empty() && segs.len() == pattern.len() && segs.iter().zip(&pattern).all(|(s, q)| *q == "*" || s == q);
                if matches && markers[dir].iter().any(|n| n == "pyproject.toml") {
                    out.push(dir.clone());
                    out.push(join(dir, "src"));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// `pythonpath` entries and the doctest switch from pyproject.toml / pytest.ini / tox.ini / setup.cfg.
fn pytest_config(root: &Path, dir: &str, names: &[String]) -> (Vec<String>, bool) {
    let mut text = String::new();
    for n in ["pyproject.toml", "pytest.ini", "tox.ini", "setup.cfg"] {
        if names.iter().any(|x| x == n) {
            text.push_str(&read(root, dir, n));
            text.push('\n');
        }
    }
    let doctest = text.contains("--doctest-modules") || text.contains("doctest_modules");
    let mut paths = Vec::new();
    // pyproject: pythonpath = ["src", "lib"]   pytest.ini: pythonpath = src lib
    let re = regex::Regex::new(r"(?m)^\s*pythonpath\s*=\s*(\[[^\]]*\]|[^\n]*)").unwrap();
    let quoted = regex::Regex::new(r#"['"]([^'"]+)['"]"#).unwrap();
    for c in re.captures_iter(&text) {
        let v = &c[1];
        let items: Vec<String> = if v.trim_start().starts_with('[') { quoted.captures_iter(v).map(|q| q[1].to_string()).collect() } else { v.split_whitespace().map(String::from).collect() };
        for i in items {
            if let Some(p) = normalize(&join(dir, &i)) {
                paths.push(p);
            }
        }
    }
    (paths, doctest)
}

/// `name: my_app # comment` -> `my_app`
fn pubspec_name(spec: &str) -> String {
    spec.lines().find_map(|l| l.strip_prefix("name:")).map(|n| n.split('#').next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'').to_string()).unwrap_or_default()
}

/// Direct path dependencies and pub-workspace members of one pubspec: (package name, repo-relative dir).
fn dart_direct_packages(root: &Path, dir: &str, spec: &str) -> Vec<(String, String)> {
    let spec = spec.replace("\r\n", "\n");
    let mut out: Vec<(String, String)> = Vec::new();
    let nested = regex::Regex::new(r"(?m)^[ \t]+(\w+):[ \t]*\n[ \t]+path:[ \t]*(\S+)").unwrap();
    let inline = regex::Regex::new(r"(\w+):[ \t]*\{[^}]*path:[ \t]*([^,}\s]+)").unwrap();
    for c in nested.captures_iter(&spec).chain(inline.captures_iter(&spec)) {
        if let Some(d) = normalize(&join(dir, c[2].trim_matches(|ch| ch == '"' || ch == '\''))) {
            out.push((c[1].to_string(), d));
        }
    }
    for d in dart_member_dirs(root, dir).into_iter().filter(|m| m != dir) {
        let name = pubspec_name(&read(root, &d, "pubspec.yaml"));
        if !name.is_empty() {
            out.push((name, d));
        }
    }
    out
}

/// Path dependencies and pub-workspace / melos members of a pubspec, closed transitively (a path dependency's own
/// path dependencies count too): (package name, repo-relative dir).
fn dart_local_packages(root: &Path, dir: &str, spec: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::from([dir.to_string()]);
    let mut queue = dart_direct_packages(root, dir, spec);
    while let Some((name, d)) = queue.pop() {
        if !out.contains(&(name.clone(), d.clone())) {
            out.push((name, d.clone()));
        }
        if seen.insert(d.clone()) {
            let inner = read(root, &d, "pubspec.yaml");
            queue.extend(dart_direct_packages(root, &d, &inner));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Where a full run of a workspace runs its tests: the root and each member that has a `test/` folder, each with its
/// own tool. Empty for a lone package, which runs once at its root.
fn dart_full_runs(root: &Path, dir: &str, flutter: bool, members: &[String]) -> Vec<(String, bool)> {
    if members.is_empty() {
        return Vec::new();
    }
    let has_tests = |d: &str| root.join(d).join("test").is_dir();
    let mut out: Vec<(String, bool)> = Vec::new();
    if has_tests(dir) {
        out.push((dir.to_string(), flutter));
    }
    for m in members.iter().filter(|m| has_tests(m)) {
        out.push((m.clone(), read(root, m, "pubspec.yaml").contains("sdk: flutter")));
    }
    out
}

/// Repo-relative directories of the packages a pub workspace (`workspace:` in the pubspec at `dir`) or a melos
/// workspace (`packages:` in its `melos.yaml`) lists. An entry may be a glob; each must hold a `pubspec.yaml`.
fn dart_member_dirs(root: &Path, dir: &str) -> Vec<String> {
    let list = |text: &str, key: &str| -> Vec<String> {
        let text = text.replace("\r\n", "\n");
        let mut out = Vec::new();
        let mut inside = false;
        for l in text.lines() {
            let t = l.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if !l.starts_with([' ', '\t']) && !l.starts_with('-') {
                inside = t.strip_prefix(key).is_some_and(|r| r.trim_start().starts_with(':'));
                continue;
            }
            if let (true, Some(m)) = (inside, t.strip_prefix("- ")) {
                let m = m.split(" #").next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'');
                if !m.is_empty() && !m.starts_with('!') {
                    out.push(m.trim_end_matches('/').to_string());
                }
            }
        }
        out
    };
    let mut patterns = list(&read(root, dir, "pubspec.yaml"), "workspace");
    patterns.extend(list(&read(root, dir, "melos.yaml"), "packages"));
    let mut out: Vec<String> = Vec::new();
    let mut walked: Option<Vec<String>> = None;
    for p in patterns {
        let Some(pat) = normalize(&join(dir, &p)) else { continue };
        if !pat.contains(['*', '?', '[', '{']) {
            if root.join(&pat).join("pubspec.yaml").is_file() {
                out.push(pat);
            }
            continue;
        }
        let dirs = walked.get_or_insert_with(|| {
            WalkBuilder::new(root.join(dir))
                .hidden(false)
                .require_git(false)
                .max_depth(Some(8))
                .filter_entry(|e| !trimtest_core::select::skip_entry(e))
                .build()
                .flatten()
                .filter(|e| e.file_name() == "pubspec.yaml")
                .filter_map(|e| e.path().parent().and_then(|p| p.strip_prefix(root).ok()).map(|p| p.to_string_lossy().replace('\\', "/")))
                .collect()
        });
        // `*` stays inside one directory unless the pattern says `**`.
        out.extend(dirs.iter().filter(|d| trimtest_core::glob::matches(&pat, d) && (pat.contains("**") || d.matches('/').count() == pat.matches('/').count())).cloned());
    }
    out.sort();
    out.dedup();
    out
}

/// Globs of the assets, fonts and shaders a pubspec's `flutter:` section declares (repo-relative). A directory entry
/// (`assets/images/`) covers everything below it.
fn dart_assets(dir: &str, spec: &str) -> Vec<String> {
    let clean = |v: &str| v.split(" #").next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'').to_string();
    let mut out: Vec<String> = Vec::new();
    let (mut in_flutter, mut section) = (false, "");
    for l in spec.replace("\r\n", "\n").lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if !l.starts_with(' ') && !l.starts_with('\t') && !l.starts_with('-') {
            in_flutter = t.starts_with("flutter:");
            section = "";
            continue;
        }
        if !in_flutter {
            continue;
        }
        let item = t.strip_prefix("- ").map(str::trim).unwrap_or(t);
        let value = if let Some(k) = item.strip_suffix(':') {
            section = match k {
                "assets" => "assets",
                "shaders" => "shaders",
                "fonts" => "fonts",
                _ => "",
            };
            continue;
        } else if let Some(v) = item.strip_prefix("asset:").or_else(|| item.strip_prefix("path:")) {
            Some(clean(v))
        } else if t.starts_with("- ") && matches!(section, "assets" | "shaders") && !item.contains(": ") {
            Some(clean(item))
        } else {
            None
        };
        if let Some(v) = value.filter(|v| !v.is_empty()) {
            let Some(p) = normalize(&join(dir, &v)) else { continue };
            if v.ends_with('/') {
                out.push(format!("{p}/**"));
            } else {
                out.push(p);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The repo-relative directory a go.work `use` names, or None when it lies outside the repo or climbs out of it.
/// A relative member is joined onto the go.work dir; an absolute one is a path on disk. Either way the join is
/// read as repo-relative only when it lands inside the repo (`root`), because a workspace file may sit outside
/// the checkout and name a member by a path relative to itself.
fn work_member_dir(root: &Path, work_dir: &str, member: &str) -> Option<String> {
    let absolute = |p: &str| Path::new(p).is_absolute() || p.starts_with('\\') || p.as_bytes().get(1) == Some(&b':');
    if !absolute(member) && !absolute(work_dir) {
        return normalize(&join(work_dir, member));
    }
    let path = if absolute(member) { Path::new(member).to_path_buf() } else { Path::new(work_dir).join(member) };
    let relative_to = |r: &Path, a: &Path| -> Option<String> { a.strip_prefix(r).ok().map(|p| p.to_string_lossy().replace('\\', "/")) };
    // The repo root may be reached through a symlink (`/var` for `/private/var`): compare canonical paths then.
    let inside = relative_to(root, &path).or_else(|| {
        let canon_root = std::fs::canonicalize(root).ok()?;
        relative_to(&canon_root, &std::fs::canonicalize(&path).ok()?)
    })?;
    normalize(&inside)
}

/// The workspace file in effect for a module in `dir`: `(its directory, its text)`. `GOWORK` naming a
/// file selects that file whatever the ancestors say — a relative path is resolved against the repo
/// root (the pragmatic reading: trimtest runs from the repo root) — while unset searches `dir` and its
/// ancestors for a go.work. The directory is repo-relative when the file is inside the repo and an
/// absolute path when it is not.
fn effective_workspace(root: &Path, dir: &str, ws: &go::GoWorkspace) -> Option<(String, String)> {
    match ws {
        go::GoWorkspace::Off => None,
        go::GoWorkspace::File(p) => {
            let abs = if p.is_absolute() { p.clone() } else { root.join(p) };
            let text = std::fs::read_to_string(&abs).ok()?;
            let parent = abs.parent()?;
            let rel_to = |base: &Path, a: &Path| a.strip_prefix(base).ok().map(|x| x.to_string_lossy().replace('\\', "/"));
            let work_dir = rel_to(root, parent)
                .or_else(|| {
                    let canon_root = std::fs::canonicalize(root).ok()?;
                    let canon_parent = std::fs::canonicalize(parent).ok()?;
                    rel_to(&canon_root, &canon_parent)
                })
                .unwrap_or_else(|| parent.to_string_lossy().replace('\\', "/"));
            Some((work_dir, text))
        }
        go::GoWorkspace::Auto => {
            let mut d = dir.to_string();
            loop {
                let work = read(root, &d, "go.work");
                if !work.is_empty() {
                    return Some((d, work));
                }
                if d.is_empty() {
                    return None;
                }
                d = trimtest_core::adapter::parent(&d).to_string();
            }
        }
    }
}

/// Local modules a Go module can import: `replace x => ../x` and `go.work` members.
/// A go.work member outside the repo is recorded as `(ANY_SPEC, path)`: its module is unknown, so Go imports
/// that match no known module widen to every file.
fn go_local_modules(root: &Path, dir: &str, ws: &go::GoWorkspace) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let module_of = |d: &str| go::go_mod_module(&read(root, d, "go.mod"));
    let replace = regex::Regex::new(r"(?m)^\s*(?:replace\s+)?(\S+)(?:\s+v\S+)?\s*=>\s*(\.{1,2}[/\\]\S*)").unwrap();
    for c in replace.captures_iter(&read(root, dir, "go.mod")) {
        if let Some(d) = normalize(&join(dir, &c[2])) {
            out.push((c[1].to_string(), d));
        }
    }
    // The effective workspace file (only while workspace mode is in effect: with `GOWORK=off` the go
    // tool ignores go.work, so its members are not importable from here).
    if let Some((work_dir, work)) = effective_workspace(root, dir, ws) {
        for member in go::go_work_uses(&work) {
            // A member outside the repo has no module we can name: it widens to every file.
            let Some(m) = work_member_dir(root, &work_dir, &member) else {
                out.push((trimtest_core::adapter::ANY_SPEC.to_string(), member));
                continue;
            };
            if m != dir {
                if let Some(name) = module_of(&m) {
                    out.push((name, m));
                }
            }
        }
    }
    // Go's own repository: the `cmd` module is built with the standard packages next to it, which no line of its go.mod says.
    if module_of(dir).as_deref() == Some("cmd") && module_of(trimtest_core::adapter::parent(dir)).as_deref() == Some("std") {
        out.push(("std".to_string(), trimtest_core::adapter::parent(dir).to_string()));
    }
    out.sort();
    out.dedup();
    out
}

/// Repo-relative directories of the `go.work` members that sit inside the repo and are not `dir` itself. Each is
/// its own module (it has a go.mod), so `go test ./...` from `dir` does not reach its packages.
fn go_work_member_dirs(root: &Path, dir: &str, ws: &go::GoWorkspace) -> Vec<String> {
    let Some((work_dir, work)) = effective_workspace(root, dir, ws) else {
        return Vec::new();
    };
    let mut out: Vec<String> = go::go_work_uses(&work).iter().filter_map(|m| work_member_dir(root, &work_dir, m)).filter(|m| m != dir).collect();
    out.sort();
    out.dedup();
    out
}

/// Is `dir` (below `outer`) a workspace member of the `kind` project rooted at `outer`?
/// Kinds without a workspace notion always count as members, so their nested markers stay skipped.
fn is_member(root: &Path, kind: &str, outer: &str, dir: &str, ws: &go::GoWorkspace, js: &mut jsconfig::Workspaces) -> bool {
    match kind {
        "jest" | "vitest" | "playwright" | "mocha" | "tape" | "node-test" | "bun" | "deno" | "cypress" | "wdio" => js.packages(outer).iter().any(|p| p.dir == dir),
        // With workspace mode off a nested module is outside the outer one's `./...` patterns, so it
        // must run as its own project even when a `replace` also names it.
        "go" => ws.active() && go_local_modules(root, outer, ws).iter().any(|(_, d)| d == dir),
        "dart" => dart_member_dirs(root, outer).iter().any(|m| m == dir),
        "python" => {
            let t = read(root, outer, "pyproject.toml");
            t.contains("tool.uv.workspace") || t.contains("tool.hatch.envs") || t.contains("tool.pdm") || t.contains("tool.poetry.packages")
        }
        // Each holds exactly the files that are its own, so none speaks for another.
        "node-script" | "claude-plugin" => false,
        // Meson enters its own directories, which have no `project()`; a nested project is built by itself.
        "meson" => false,
        // A workspace below this one is only listed when this one leaves it out.
        "bazel" => false,
        _ => true,
    }
}

/// Does a Playwright dependency without a config have specs in the conventional folders, outside the
/// directories that have their own config?
fn has_own_specs(root: &Path, dir: &str, configured: &[&String]) -> bool {
    ["e2e", "tests", "playwright"].iter().any(|folder| {
        ignore::WalkBuilder::new(root.join(join(dir, folder))).build().flatten().any(|e| {
            let name = e.file_name().to_string_lossy();
            let rel = e.path().strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            e.file_type().is_some_and(|t| t.is_file()) && (name.contains(".spec.") || name.contains(".test.")) && !rel.contains("node_modules/") && !configured.iter().any(|c| under_root(c, &rel))
        })
    })
}

/// How many levels deep the files that mark a project are looked for.
const DEFAULT_DEPTH: usize = 6;
/// How much deeper test files are, where the files themselves make the project (`.../scripts/tests/test_a.py`).
const DEEPEST_TESTS: usize = 12;

/// Android's device tests sit at the end of a long package path, so they count at any depth.
fn is_deep_device_test(rel: &str, name: &str) -> bool {
    jvm::is_android_test(rel) && (name.ends_with(".kt") || name.ends_with(".java"))
}

/// Find projects by marker files (package.json, Cargo.toml, go.mod, ...) up to a few levels deep, without those
/// `exclude_projects` leaves out.
pub fn detect(root: &Path, cfg: &trimtest_core::config::Config) -> Vec<Box<dyn Adapter>> {
    let mut found = detect_all(root, cfg);
    // Only now: a project's workspace members and nested projects are worked out from every project there is.
    found.retain(|a| !cfg.excludes_project(&a.name()));
    found
}

/// [`detect`] with the projects `exclude_projects` leaves out still in the list.
pub fn detect_all(root: &Path, cfg: &trimtest_core::config::Config) -> Vec<Box<dyn Adapter>> {
    detect_with(root, cfg, &go::go_workspace())
}

/// `detect` with the effective Go workspace supplied (tests pass `GoWorkspace::Off` for `GOWORK=off`).
pub(crate) fn detect_with(root: &Path, cfg: &trimtest_core::config::Config, ws: &go::GoWorkspace) -> Vec<Box<dyn Adapter>> {
    // dir -> file names present
    let mut markers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut py_markers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let depth = cfg.max_depth.unwrap_or(DEFAULT_DEPTH);
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .max_depth(Some(cfg.max_depth.unwrap_or(DEEPEST_TESTS)))
        .follow_links(true)
        .filter_entry(|e| !trimtest_core::select::skip_entry(e))
        .build();
    for e in walker.flatten() {
        if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if let Ok(rel) = e.path().strip_prefix(root) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            let (dir, name) = rel.rsplit_once('/').map(|(d, n)| (d.to_string(), n.to_string())).unwrap_or((String::new(), rel.clone()));
            // Python tests need no config file, so they are looked for deeper than the files that mark a project. They
            // stay out of `markers`: there they would change how the projects that do have a config run.
            if python::is_marker(&name) {
                py_markers.entry(dir.clone()).or_default().push(name.clone());
            }
            if e.depth() <= depth || is_deep_device_test(&rel, &name) {
                markers.entry(dir).or_default().push(name);
            }
        }
    }
    for rel in trimtest_core::select::tracked_but_ignored(root) {
        let (dir, name) = rel.rsplit_once('/').unwrap_or(("", &rel));
        if dir.split('/').count() < depth {
            if python::is_marker(name) {
                py_markers.entry(dir.to_string()).or_default().push(name.to_string());
            }
            markers.entry(dir.to_string()).or_default().push(name.to_string());
        }
    }
    for pr in &cfg.project {
        let marker = match pr.kind.as_str() {
            "python" => "pyproject.toml",
            "js" => "package.json",
            "rust" => "Cargo.toml",
            "go" => "go.mod",
            "dart" => "pubspec.yaml",
            "jvm" => "pom.xml",
            "swift" => "Package.swift",
            "zig" => "build.zig",
            "meson" => "meson.build",
            "patrol" => "pubspec.yaml",
            "maestro" => ".trimtest-maestro",
            "detox" => "package.json",
            "android-instrumented" => "build.gradle",
            "dotnet" => ".csproj",
            "elixir" => "mix.exs",
            "ruby" => "Gemfile",
            "php" => "composer.json",
            "sql" => sql::MARKER,
            // One project covers every script of the repository, wherever it is asked for.
            "shell" => continue,
            "cmake" => "CMakeLists.txt",
            other => {
                eprintln!("trimtest: warning: [[project]] kind `{other}` is not recognised (python, js, rust, go, dart, jvm, swift, zig, meson, patrol, maestro, detox, android-instrumented, dotnet, elixir, ruby, php, sql, shell, cmake)");
                continue;
            }
        };
        let dir = pr.dir.trim_matches('/').to_string();
        let names = markers.entry(dir).or_default();
        if !names.iter().any(|n| n == marker) {
            names.push(marker.to_string());
        }
    }
    let has = |names: &[String], pats: &[&str]| names.iter().any(|n| pats.iter().any(|p| trimtest_core::glob::matches(p, n)));

    let mut out: Vec<Box<dyn Adapter>> = Vec::new();
    let mut taken: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let workspaces = RefCell::new(jsconfig::Workspaces::new(root));
    let mut reach = jsreach::Reach::new(root);
    let mut claim = |kind: &'static str, dir: &str| -> bool {
        let list = taken.entry(kind).or_default();
        // A project nested under a claimed one is skipped only when it is a workspace member of it;
        // a separate project that happens to live below gets its own adapter.
        if list.iter().any(|r| under_root(r, dir) && (r == dir || is_member(root, kind, r, dir, ws, &mut workspaces.borrow_mut()))) {
            return false;
        }
        list.push(dir.to_string());
        true
    };
    let strong_py: Vec<String> = markers.iter().filter(|(_, n)| has(n, &["pyproject.toml", "pytest.ini", "setup.py", "setup.cfg", "tox.ini"])).map(|(d, _)| d.clone()).collect();

    let py_config = ["pyproject.toml", "pytest.ini", "setup.py", "setup.cfg", "tox.ini", "conftest.py", "unittest.cfg", "nose2.cfg"];
    let py_dirs: Vec<String> = markers.iter().filter(|(_, n)| has(n, &py_config)).map(|(d, _)| d.clone()).collect();
    // Deeper down, a directory with a config file is left alone as before, but a lone conftest.py makes no project.
    let deep_py = py_markers.iter().filter(|(d, n)| !markers.contains_key(*d) && has(n, &py_config.map(|c| if c == "conftest.py" { "pytest.ini" } else { c }))).map(|(d, _)| d.clone());
    let all_py: Vec<String> = py_dirs.iter().cloned().chain(deep_py).collect();
    let loose_py = python::loose_projects(root, &py_markers, &all_py);
    for dir in &loose_py {
        markers.entry(dir.clone()).or_default();
    }

    let node_found = nodescripts::find(root, &markers);
    for dir in node_found.dirs() {
        markers.entry(dir).or_default();
    }
    let claude_plugins = claudeplugins::find(root, &markers);
    for dir in &claude_plugins {
        markers.entry(dir.clone()).or_default();
    }

    // `[[project]] kind = "patrol" | "maestro" | "detox" | "android-instrumented"` forces that adapter at `dir`.
    let forced = |kind: &str, dir: &str| cfg.project.iter().any(|p| p.kind == kind && p.dir.trim_matches('/') == dir);
    let mut maestro_roots: std::collections::BTreeSet<String> = Default::default();

    let packages: std::collections::BTreeSet<String> = markers.iter().filter(|(_, names)| names.iter().any(|n| n == "package.json")).map(|(d, _)| d.clone()).collect();
    let uv_roots = uv_workspace_roots(root, &markers);
    for (dir, names) in &markers {
        // Python
        // A lone conftest.py only makes a project when no real Python project config encloses or sits below it.
        let weak_py = !has(names, &["pyproject.toml", "pytest.ini", "setup.py", "setup.cfg", "tox.ini"]);
        let py_ok = has(names, &["pyproject.toml", "pytest.ini", "setup.py", "setup.cfg", "tox.ini"])
            || (names.iter().any(|n| n == "conftest.py") && weak_py && !strong_py.iter().any(|d| under_root(d, dir) || under_root(dir, d)));
        let py_ok = py_ok || has(names, &["unittest.cfg", "nose2.cfg"]) || loose_py.contains(dir);
        if py_ok && claim("python", dir) {
            out.push(Box::new({
                let (pythonpath, doctest) = pytest_config(root, dir, names);
                let loose = loose_py.contains(dir);
                let (mut nested, mut unusual): (Vec<String>, Vec<String>) = Default::default();
                let (mut named, mut unsure) = (None, Default::default());
                let mut runner;
                if loose {
                    nested = py_dirs.iter().chain(&loose_py).filter(|d| *d != dir && under_root(dir, d)).cloned().collect();
                    nested.sort();
                    nested.dedup();
                    runner = python::detect_runner(root, dir, &py_markers, &nested);
                    let mut files = python::loose_files(root, dir, &py_markers, &nested);
                    nested.extend(files.bazel);
                    if runner == python::PyRunner::Unittest && !files.functions {
                        named = Some(files.named);
                    } else if runner != python::PyRunner::Nose2 {
                        if runner == python::PyRunner::Pytest {
                            // pytest runs here already, and has never looked at these: only what is clearly a test is added.
                            files.unusual.retain(|f| !files.unsure.contains(f));
                        }
                        (runner, unusual) = (python::PyRunner::Pytest, files.unusual);
                    }
                    unsure = files.unsure;
                } else {
                    runner = python::detect_runner(root, dir, &markers, &[]);
                }
                python::Python {
                    runner,
                    root: dir.clone(),
                    prefix: runner_prefix(cfg, runner.kinds(), root, dir, &[("uv.lock", &["uv", "run"]), ("poetry.lock", &["poetry", "run"])]),
                    extra_roots: cfg.import_roots.iter().cloned().chain(pythonpath).chain(uv_roots.iter().cloned()).collect(),
                    doctest,
                    test_files: python::pytest_test_files(root, dir, &markers),
                    nested,
                    unusual,
                    unsure,
                    named,
                }
            }));
        }
        // JavaScript / TypeScript runners
        let has_pkg = names.iter().any(|n| n == "package.json");
        // Bun, Deno, Mocha, Cypress projects can exist without a package.json, and so can a Playwright
        // config, which is loaded by its path.
        let has_pw_config = names.iter().any(|n| jsdiscovery::is_pw_config(n));
        if has_pkg
            || has_pw_config
            || has(names, &["deno.json", "deno.jsonc", "bunfig.toml", ".mocharc.*", "cypress.config.*"])
            || node_found.scripts.contains_key(dir)
            || node_found.loose.contains_key(dir)
            || claude_plugins.contains(dir)
        {
            let pkg: serde_json::Value = serde_json::from_str(&read(root, dir, "package.json")).unwrap_or_default();
            let mut deps: Vec<String> = Vec::new();
            for k in ["dependencies", "devDependencies", "optionalDependencies"] {
                if let Some(o) = pkg[k].as_object() {
                    deps.extend(o.keys().cloned());
                }
            }
            let dep = |ns: &[&str]| deps.iter().any(|d| ns.contains(&d.as_str()));
            let jest = has_pkg && (dep(&["jest", "ts-jest", "babel-jest", "@jest/core"]) || has(names, &["jest.config.*"]));
            let own_vitest = has_pkg && (dep(&["vitest"]) || has(names, &["vitest.config.*", "vitest.workspace.*"]));
            // Vite+ brings its own Vitest, which `vp test` runs. The package is also a linter and a bundler, so it
            // alone does not say that the tests are its own when Jest is there too.
            let vite_plus = has_pkg && dep(&["vite-plus"]) && !dep(&["vitest"]) && (!jest || jsrunners::runs_vite_plus(&pkg));
            let vitest = own_vitest || vite_plus;
            let tsconfig = jsconfig::load_tsconfig(root, dir);
            let mut aliases = tsconfig.aliases.clone();
            aliases.extend(jsconfig::package_imports(root, dir));
            let workspace = workspaces.borrow_mut().packages(dir);
            // Member packages declare their own `#imports`; treat them as aliases too (over-approximate, never misses).
            for p in workspace.iter() {
                if p.dir != *dir {
                    aliases.extend(workspaces.borrow_mut().imports(&p.dir).iter().cloned());
                }
            }
            let extra_dirs: Vec<String> = workspace.iter().filter(|p| !under_root(dir, &p.dir)).map(|p| p.dir.clone()).collect();
            // Projects without a workspace import each other's files by relative path.
            let outside = reach.outside_files(dir, &extra_dirs);
            let rc = jsconfig::runner_config(root, dir, names);
            let pw_configs = jsdiscovery::playwright_configs(root, dir, names, &cfg.playwright);
            // Readable configs say exactly which files are Playwright's. Otherwise whole folders are set aside.
            // A guess made for an unreadable config must not take `tests/` away from the unit runners, and a
            // config whose testDir is the project itself must not take everything.
            let e2e_rules: Vec<jsdiscovery::PwRules> = pw_configs
                .iter()
                .filter(|c| c.readable)
                .cloned()
                .map(|mut c| {
                    c.projects.retain(|p| p.dir != *dir);
                    c
                })
                .collect();
            let guessed = |d: &str| d == join(dir, "tests") && (jest || vitest);
            let mut e2e: Vec<String> = pw_configs.iter().filter(|c| !c.readable).flat_map(|c| c.projects.iter().map(|p| p.dir.clone())).filter(|d| d != dir && !guessed(d)).collect();
            e2e.sort();
            e2e.dedup();
            // Without a config here, a member below with one owns its tests; keep an adapter here only for
            // specs of this directory's own.
            let configured: Vec<&String> = markers.iter().filter(|(d, n)| *d != dir && under_root(dir, d) && n.iter().any(|n| jsdiscovery::is_pw_config(n))).map(|(d, _)| d).collect();
            let pw = !pw_configs.is_empty() || (has_pkg && dep(&["@playwright/test"]) && (configured.is_empty() || has_own_specs(root, dir, &configured)));
            if pw && pw_configs.is_empty() {
                e2e.extend(["e2e", "tests/e2e", "playwright"].iter().map(|d| join(dir, d)));
                if !jest && !vitest {
                    e2e.push(join(dir, "tests"));
                }
            }
            // Detox (Jest-driven device e2e): its tests must not be handed to Jest/Vitest.
            if detox_present(&pkg, names, forced("detox", dir)) && !pw {
                e2e.extend(detox::e2e_dirs(dir, &detox_config_text(root, dir, names, &pkg)));
            }
            // Mocha, node:test, Bun, Deno, Cypress, WebdriverIO: detected from config, scripts and sources.
            let mut peers = jsrunners::detect(root, dir, names, &pkg, &deps, has_pkg, &packages);
            if peers.wdio_guess {
                eprintln!(
                    "trimtest: warning: no literal `specs` in the WebdriverIO config under `{}`; assuming test/specs/, e2e/ and *.e2e.* (declare it as a string array, or add [tests] globs)",
                    if dir.is_empty() { "." } else { dir.as_str() }
                );
            }
            peers.scripts = node_found.scripts.get(dir).cloned().unwrap_or_default();
            peers.loose = node_found.loose.get(dir).cloned();
            if peers.loose.is_some() && !peers.has(Flavor::NodeTest) {
                peers.flavors.push(Flavor::NodeTest);
            }
            if !peers.scripts.is_empty() {
                peers.flavors.push(Flavor::NodeScript);
            }
            if claude_plugins.contains(dir) {
                peers.flavors.push(Flavor::ClaudePlugin);
                peers.inner_plugins = claude_plugins.iter().filter(|p| *p != dir && under_root(dir, p)).cloned().collect();
            }
            peers.vite_plus = vite_plus;
            peers.vitest = if vitest { jsdiscovery::vitest_rules(root, dir, names) } else { None };
            // Further Vitest configs have aliases of their own instead of those of the bundler configs here.
            let plain_aliases = || jsconfig::tsconfig_paths(root, dir).aliases.into_iter().chain(aliases[tsconfig.aliases.len()..].iter().cloned());
            let (mut named_vitest, mut unread): (Vec<JsRun>, Vec<String>) = Default::default();
            // A member of a workspace whose root has a Vitest project is run from there.
            let vitest_here = vitest && claim("vitest", dir);
            let vitest_runs = if vitest_here { jsrunners::vitest_runs(&pkg) } else { Default::default() };
            for config in vitest_runs.iter().flatten() {
                let rel = join(dir, config);
                let own = peers.vitest.as_ref().is_some_and(|v| v.files.contains(&rel) || v.unreadable.as_ref() == Some(&rel));
                // A package below this one that is no member runs its own config.
                let inner = markers.iter().any(|(d, n)| {
                    d != dir
                        && under_root(dir, d)
                        && under_root(d, &rel)
                        && !is_member(root, "vitest", dir, d, ws, &mut workspaces.borrow_mut())
                        && n.iter().any(|n| n == "package.json")
                        && read(root, d, "package.json").contains("vitest")
                        && jsdiscovery::vitest_rules(root, d, n).is_some_and(|v| v.files.contains(&rel))
                });
                if own || inner || !root.join(&rel).is_file() {
                    continue;
                }
                let Some(rules) = jsdiscovery::named_vitest_rules(root, dir, &rel) else {
                    unread.push(rel);
                    continue;
                };
                let label = Some(jsdiscovery::vitest_label(config)).filter(|l| !l.is_empty() && named_vitest.iter().all(|r| r.peers.vitest_config.as_ref().is_none_or(|c| c.1 != *l)));
                named_vitest.push(JsRun {
                    aliases: plain_aliases().chain(rules.aliases.iter().cloned()).collect(),
                    setup_files: rules.setup_files.clone(),
                    peers: jsrunners::Peers { vitest: Some(rules), vitest_config: Some((config.clone(), label.unwrap_or_else(|| config.clone()))), ..peers.clone() },
                });
            }
            let own_runs = vitest_runs.iter().any(|c| c.as_ref().is_none_or(|c| peers.vitest.as_ref().is_some_and(|v| v.files.contains(&join(dir, c)))));
            peers.vitest_only_more = !named_vitest.is_empty() && !own_runs;
            peers.vitest_more = named_vitest.iter().flat_map(|r| r.peers.vitest.clone()).collect();
            aliases.extend(peers.vitest.iter().flat_map(|v| v.aliases.iter().cloned()));
            let (deno_aliases, mut exact_imports) = jsrunners::deno_imports(root, dir, names);
            exact_imports.extend(jsreach::worker_main(root, dir, names).map(|main| ("cloudflare:test".to_string(), main)));
            if peers.has(Flavor::Deno) {
                aliases.extend(deno_aliases);
            }
            let scripts: Vec<String> = pkg["scripts"].as_object().map(|o| o.values().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
            for (flag, f) in [(jest, Flavor::Jest), (vitest, Flavor::Vitest), (pw, Flavor::Playwright)] {
                if flag {
                    peers.flavors.push(f);
                }
            }
            let new_flavors: Vec<Flavor> = peers.flavors.iter().copied().filter(|f| f.is_new()).collect();
            let lockfiles = JS_LOCKFILES;
            for (flag, flavor, kind) in [(jest, Flavor::Jest, "jest"), (vitest, Flavor::Vitest, "vitest"), (pw, Flavor::Playwright, "playwright")].into_iter().chain(new_flavors.iter().map(|f| {
                (
                    true,
                    *f,
                    match f {
                        Flavor::Mocha => "mocha",
                        Flavor::NodeTest => "node-test",
                        Flavor::Bun => "bun",
                        Flavor::Deno => "deno",
                        Flavor::Cypress => "cypress",
                        Flavor::Tape => "tape",
                        Flavor::NodeScript => "node-script",
                        Flavor::ClaudePlugin => "claude-plugin",
                        _ => "wdio",
                    },
                )
            })) {
                // A directory with its own Playwright config is a project even inside a workspace that has one.
                let own_config = flavor == Flavor::Playwright && !pw_configs.is_empty();
                if flag && (if flavor == Flavor::Vitest { vitest_here } else { claim(kind, dir) } || own_config) {
                    let mut setup_files = rc.setup_files.clone();
                    match flavor {
                        Flavor::Vitest => {
                            if let Some(v) = &peers.vitest {
                                setup_files.extend(v.setup_files.iter().cloned());
                                // Said here, not where the file is read: a workspace member's config is not used on its own.
                                if let Some(config) = &v.unreadable {
                                    eprintln!("trimtest: warning: cannot read which tests `{config}` includes; any change here runs the whole suite");
                                }
                            }
                        }
                        Flavor::Mocha => setup_files.extend(jsrunners::mocha_setup(root, dir, names, &pkg, &scripts)),
                        Flavor::NodeTest => setup_files.extend(jsrunners::node_setup(dir, &scripts)),
                        Flavor::Bun => setup_files.extend(jsrunners::bun_setup(root, dir)),
                        Flavor::NodeScript => setup_files.extend(peers.scripts.iter().flat_map(|s| s.preloaded())),
                        Flavor::Tape => {
                            setup_files.extend(peers.tape.windows(2).filter(|w| w[0].starts_with('-') && w[1].starts_with('.')).filter_map(|w| trimtest_core::adapter::normalize(&join(dir, &w[1]))))
                        }
                        _ => {}
                    }
                    setup_files.sort();
                    setup_files.dedup();
                    // `bunx`/`pnpm exec` launchers are for npm-installed tools; node, bun and deno run directly.
                    let launcher_lock: &[(&str, &[&str])] = if matches!(flavor, Flavor::NodeTest | Flavor::NodeScript | Flavor::ClaudePlugin | Flavor::Bun | Flavor::Deno) { &[] } else { lockfiles };
                    let variants: Vec<Option<jsdiscovery::PwRules>> = if own_config { pw_configs.iter().cloned().map(Some).collect() } else { vec![None] };
                    let named = if flavor == Flavor::Vitest { std::mem::take(&mut named_vitest) } else { vec![] };
                    for config in unread.iter().filter(|_| flavor == Flavor::Vitest) {
                        eprintln!("trimtest: warning: cannot read which tests `{config}` includes, so Vitest is not run with it");
                    }
                    // Which runners and configs there are is only known by now.
                    let named = named.into_iter().map(|r| JsRun { peers: jsrunners::Peers { vitest: r.peers.vitest, vitest_config: r.peers.vitest_config, ..peers.clone() }, ..r });
                    let mut runs: Vec<JsRun> = Vec::new();
                    for playwright in variants {
                        // A Playwright config over `node:test` files only: Playwright has nothing to run.
                        if playwright.as_ref().is_some_and(|r| jsrunners::playwright_has_no_specs(&peers, r, root, dir)) {
                            continue;
                        }
                        let mut peers = peers.clone();
                        peers.playwright = playwright;
                        runs.push(JsRun { peers, aliases: aliases.clone(), setup_files: setup_files.clone() });
                    }
                    for JsRun { peers, aliases, setup_files } in runs.into_iter().chain(named) {
                        out.push(Box::new(js::Js {
                            root: dir.clone(),
                            abs: root.join(dir),
                            flavor,
                            e2e_dirs: e2e.clone(),
                            aliases,
                            base_url: tsconfig.base_url.clone(),
                            workspace: workspace.to_vec(),
                            extra_dirs: extra_dirs.clone(),
                            outside: outside.clone(),
                            test_globs: rc.test_globs.clone(),
                            setup_files,
                            peer_unit_runner: jest && vitest,
                            e2e_rules: e2e_rules.clone(),
                            prefix: js_runner_prefix(cfg, &[kind, "js"], root, dir, launcher_lock),
                            peers,
                            exact_imports: exact_imports.clone(),
                            by_function: !cfg.playwright.by_function.is_empty(),
                        }));
                    }
                }
            }
        }
        if names.iter().any(|n| n == "package.json") {
            let pkg: serde_json::Value = serde_json::from_str(&read(root, dir, "package.json")).unwrap_or_default();
            if detox_present(&pkg, names, forced("detox", dir)) && claim("detox", dir) {
                let prefix = js_runner_prefix(cfg, &["detox", "js"], root, dir, JS_LOCKFILES);
                let e2e_dirs = detox::e2e_dirs(dir, &detox_config_text(root, dir, names, &pkg));
                let (aliases, test_globs) = detox_js_config(root, dir, &e2e_dirs);
                out.push(Box::new(detox::Detox { root: dir.clone(), e2e_dirs, prefix, aliases, test_globs }));
            }
        }
        // Rust
        if names.iter().any(|n| n == "Cargo.toml") && claim("rust", dir) {
            let mut crates = BTreeMap::new();
            for (d, ns) in &markers {
                if under_root(dir, d) && ns.iter().any(|n| n == "Cargo.toml") {
                    // Vendored crates are dependencies, not part of this project's tests.
                    if d.split('/').any(|c| c == "vendor") {
                        continue;
                    }
                    if let Some(info) = rust::parse_crate(&read(root, d, "Cargo.toml")) {
                        crates.insert(d.clone(), info);
                    }
                }
            }
            out.push(Box::new(rust::Rust { root: dir.clone(), crates, opaque: Default::default(), expr: Default::default() }));
        }
        // Go
        if names.iter().any(|n| n == "go.mod") && claim("go", dir) {
            let module = go::go_mod_module(&read(root, dir, "go.mod")).unwrap_or_default();
            out.push(Box::new(go::Go { root: dir.clone(), module, local_modules: go_local_modules(root, dir, ws), work_dirs: go_work_member_dirs(root, dir, ws) }));
        }
        // Dart / Flutter
        if names.iter().any(|n| n == "pubspec.yaml") {
            let spec = read(root, dir, "pubspec.yaml");
            let package = pubspec_name(&spec);
            let flutter = spec.contains("sdk: flutter");
            if claim("dart", dir) {
                let patrol = dart::patrol_config(root, dir, &spec).or_else(|| forced("patrol", dir).then(Default::default));
                let local_packages = dart_local_packages(root, dir, &spec);
                // A path dependency's assets are bundled into this package's tests too.
                let mut assets = dart_assets(dir, &spec);
                for (_, d) in &local_packages {
                    assets.extend(dart_assets(d, &read(root, d, "pubspec.yaml")));
                }
                assets.sort();
                assets.dedup();
                let members = dart_member_dirs(root, dir);
                let full_runs = dart_full_runs(root, dir, flutter, &members);
                let dart = dart::Dart { root: dir.clone(), package, flutter, local_packages, members, assets, patrol: patrol.clone(), full_runs };
                out.push(Box::new(dart.clone()));
                if patrol.is_some() {
                    // Patrol tests run on a device through `patrol test`: a separate adapter over the same sources.
                    out.push(Box::new(dart::DartPatrol { dart, prefix: runner_prefix(cfg, &["patrol"], root, dir, &[]) }));
                }
            }
        }
        // JVM (Java + Kotlin)
        if has(names, &["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]) && claim("jvm", dir) {
            // Maven wins when both exist (a pom.xml is the build; stray *.gradle files are not).
            let gradle = has(names, &["*.gradle", "*.gradle.kts"]) && !names.iter().any(|n| n == "pom.xml");
            // `gradlew.bat` / `mvnw.cmd` alone is enough on Windows, where the shell script is often absent.
            let wrapper = names.iter().any(|n| if gradle { n == "gradlew" || n == "gradlew.bat" } else { n == "mvnw" || n == "mvnw.cmd" });
            out.push(Box::new(jvm::Jvm {
                root: dir.clone(),
                gradle,
                wrapper,
                abs: root.join(dir),
                project_dirs: gradle_project_dirs(&read(root, dir, "settings.gradle"), &read(root, dir, "settings.gradle.kts")),
                files: Default::default(),
                opaque: Default::default(),
                own_agent: Default::default(),
            }));
        }
        // SwiftPM
        if names.iter().any(|n| n == "Package.swift") && claim("swift", dir) {
            let mut test_cmd = runner_prefix(cfg, &["swift"], root, dir, &[]);
            if test_cmd.is_empty() {
                test_cmd = vec!["swift".into(), "test".into()];
            }
            let manifest = read(root, dir, "Package.swift");
            out.push(Box::new(swift::Swift {
                root: dir.clone(),
                abs: root.join(dir),
                targets: swift::parse_package(&manifest),
                notes: swift::visibility_notes(&manifest),
                test_cmd,
                bundles: Default::default(),
                complete: Default::default(),
                manifests: Default::default(),
                linked: Default::default(),
            }));
        }
        // Xcode projects: `Foo.xcodeproj/project.pbxproj`, one adapter per project bundle.
        if dir.ends_with(".xcodeproj")
            && names.iter().any(|n| n == "project.pbxproj")
            && !dir.split('/').any(|c| matches!(c, "Carthage" | "Pods" | "SourcePackages" | "DerivedData"))
            && claim("xcode", dir)
        {
            let prefix = runner_prefix(cfg, &["xcode", "xcodebuild"], root, trimtest_core::adapter::parent(dir), &[]);
            let destination = std::env::var("TRIMTEST_XCODE_DESTINATION").ok().filter(|d| !d.trim().is_empty());
            match xcode::Xcode::load(root, dir, &markers, prefix, destination) {
                Some(x) => out.push(Box::new(x)),
                None => eprintln!("trimtest: warning: could not read `{dir}/project.pbxproj`; its tests are not tracked"),
            }
        }
        // Zig
        if names.iter().any(|n| n == "build.zig") && claim("zig", dir) {
            out.push(Box::new(zig::Zig { root: dir.clone() }));
        }
        // Meson (C, C++)
        if names.iter().any(|n| n == "meson.build") {
            // A dependency copied into the repository is not a suite of this project.
            let copied = dir.split('/').any(|c| matches!(c, "subprojects" | "vendor" | "third_party" | "third-party"));
            if (meson::is_project(&read(root, dir, "meson.build")) && !copied || forced("meson", dir)) && claim("meson", dir) {
                let mut launcher = runner_prefix(cfg, &["meson"], root, dir, &[]);
                if launcher.is_empty() {
                    launcher = vec!["meson".into()];
                }
                let project = meson::Meson::load(root, dir, launcher);
                if project.has_tests() || forced("meson", dir) {
                    out.push(Box::new(project));
                }
            }
        }
        // Maestro: flows live in `.maestro/` beside the app; each such folder is its own project.
        let maestro_root = if names.iter().any(|n| n == ".trimtest-maestro") { Some(dir.clone()) } else { maestro_root_of(dir) };
        if let Some(r) = maestro_root {
            if maestro_roots.insert(r.clone()) {
                out.push(Box::new(maestro::Maestro { root: r }));
            }
        }
        // Android instrumented tests (`src/androidTest`) of a Gradle project.
        let gradle_here = has(names, &["*.gradle", "*.gradle.kts"]) && !names.iter().any(|n| n == "pom.xml");
        if gradle_here && (markers.keys().any(|d| under_root(dir, d) && jvm::is_android_test(&format!("{d}/"))) || forced("android-instrumented", dir)) && claim("android-instrumented", dir) {
            let wrapper = names.iter().any(|n| n == "gradlew" || n == "gradlew.bat");
            out.push(Box::new(android_instr::AndroidInstr {
                jvm: jvm::Jvm {
                    root: dir.clone(),
                    gradle: true,
                    wrapper,
                    abs: root.join(dir),
                    project_dirs: gradle_project_dirs(&read(root, dir, "settings.gradle"), &read(root, dir, "settings.gradle.kts")),
                    files: Default::default(),
                    opaque: Default::default(),
                    own_agent: Default::default(),
                },
            }));
        }
        // Elixir (ExUnit): the topmost mix.exs claims its umbrella children.
        if names.iter().any(|n| n == "mix.exs") && claim("elixir", dir) {
            out.push(Box::new(elixir::Elixir::load(root, dir, &markers)));
        }
        // Ruby (RSpec, Minitest)
        if let Some(r) = ruby::detect(root, dir, names, &markers, cfg) {
            if claim("ruby", dir) {
                out.push(Box::new(r));
            }
        }
        // PHP (PHPUnit, Pest)
        if let Some(p) = php::detect(root, dir, names, cfg) {
            if claim("php", dir) {
                out.push(Box::new(p));
            }
        }
    }
    // Behave: Gherkin features run by `python -m behave` (beside, or instead of, a pytest/unittest suite).
    // A marker-less project root (only `features/steps/` below it) never shows up in the loop above.
    for dir in python::behave_dirs(root, &markers) {
        if claim("behave", &dir) {
            let runner = python::PyRunner::Behave;
            out.push(Box::new(python::Python {
                runner,
                prefix: runner_prefix(cfg, runner.kinds(), root, &dir, &[("uv.lock", &["uv", "run"]), ("poetry.lock", &["poetry", "run"])]),
                root: dir,
                extra_roots: cfg.import_roots.iter().cloned().chain(uv_roots.iter().cloned()).collect(),
                doctest: false,
                test_files: Default::default(),
                nested: vec![],
                unusual: vec![],
                unsure: Default::default(),
                named: None,
            }));
        }
    }
    // .NET (xUnit/NUnit/MSTest): roots group projects that reference each other, so every edge stays inside one adapter.
    for dir in dotnet::roots(&markers, &|rel| std::fs::read_to_string(root.join(rel)).unwrap_or_default()) {
        if claim("dotnet", &dir) {
            out.push(Box::new(dotnet::Dotnet::load(root, &dir, &markers)));
        }
    }
    // C and C++ with CMake and CTest.
    for dir in cmake::roots(root, &markers, &|d| forced("cmake", d)) {
        if claim("cmake", &dir) {
            out.push(Box::new(cmake::Cmake::load(root, &dir, cfg.cmake.build_dir.as_deref())));
        }
    }
    // Bazel: the tests that no other runner has. CMake and Meson may build the same C and C++ tests another way.
    let mut run_by_bazel = std::collections::BTreeSet::new();
    for dir in bazel::roots(&markers) {
        let others: Vec<&Box<dyn Adapter>> = out.iter().filter(|a| !["ctest", "meson"].iter().any(|n| a.name().starts_with(n))).collect();
        let taken = |rel: &str| {
            let mut owners = others.iter().filter(|a| a.owns(rel)).peekable();
            owners.peek().is_some() && std::fs::read_to_string(root.join(rel)).is_ok_and(|src| owners.any(|a| a.extract(rel, &src).is_test))
        };
        let launcher = Some(runner_prefix(cfg, &["bazel"], root, &dir, &[])).filter(|p| !p.is_empty()).unwrap_or_else(|| vec!["bazel".into()]);
        for b in bazel::Bazel::load(root, &dir, launcher, &taken) {
            if claim("bazel", b.root()) {
                run_by_bazel.extend(b.scripts().iter().cloned());
                out.push(Box::new(b));
            }
        }
    }
    // SQL (pgTAP, psql scripts): detected last, so a plain script folder only counts when no other project shares its root.
    let others: Vec<String> = out.iter().map(|a| a.root().to_string()).collect();
    for dir in sql::roots(root, &markers, &others) {
        if claim("sql", &dir) {
            let prefix = runner_prefix(cfg, &["sql", "pg_prove", "psql"], root, &dir, &[]);
            out.push(Box::new(sql::Sql { root: dir, repo: root.to_path_buf(), prefix }));
        }
    }
    // Shell scripts: bats, shunit2 and plain test scripts, in one project for the whole repository.
    let asked = cfg.project.iter().any(|p| p.kind == "shell");
    if asked || shell::possible(root, &markers) {
        let package = read(root, "", "package.json");
        let of = |tool: &str| {
            let npm = package.contains(&format!("\"{tool}\":"));
            match js_runner_prefix(cfg, &[tool], root, "", if npm { JS_LOCKFILES } else { &[] }) {
                p if p.is_empty() && npm => vec!["npx".to_string()],
                p => p,
            }
        };
        let (bats, bashunit) = (of("bats"), of("bashunit"));
        out.extend(shell::Shell::load(root, asked, &cfg.tests, runner_prefix(cfg, &["shell"], root, "", &[]), bats, bashunit, run_by_bazel).map(|s| Box::new(s) as Box<dyn Adapter>));
    }
    // PowerShell tests, in one project for the whole repository.
    if markers.values().flatten().any(|n| n.to_ascii_lowercase().ends_with(".tests.ps1")) && claim("pester", "") {
        let launcher = Some(runner_prefix(cfg, &["pester", "powershell"], root, "", &[])).filter(|p| !p.is_empty());
        let launcher = launcher.unwrap_or_else(|| ["pwsh", "-NoProfile", "-NonInteractive"].map(String::from).to_vec());
        out.extend(pester::Pester::load(root, launcher).map(|p| Box::new(p) as Box<dyn Adapter>));
    }
    out
}

/// What tells the adapters of one JavaScript runner in one directory apart: one for each config it runs with.
struct JsRun {
    peers: jsrunners::Peers,
    aliases: Vec<(String, Vec<String>)>,
    setup_files: Vec<String>,
}

// ---- device-bound frameworks: helpers

/// The directory holding a `.maestro/` folder that `dir` is (or lies below).
fn maestro_root_of(dir: &str) -> Option<String> {
    let parts: Vec<&str> = dir.split('/').collect();
    let i = parts.iter().position(|p| *p == ".maestro")?;
    Some(parts[..i].join("/"))
}

/// Does this package.json directory use Detox: dependency, `detox` key, or a Detox config file?
fn detox_present(pkg: &serde_json::Value, names: &[String], forced: bool) -> bool {
    let dep = ["dependencies", "devDependencies"].iter().any(|k| pkg[*k].get("detox").is_some());
    forced || dep || pkg.get("detox").is_some() || names.iter().any(|n| n.starts_with(".detoxrc") || n.starts_with("detox.config."))
}

/// Text of every Detox configuration source (package.json `detox` key, `.detoxrc*`, `detox.config.*`).
/// Path aliases (tsconfig `paths`, Jest `moduleNameMapper`) and Jest `testMatch` globs of the project and of each
/// e2e directory: Detox suites usually keep their own `e2e/tsconfig.json` and `e2e/jest.config.js`.
fn detox_js_config(root: &Path, dir: &str, e2e_dirs: &[String]) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    let (mut aliases, mut globs) = (Vec::new(), Vec::new());
    for d in std::iter::once(dir).chain(e2e_dirs.iter().map(String::as_str)) {
        aliases.extend(jsconfig::load_tsconfig(root, d).aliases);
        let names: Vec<String> = std::fs::read_dir(root.join(d)).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        globs.extend(jsconfig::runner_config(root, d, &names).test_globs);
    }
    aliases.sort();
    aliases.dedup();
    globs.sort();
    globs.dedup();
    (aliases, globs)
}

fn detox_config_text(root: &Path, dir: &str, names: &[String], pkg: &serde_json::Value) -> String {
    let mut text = pkg.get("detox").map(|d| d.to_string()).unwrap_or_default();
    for n in names.iter().filter(|n| n.starts_with(".detoxrc") || n.starts_with("detox.config.")) {
        text.push('\n');
        text.push_str(&read(root, dir, n));
    }
    text
}

#[cfg(test)]
mod arg_safety {
    //! A test file named like an option (`-x_test.py`, `--foo.test.js`) must never be read as one.
    use super::*;
    use crate::js::{Flavor, Js};
    use trimtest_core::Command;

    /// No argument that carries the file's name may start with a dash, and the name must appear at all.
    fn assert_safe(cmds: &[Command], what: &str) {
        assert!(!cmds.is_empty(), "{what}: no command");
        let mut seen = false;
        for c in cmds {
            for a in &c.argv {
                if a.contains("dashx") {
                    seen = true;
                    assert!(!a.starts_with('-'), "{what}: `{a}` would be read as an option in {:?}", c.argv);
                }
            }
        }
        assert!(seen, "{what}: file name missing from {cmds:?}");
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn js(flavor: Flavor) -> Js {
        Js {
            root: String::new(),
            abs: std::path::PathBuf::from("/repo"),
            flavor,
            e2e_dirs: vec![],
            aliases: vec![],
            peer_unit_runner: false,
            e2e_rules: Vec::new(),
            prefix: vec![],
            base_url: None,
            workspace: vec![],
            extra_dirs: vec![],
            outside: Default::default(),
            test_globs: vec![],
            setup_files: vec![],
            peers: Default::default(),
            by_function: false,
            exact_imports: vec![],
        }
    }

    fn py(runner: python::PyRunner) -> python::Python {
        python::Python {
            runner,
            root: String::new(),
            prefix: vec![],
            extra_roots: vec![],
            doctest: false,
            test_files: Default::default(),
            nested: vec![],
            unusual: vec![],
            unsure: Default::default(),
            named: None,
        }
    }

    #[test]
    fn js_runners_never_read_a_test_file_as_an_option() {
        for (f, name) in [
            (Flavor::Jest, "-dashx.test.js"),
            (Flavor::Vitest, "--dashx.test.ts"),
            (Flavor::Playwright, "-dashx.spec.ts"),
            (Flavor::Mocha, "-dashx.test.js"),
            (Flavor::NodeTest, "-dashx.test.js"),
            (Flavor::Bun, "-dashx.test.ts"),
            (Flavor::Deno, "-dashx_test.ts"),
            (Flavor::Cypress, "-dashx.cy.js"),
            (Flavor::Wdio, "-dashx.e2e.js"),
        ] {
            assert_safe(&js(f).run_commands(&s(&[name]), false), &format!("{f:?}"));
        }
    }

    #[test]
    fn python_runners_never_read_a_test_file_as_an_option() {
        use python::PyRunner;
        for (runner, name) in [
            (PyRunner::Pytest, "-dashx_test.py"),
            (PyRunner::Pytest, "--dashx_test.py"),
            (PyRunner::Unittest, "-dashx_test.py"),
            (PyRunner::Unittest, "--dashx_test.py"),
            (PyRunner::Behave, "-dashx.feature"),
        ] {
            assert_safe(&py(runner).run_commands(&s(&[name]), false), &format!("{runner:?} {name}"));
        }
        // A directory that starts with a dash, for the runners that take `-s <dir>`.
        for runner in [PyRunner::Unittest, PyRunner::Nose2] {
            assert_safe(&py(runner).run_commands(&s(&["-dashx/test a.py"]), false), &format!("{runner:?} dir"));
        }
    }

    #[test]
    fn python_coverage_never_reads_a_test_file_as_an_option() {
        let scratch = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let run = py(python::PyRunner::Pytest).coverage("-dashx_test.py", repo.path(), scratch.path()).unwrap();
        let cmds: Vec<Command> = run.steps.into_iter().map(|(c, _)| c).collect();
        assert_safe(&cmds[..1], "pytest coverage");
    }

    #[test]
    fn go_dart_patrol_ruby_php_elixir_never_read_a_test_file_as_an_option() {
        let go = go::Go { root: String::new(), module: "m".into(), local_modules: vec![], work_dirs: vec![] };
        assert_safe(&go.run_commands(&s(&["-dashx/a_test.go"]), false), "go");

        for flutter in [false, true] {
            let d = dart::Dart { root: String::new(), package: "p".into(), flutter, local_packages: vec![], members: vec![], assets: vec![], patrol: None, full_runs: vec![] };
            assert_safe(&d.run_commands(&s(&["-dashx_test.dart"]), false), "dart");
            let p = dart::DartPatrol { dart: d, prefix: vec![] };
            assert_safe(&p.run_commands(&s(&["-dashx_test.dart"]), false), "patrol");
        }

        let rb = ruby::Ruby { root: String::new(), rspec: true, minitest: true, rails: false, has_rakefile: true, prefix: vec![], implicit: vec![] };
        assert_safe(&rb.run_commands(&s(&["-dashx_spec.rb", "-dashx_test.rb"]), false), "ruby");

        let php = php::Php { root: String::new(), abs: "/nonexistent".into(), pest: false, framework: false, prefix: vec![], extra_triggers: vec![], rules: Default::default() };
        assert_safe(&php.run_commands(&s(&["-dashxTest.php"]), false), "php");

        let ex = elixir::Elixir::from_texts("", &[(String::new(), "defmodule M.MixProject do\n  def project, do: [app: :m]\nend\n".into())]);
        assert_safe(&ex.run_commands(&s(&["test/-dashx_test.exs"]), false), "elixir (nested)");
        assert_safe(&ex.run_commands(&s(&["-dashx_test.exs"]), false), "elixir");
    }

    #[test]
    fn dotnet_sql_maestro_detox_never_read_a_test_file_as_an_option() {
        use std::collections::BTreeMap;
        let proj = dotnet::Proj { dir: String::new(), refs: vec![], test: true, opaque: false, linked: vec![], usings: vec![] };
        let dn = dotnet::Dotnet { root: String::new(), abs: "/nonexistent".into(), projects: BTreeMap::from([("-dashx.csproj".to_string(), proj)]), solutions: vec![], known: Default::default() };
        assert_safe(&dn.run_commands(&s(&["T.cs"]), false), "dotnet");
        assert_safe(&dn.run_commands(&[], true), "dotnet all");

        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("-dashx.sql"), "select 1;\n").unwrap();
        let sql = sql::Sql { root: String::new(), repo: d.path().to_path_buf(), prefix: vec![] };
        assert_safe(&sql.run_commands(&s(&["-dashx.sql"]), false), "sql plain");
        std::fs::write(d.path().join("-dashx.sql"), "select plan(1);\n").unwrap();
        assert_safe(&sql.run_commands(&s(&["-dashx.sql"]), false), "sql pgtap");

        assert_safe(&maestro::Maestro { root: String::new() }.run_commands(&s(&["-dashx.yaml"]), false), "maestro");
        assert_safe(&detox::Detox { root: String::new(), e2e_dirs: vec!["e2e".into()], prefix: vec![], aliases: vec![], test_globs: vec![] }.run_commands(&s(&["-dashx.test.js"]), false), "detox");
    }

    #[test]
    fn names_with_spaces_and_brackets_stay_one_argument() {
        let c = py(python::PyRunner::Pytest).run_commands(&s(&["tests/a b[1].py"]), false);
        assert_eq!(c[0].argv.last().unwrap(), "tests/a b[1].py");
    }

    /// Mirrors how core compiles a trigger (`trimtest_core::glob`), with globset directly.
    fn compiles(pattern: &str) -> Result<(), String> {
        let pat = if let Some(dir) = pattern.strip_suffix('/') {
            format!("**/{}/**", dir.trim_start_matches("./"))
        } else if pattern.contains('/') {
            pattern.trim_start_matches("./").to_string()
        } else {
            pattern.to_string()
        };
        globset::GlobBuilder::new(&pat).literal_separator(false).backslash_escape(true).build().map(|_| ()).map_err(|e| e.to_string())
    }

    #[test]
    fn every_adapters_full_run_triggers_are_valid_globs() {
        let d = tempfile::tempdir().unwrap();
        let mut all: Vec<Box<dyn Adapter>> = Vec::new();
        for f in [Flavor::Jest, Flavor::Vitest, Flavor::Playwright, Flavor::Mocha, Flavor::NodeTest, Flavor::Bun, Flavor::Deno, Flavor::Cypress, Flavor::Wdio] {
            all.push(Box::new(js(f)));
        }
        for r in [python::PyRunner::Pytest, python::PyRunner::Unittest, python::PyRunner::Nose2, python::PyRunner::Behave] {
            all.push(Box::new(py(r)));
        }
        all.push(Box::new(go::Go { root: "g".into(), module: "m".into(), local_modules: vec![], work_dirs: vec![] }));
        all.push(Box::new(dart::Dart {
            root: "d".into(),
            package: "p".into(),
            flutter: true,
            local_packages: vec![],
            members: vec![],
            assets: vec!["assets/**".into()],
            patrol: None,
            full_runs: vec![],
        }));
        all.push(Box::new(ruby::Ruby { root: "r".into(), rspec: true, minitest: true, rails: false, has_rakefile: true, prefix: vec![], implicit: vec![] }));
        all.push(Box::new(php::Php { root: "x".into(), abs: d.path().into(), pest: false, framework: false, prefix: vec![], extra_triggers: vec![], rules: Default::default() }));
        all.push(Box::new(elixir::Elixir::from_texts("e", &[("e".into(), "def project, do: [app: :m]".into())])));
        all.push(Box::new(dotnet::Dotnet { root: "n".into(), abs: d.path().into(), projects: Default::default(), solutions: vec![], known: Default::default() }));
        all.push(Box::new(sql::Sql { root: "q".into(), repo: d.path().into(), prefix: vec![] }));
        all.push(Box::new(maestro::Maestro { root: "m".into() }));
        all.push(Box::new(detox::Detox { root: "t".into(), e2e_dirs: vec!["t/e2e".into()], prefix: vec![], aliases: vec![], test_globs: vec![] }));
        all.push(Box::new(rust::Rust { root: "u".into(), crates: Default::default(), opaque: Default::default(), expr: Default::default() }));
        for gradle in [true, false] {
            all.push(Box::new(jvm::Jvm {
                root: "j".into(),
                gradle,
                wrapper: false,
                abs: d.path().into(),
                project_dirs: Default::default(),
                files: Default::default(),
                opaque: Default::default(),
                own_agent: Default::default(),
            }));
        }
        // Whatever `detect` builds for a repo holding every marker file, on top of the hand-built ones.
        for m in ["package.json", "pyproject.toml", "go.mod", "pubspec.yaml", "Gemfile", "composer.json", "mix.exs", "pom.xml", "build.gradle", "Cargo.toml", "Package.swift", "build.zig"] {
            let sub = d.path().join(m.replace('.', "_"));
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join(m), "").unwrap();
        }
        std::fs::create_dir_all(d.path().join("tests")).unwrap();
        std::fs::write(d.path().join("tests/a.bats"), "").unwrap();
        all.extend(detect(d.path(), &trimtest_core::config::Config::default()));
        for a in &all {
            for g in a.full_run_triggers() {
                if let Err(e) = compiles(&g) {
                    panic!("{}: trigger glob `{g}` does not compile: {e}", a.name());
                }
            }
        }
    }
}

#[cfg(test)]
mod any_spec_sync {
    /// The graph crate cannot depend on core, so it carries its own copy of the wildcard import.
    #[test]
    fn graph_and_core_agree_on_any_spec() {
        assert_eq!(trimtest_graph::ANY_SPEC, trimtest_core::adapter::ANY_SPEC);
    }
}

#[cfg(test)]
mod dart_workspace {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (rel, body) in files {
            let p = d.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        d
    }

    fn names(root: &Path) -> Vec<String> {
        detect(root, &trimtest_core::config::Config::default()).iter().filter(|a| a.name().starts_with("dart") || a.name().starts_with("flutter")).map(|a| a.name()).collect()
    }

    #[test]
    fn deep_test_files_make_a_project_and_deep_config_files_do_not() {
        let d = tempfile::tempdir().unwrap();
        let w = |f: &str, t: &str| {
            let p = d.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        w("cli/assets/skills/brand/scripts/tests/test_a.py", "import pytest\n");
        w("a/b/c/d/e/f/template/package.json", r#"{"devDependencies":{"vitest":"4"}}"#);
        w("mobile/android/app/src/androidTest/assets/web/demo/x/package.json", r#"{"devDependencies":{"vitest":"4"}}"#);
        w("mobile/android/build.gradle", "");
        w("mobile/android/app/build.gradle", "");
        w("mobile/android/app/src/androidTest/kotlin/com/acme/app/DeviceTest.kt", "");
        let got: Vec<String> = detect(d.path(), &Default::default()).iter().map(|a| a.name()).collect();
        assert!(got.contains(&"pytest@cli/assets/skills/brand/scripts".to_string()) && got.contains(&"android-instrumented@mobile/android".to_string()), "{got:?}");
        assert!(!got.iter().any(|n| n.contains("template") || n.contains("assets/web")), "{got:?}");
    }

    #[test]
    fn a_nested_pubspec_the_workspace_does_not_list_gets_its_own_adapter() {
        let d = tree(&[
            (
                "pubspec.yaml",
                "name: outer
workspace:
  - packages/a
",
            ),
            (
                "packages/a/pubspec.yaml",
                "name: a
",
            ),
            (
                "example/pubspec.yaml",
                "name: example
",
            ),
            (
                "tools/gen/pubspec.yaml",
                "name: gen
",
            ),
        ]);
        let n = names(d.path());
        assert!(n.contains(&"dart@example".to_string()), "{n:?}");
        assert!(n.contains(&"dart@tools/gen".to_string()), "{n:?}");
        assert!(!n.contains(&"dart@packages/a".to_string()), "a listed member is absorbed: {n:?}");
    }

    #[test]
    fn a_full_run_runs_each_member_that_has_tests_and_skips_a_root_without_any() {
        let d = tree(&[
            ("pubspec.yaml", "name: ws\nworkspace:\n  - packages/a\n  - packages/b\n  - packages/c\n"),
            ("packages/a/pubspec.yaml", "name: a\n"),
            ("packages/a/test/a_test.dart", "void main() {}\n"),
            ("packages/b/pubspec.yaml", "name: b\ndependencies:\n  flutter:\n    sdk: flutter\n"),
            ("packages/b/test/b_test.dart", "void main() {}\n"),
            ("packages/c/pubspec.yaml", "name: c\n"),
        ]);
        let all = detect(d.path(), &trimtest_core::config::Config::default());
        let dart = all.iter().find(|a| a.name() == "dart@example" || a.name().starts_with("dart")).unwrap();
        let got: Vec<(String, String)> = dart.run_commands(&[], true).into_iter().map(|c| (c.cwd, c.argv.join(" "))).collect();
        assert_eq!(got, vec![("packages/a".to_string(), "dart test".to_string()), ("packages/b".to_string(), "flutter test".to_string())]);
    }

    #[test]
    fn an_unlisted_package_is_its_own_project_and_sees_its_path_dependency() {
        let d = tree(&[
            ("pubspec.yaml", "name: ws\nworkspace:\n  - packages/core\n"),
            ("packages/core/pubspec.yaml", "name: core\n"),
            ("packages/legacy/pubspec.yaml", "name: legacy\ndependencies:\n  core:\n    path: ../core\n"),
        ]);
        assert!(names(d.path()).contains(&"dart@packages/legacy".to_string()));
        let spec = read(d.path(), "packages/legacy", "pubspec.yaml");
        assert_eq!(dart_local_packages(d.path(), "packages/legacy", &spec), vec![("core".to_string(), "packages/core".to_string())]);
    }

    #[test]
    fn a_nested_pubspec_without_any_workspace_is_its_own_project() {
        let d = tree(&[
            (
                "pubspec.yaml",
                "name: outer
",
            ),
            (
                "packages/a/pubspec.yaml",
                "name: a
",
            ),
        ]);
        assert!(names(d.path()).contains(&"dart@packages/a".to_string()));
    }

    #[test]
    fn melos_packages_globs_are_members() {
        let d = tree(&[
            (
                "pubspec.yaml",
                "name: ws
",
            ),
            (
                "melos.yaml",
                "name: ws
packages:
  - \"packages/*\"
",
            ),
            (
                "packages/a/pubspec.yaml",
                "name: a
",
            ),
            (
                "other/b/pubspec.yaml",
                "name: b
",
            ),
        ]);
        let n = names(d.path());
        assert!(!n.contains(&"dart@packages/a".to_string()), "{n:?}");
        assert!(n.contains(&"dart@other/b".to_string()), "{n:?}");
        assert_eq!(dart_member_dirs(d.path(), ""), vec!["packages/a".to_string()]);
    }

    #[test]
    fn path_dependencies_close_transitively_and_read_every_member() {
        let d = tree(&[
            ("pubspec.yaml", "name: ws\nworkspace:\n  - packages/app\n"),
            ("packages/app/pubspec.yaml", "name: app\ndependencies:\n  core:\n    path: ../core\n"),
            ("packages/core/pubspec.yaml", "name: core\ndependencies:\n  util: {path: ../../libs/util}\n"),
            ("libs/util/pubspec.yaml", "name: util\n"),
        ]);
        let spec = std::fs::read_to_string(d.path().join("pubspec.yaml")).unwrap();
        let got = dart_local_packages(d.path(), "", &spec);
        for want in ["app", "core", "util"] {
            assert!(got.iter().any(|(n, _)| n == want), "{want} missing from {got:?}");
        }
    }

    #[test]
    fn a_path_dependency_cycle_terminates() {
        let d = tree(&[("a/pubspec.yaml", "name: a\ndependencies:\n  b:\n    path: ../b\n"), ("b/pubspec.yaml", "name: b\ndependencies:\n  a:\n    path: ../a\n")]);
        let spec = std::fs::read_to_string(d.path().join("a/pubspec.yaml")).unwrap();
        let got = dart_local_packages(d.path(), "a", &spec);
        assert!(got.iter().any(|(n, _)| n == "b"), "{got:?}");
    }

    #[test]
    fn crlf_pubspecs_still_yield_path_dependencies_and_assets() {
        let d = tree(&[("lib_a/pubspec.yaml", "name: lib_a\r\n")]);
        let spec = "name: app\r\ndependencies:\r\n  lib_a:\r\n    path: ../lib_a\r\nflutter:\r\n  assets:\r\n    - assets/img/\r\n    - assets/a.json\r\n";
        let got = dart_local_packages(d.path(), "app", spec);
        assert_eq!(got, vec![("lib_a".to_string(), "lib_a".to_string())], "{got:?}");
        assert_eq!(dart_assets("app", spec), vec!["app/assets/a.json".to_string(), "app/assets/img/**".to_string()]);
        let ws = "name: ws\r\nworkspace:\r\n  - pkg\r\n";
        assert_eq!(dart_local_packages(d.path(), "", ws).len(), 0, "member without a pubspec is skipped, not crashed");
    }

    #[test]
    fn path_dependency_assets_and_pubspecs_are_full_run_triggers() {
        let d = tree(&[("app/pubspec.yaml", "name: app\ndependencies:\n  core:\n    path: ../core\n"), ("core/pubspec.yaml", "name: core\nflutter:\n  assets:\n    - res/\n")]);
        let a = detect(d.path(), &trimtest_core::config::Config::default());
        let app = a.iter().find(|x| x.name() == "dart@app").expect("app adapter");
        let t = app.full_run_triggers();
        let hit = |p: &str| t.iter().any(|g| trimtest_core::glob::matches(g, p));
        assert!(hit("core/res/logo.png"), "{t:?}");
        assert!(hit("core/pubspec.yaml"), "{t:?}");
        assert!(hit("app/pubspec_overrides.yaml") && hit("app/melos.yaml") && hit("app/sub/flutter_test_config.dart"), "{t:?}");
    }
}
