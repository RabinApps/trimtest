//! What the BUILD files of a Bazel workspace say: the targets, the files each is made of, and what each depends on.
//!
//! Macros are not run. A target depends on every label and file its call mentions, and on every label mentioned in the
//! macros that call goes through, so a macro can add edges that are not there but hides none that are written down.
use super::starlark::{self, Call, File, Value};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};

pub const BUILD_FILES: [&str; 2] = ["BUILD.bazel", "BUILD"];
pub const WORKSPACE_FILES: [&str; 4] = ["MODULE.bazel", "REPO.bazel", "WORKSPACE.bazel", "WORKSPACE"];

/// Arguments that name no input.
const NOT_INPUTS: &[&str] = &[
    "name",
    "tags",
    "visibility",
    "default_visibility",
    "licenses",
    "compatible_with",
    "restricted_to",
    "exec_compatible_with",
    "target_compatible_with",
    "features",
    "size",
    "timeout",
    "deprecation",
];
/// Arguments whose strings are files or targets, also without a colon.
const INPUTS: &[&str] = &[
    "srcs",
    "src",
    "hdrs",
    "textual_hdrs",
    "main",
    "data",
    "deps",
    "implementation_deps",
    "runtime_deps",
    "exports",
    "actual",
    "tools",
    "resources",
    "embed",
    "embedsrcs",
    "test_file",
    "test_files",
    "test_src",
    "test_srcs",
    "proto",
    "library",
    "tests",
];
/// Arguments that name what a rule makes.
const OUTPUTS: &[&str] = &["out", "outs", "hdrs_out", "output", "outputs"];
/// Calls that make no target.
const NOT_TARGETS: &[&str] = &[
    "package",
    "exports_files",
    "package_group",
    "licenses",
    "workspace",
    "module",
    "print",
    "fail",
    "len",
    "range",
    "select",
    "depset",
    "struct",
    "glob",
    "sorted",
    "list",
    "dict",
    "enumerate",
    "zip",
];

#[derive(Default)]
pub struct Target {
    pub package: String,
    /// `None` when the name is put together at run time.
    pub name: Option<String>,
    /// A test rule that a plain `bazel test //...` runs.
    pub test: bool,
    /// An `sh_test`, which runs its source. Other test rules may only check the scripts they name.
    pub runs_script: bool,
    /// Files it is made of.
    pub files: BTreeSet<String>,
    /// Files among them that its `srcs` or `main` name.
    pub sources: BTreeSet<String>,
    /// Files among them that are more than code to compile: a test may read them as they are.
    pub data: BTreeSet<String>,
    /// Patterns of files that would belong to it as well, if they were there: of one that was deleted, nothing else is left.
    pub reads: BTreeSet<String>,
    pub deps: BTreeSet<usize>,
}

#[derive(Default)]
pub struct Graph {
    pub targets: Vec<Target>,
    /// Package directory -> its BUILD file.
    pub packages: BTreeMap<String, String>,
    /// BUILD or `.bzl` file -> the `.bzl` files it loads.
    pub loads: BTreeMap<String, BTreeSet<String>>,
    /// Files that decide where code from outside comes from, and the `.bzl` files they load.
    pub workspace: BTreeSet<String>,
    /// Directories of repositories inside this one -> the name this one has for them.
    pub inner: BTreeMap<String, String>,
    /// Workspaces below this one that `.bazelignore` keeps from it: their tests only run from there.
    pub apart: Vec<String>,
    /// Repositories outside this workspace that it uses.
    pub around: Vec<String>,
}

/// One package while the graph is built.
#[derive(Default)]
struct Package {
    files: Vec<String>,
    /// Name of a target, or of a file it makes -> targets.
    named: BTreeMap<String, Vec<usize>>,
    /// Names put together at run time, as patterns.
    patterns: Vec<(Regex, usize)>,
    /// Targets of whose name nothing is known.
    unnamed: Vec<usize>,
    all: Vec<usize>,
}

/// Where the function that makes a target comes from.
#[derive(Clone, Copy, PartialEq)]
enum From {
    /// A rule of Bazel itself, which makes the one target.
    Rule,
    /// A `.bzl` file that was read.
    Macro,
    /// Another repository.
    Elsewhere,
}

struct Made {
    from: From,
    /// Names that the macro puts together.
    patterns: BTreeSet<String>,
    /// The words it is given.
    words: BTreeSet<String>,
}

/// Everything a macro mentions.
#[derive(Clone, Default)]
struct Mentions {
    /// Strings, each with the package it is written in.
    strings: BTreeSet<Place>,
    /// `native.glob` calls, which look in the package that uses the macro.
    globs: Vec<(Vec<String>, Vec<String>)>,
}

/// A package, or the file of a macro, and a name in it.
type Place = (String, String);

struct Reader<'a> {
    root: &'a str,
    /// Every file of the workspace.
    files: &'a BTreeSet<String>,
    parsed: BTreeMap<String, File>,
    packages: BTreeMap<String, Package>,
    /// Name of a repository that lies inside this one -> its directory.
    repositories: BTreeMap<String, String>,
    /// Their directories, without those that only look like one, and the name this workspace has for each.
    declared: BTreeMap<String, String>,
    /// Workspaces below this one that nothing was seen to declare. `//` in them means their own directory where they are used
    /// as a repository, and this workspace where they are not.
    undeclared: BTreeSet<String>,
    /// Those among them whose BUILD file is written elsewhere, so that any label in them means all their files.
    unread: BTreeSet<String>,
    /// How each target is made.
    makes: Vec<Made>,
    macros: std::cell::RefCell<BTreeMap<Place, std::rc::Rc<Mentions>>>,
}

/// Does a rule or macro of this name make tests?
fn is_test_rule(function: &str) -> bool {
    let words: Vec<&str> = function.split('_').collect();
    // `test_suite` lists tests of other rules. A macro such as `java_test_suite` makes them.
    if function != "test_suite" && function.ends_with("_test_suite") {
        return true;
    }
    let test = words.iter().any(|w| matches!(*w, "test" | "tests"));
    let other = words.iter().any(|w| matches!(*w, "suite" | "library" | "group" | "data" | "srcs" | "util" | "utils" | "binary" | "filegroup"));
    let ends = matches!(words.last(), Some(&"test" | &"tests"));
    test && (ends || !other) && function != "build_test"
}

/// The files that a string put together at run time may mean: what is not known may hold any number of directories.
fn computed_regex(text: &str) -> Option<Regex> {
    Regex::new(&format!("^{}$", text.split('*').map(regex::escape).collect::<Vec<_>>().join(".*"))).ok()
}

/// Bazel's globs: `*` stays inside a directory, `**` does not.
fn glob_regex(pattern: &str) -> Option<Regex> {
    let mut out = String::from("^");
    let mut rest = pattern;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("**/") {
            out.push_str("(?:.*/)?");
            rest = r;
        } else if let Some(r) = rest.strip_prefix("**") {
            out.push_str(".*");
            rest = r;
        } else if let Some(r) = rest.strip_prefix('*') {
            out.push_str("[^/]*");
            rest = r;
        } else {
            let end = rest.find('*').unwrap_or(rest.len());
            out.push_str(&regex::escape(&rest[..end]));
            rest = &rest[end..];
        }
    }
    Regex::new(&(out + "$")).ok()
}

impl Graph {
    /// Read the workspace at `root`. `files` are the files of the repository.
    pub fn load(repo: &Path, root: &str, files: &BTreeSet<String>) -> Graph {
        let text = |rel: &str| std::fs::read(repo.join(rel)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let ignored = ignored_by(root, &text);
        let (mut out, inside): (Vec<&String>, Vec<&String>) = files.iter().filter(|f| under_root(root, f)).partition(|f| ignored.iter().any(|i| under_root(i, f)));
        let mut inside: BTreeSet<String> = inside.into_iter().cloned().collect();
        let is_read = |f: &str| f.ends_with(".bzl") || f.ends_with("MODULE.bazel") || WORKSPACE_FILES.contains(&f.rsplit('/').next().unwrap_or(f));
        let mut parsed: BTreeMap<String, File> = inside.iter().filter(|f| is_read(f)).map(|f| (f.clone(), starlark::read(&text(f)))).collect();
        // `.bazelignore` keeps a directory out of the packages of this workspace, and not out of a repository declared there.
        let declared = repositories(root, &parsed, files).declared;
        let (mut used, rest): (Vec<&String>, Vec<&String>) = out.into_iter().partition(|f| declared.keys().any(|d| under_root(d, f) && !under_root(d, root)));
        out = rest;
        // One outside this workspace, such as the repository that an example in it shows: `path = "../.."`.
        let around: Vec<String> = declared.into_keys().filter(|d| !under_root(root, d)).collect();
        for d in &around {
            let ignored = ignored_by(d, &text);
            used.extend(files.iter().filter(|f| under_root(d, f) && !under_root(root, f) && !ignored.iter().any(|i| under_root(i, f))));
        }
        parsed.extend(used.iter().filter(|f| is_read(f)).map(|f| (f.to_string(), starlark::read(&text(f)))));
        inside.extend(used.into_iter().cloned());
        let mut apart: Vec<String> = Vec::new();
        for dir in out.iter().filter(|f| is_workspace_file(f)).map(|f| parent(f)) {
            if !apart.iter().any(|a| under_root(a, dir)) {
                apart.push(dir.to_string());
            }
        }
        let base = |f: &str| f.rsplit('/').next().unwrap_or(f).to_string();

        let mut build: BTreeMap<String, String> = BTreeMap::new();
        for name in BUILD_FILES.iter().rev() {
            build.extend(inside.iter().filter(|f| base(f) == *name).map(|f| (parent(f).to_string(), f.clone())));
        }
        parsed.extend(build.values().map(|f| (f.clone(), starlark::read(&text(f)))));

        let Repositories { named: repositories, declared, unread } = repositories(root, &parsed, &inside);
        let mut packages: BTreeMap<String, Package> = build.keys().map(|d| (d.clone(), Package::default())).collect();
        for f in &inside {
            let mut dir = parent(f);
            loop {
                if let Some(p) = packages.get_mut(dir) {
                    p.files.push(strip_root(dir, f).to_string());
                    break;
                }
                if dir.is_empty() || dir == root {
                    break;
                }
                dir = parent(dir);
            }
        }
        let inner = declared.clone();
        let undeclared = inside.iter().filter(|f| is_workspace_file(f)).map(|f| parent(f)).filter(|d| *d != root && !declared.contains_key(*d)).map(String::from).collect();
        let mut reader = Reader { root, files: &inside, parsed, packages, repositories, declared, undeclared, unread, makes: Vec::new(), macros: Default::default() };
        let mut graph = Graph { packages: build, inner, apart, around, ..Graph::default() };
        reader.targets(&mut graph);
        for (file, p) in &reader.parsed {
            let loaded = p.loaded.iter().filter_map(|l| reader.file_of(l, file)).collect();
            graph.loads.insert(file.clone(), loaded);
        }
        let mut todo: Vec<String> = WORKSPACE_FILES.iter().map(|n| join(root, n)).filter(|f| inside.contains(f)).collect();
        // The extensions and toolchains of a module also count where it is used. Those of a WORKSPACE file don't.
        todo.extend(graph.around.iter().map(|d| join(d, "MODULE.bazel")).filter(|f| inside.contains(f)));
        while let Some(f) = todo.pop() {
            if graph.workspace.insert(f.clone()) {
                todo.extend(graph.loads.get(&f).into_iter().flatten().cloned());
                let included = reader.parsed.get(&f).into_iter().flat_map(|p| &p.calls).filter(|c| c.function == "include").flat_map(|c| &c.args).flat_map(|(_, v)| &v.strings);
                todo.extend(included.filter_map(|l| reader.file_of(l, &f)));
            }
        }
        reader.pointed_at(&mut graph, &text);
        graph
    }
}

/// The directories that the workspace at `root` leaves out.
fn ignored_by(root: &str, text: &dyn Fn(&str) -> String) -> Vec<String> {
    text(&join(root, ".bazelignore")).lines().map(|l| l.trim().trim_end_matches('/')).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| join(root, l)).collect()
}

/// Does this file make its directory a workspace?
fn is_workspace_file(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name != "REPO.bazel" && WORKSPACE_FILES.contains(&name)
}

/// The directory `path` below `base`, either of which may be empty.
fn below(base: &str, path: &str) -> String {
    if path.is_empty() {
        base.to_string()
    } else {
        join(base, path)
    }
}

#[derive(Default)]
struct Repositories {
    named: BTreeMap<String, String>,
    declared: BTreeMap<String, String>,
    unread: BTreeSet<String>,
}

/// The repositories that the workspace at `root` finds in its own directories.
fn repositories(root: &str, parsed: &BTreeMap<String, File>, files: &BTreeSet<String>) -> Repositories {
    let mut out = Repositories::default();
    let text = |call: &Call, k: &str| call.arg(k).and_then(|v| v.strings.first()).filter(|s| !s.contains('*')).cloned();
    let calls = |f: &String| parsed[f].calls.iter();
    let own = parsed.keys().filter(|f| parent(f) == root && (is_workspace_file(f) || f.ends_with("MODULE.bazel")));
    for call in own.clone().flat_map(calls).filter(|c| matches!(c.function.as_str(), "workspace" | "module")) {
        out.named.extend([call.name().map(String::from), text(call, "repo_name")].into_iter().flatten().map(|n| (n, root.to_string())));
    }
    let workspaces: BTreeSet<&str> = files.iter().filter(|f| is_workspace_file(f)).map(|f| parent(f)).collect();
    // Also in macros and module extensions. What a workspace below says is about its own directories.
    for l in parsed.iter().filter(|(f, _)| under_root(root, f) && (!is_workspace_file(f) || parent(f) == root)).flat_map(|(_, p)| &p.located) {
        let Some(dir) = normalize(&join(root, &l.path)).filter(|d| d != root) else { continue };
        let known = matches!(l.function.as_str(), "local_repository" | "local_path_override" | "new_local_repository");
        if known || workspaces.contains(dir.as_str()) {
            if l.function == "new_local_repository" {
                out.unread.insert(dir.clone());
            }
            out.declared.insert(dir.clone(), l.name.clone());
            out.named.insert(l.name.clone(), dir);
        }
    }
    for call in own.flat_map(calls).filter(|c| c.function == "bazel_dep") {
        if let (Some(theirs), Some(ours)) = (call.name(), text(call, "repo_name")) {
            if let Some(dir) = out.named.get(theirs).cloned() {
                out.declared.insert(dir.clone(), ours.clone());
                out.named.insert(ours, dir);
            }
        }
    }
    // One that is declared in a way that is not seen is mostly called like its directory.
    for dir in workspaces.into_iter().filter(|d| *d != root) {
        out.named.entry(dir.rsplit('/').next().unwrap_or(dir).to_string()).or_insert_with(|| dir.to_string());
    }
    out
}

impl Reader<'_> {
    /// Files that the workspace files and `.bazelrc` point at decide how everything is built, or what code from outside
    /// looks like: toolchains, lock files, patches, BUILD files for other repositories.
    fn pointed_at(&self, graph: &mut Graph, text: &dyn Fn(&str) -> String) {
        let mut t = Target::default();
        // A macro of another repository is called from this workspace, and its labels may mean either.
        let homes = |f: &str| BTreeSet::from([self.root, self.workspace_of(parent(f))]);
        let parsed = || graph.workspace.iter().filter_map(|f| Some((f, self.parsed.get(f)?))).flat_map(|(f, p)| homes(f).into_iter().map(move |at| (at, p)));
        for (at, call) in parsed().flat_map(|(at, p)| p.calls.iter().map(move |c| (at, c))) {
            let used = call.function.starts_with("register_");
            for (_, v) in call.args.iter().filter(|(k, _)| !matches!(k.as_deref(), Some("name" | "path"))) {
                v.strings.iter().for_each(|s| self.points_at(s, at, used, &mut t));
            }
        }
        for (at, v) in parsed().flat_map(|(at, p)| p.defined.values().map(move |v| (at, v))) {
            let used = v.names.iter().any(|n| n.starts_with("register_"));
            v.strings.iter().for_each(|s| self.points_at(s, at, used, &mut t));
        }
        let mut todo = vec![join(self.root, ".bazelrc")];
        let mut seen = BTreeSet::new();
        while let Some(rc) = todo.pop().filter(|_| seen.len() < 100) {
            if !self.files.contains(&rc) || !seen.insert(rc.clone()) {
                continue;
            }
            for line in text(&rc).lines().map(str::trim).filter(|l| !l.starts_with('#')) {
                let words: Vec<&str> = line.split_whitespace().map(|w| w.trim_matches(['"', '\''])).collect();
                let path = |w: &str| w.trim_start_matches("%workspace%/").trim_start_matches("./").to_string();
                if let [Some(&("import" | "try-import")), Some(file)] = [words.first(), words.get(1)] {
                    todo.push(join(self.root, &path(file)));
                }
                let apart = words.windows(2).filter(|w| w[0].starts_with("--") && !w[0].contains('=') && !w[1].starts_with('-') && !w[1].contains("..."));
                apart.filter(|w| w[1].contains(['/', '.'])).for_each(|w| self.points_at(&path(w[1]), self.root, true, &mut t));
                // `--platforms=//p:x`, `--action_env=TOOL=tools/x`. What stands alone is a target to build.
                let options = words.iter().filter(|w| w.starts_with("--")).filter_map(|w| w.split_once('='));
                options.flat_map(|(_, v)| v.split(['=', ','])).filter(|v| v.contains(['/', '.'])).for_each(|v| self.points_at(&path(v), self.root, true, &mut t));
            }
            t.files.insert(rc);
        }
        let mut targets: Vec<usize> = t.deps.iter().copied().collect();
        let mut seen: BTreeSet<usize> = t.deps.clone();
        while let Some(id) = targets.pop() {
            t.files.extend(graph.targets[id].files.iter().cloned());
            t.files.extend(graph.packages.get(&graph.targets[id].package).cloned());
            targets.extend(graph.targets[id].deps.iter().filter(|d| seen.insert(**d)));
        }
        graph.workspace.extend(t.files);
    }

    /// `s` stands in a file of the workspace at `at`. `used`: a target counts too, with all it is made of, and not only a file.
    fn points_at(&self, s: &str, at: &str, used: bool, t: &mut Target) {
        if s.contains(char::is_whitespace) || s.contains('*') {
            return;
        }
        let Some((package, name)) = self.label(s, at) else {
            t.files.extend(Some(join(at, s)).filter(|f| s.contains(['/', '.']) && self.files.contains(f)));
            return;
        };
        if !used {
            t.files.extend(Some(join(&package, &name)).filter(|f| self.files.contains(f)));
            return;
        }
        let below = if name == "..." { Some(package.as_str()) } else { package.strip_suffix("...").map(|p| p.trim_end_matches('/')) };
        match below {
            Some(below) => t.deps.extend(self.packages.iter().filter(|(d, _)| under_root(below, d)).flat_map(|(_, p)| &p.all)),
            None if name == "all" => t.deps.extend(self.packages.get(&package).into_iter().flat_map(|p| &p.all)),
            None if self.find(&package, &name, t) => {}
            None => self.without_target(&package, t),
        }
    }

    fn targets(&mut self, graph: &mut Graph) {
        let mut made: Vec<(usize, String, Call)> = Vec::new();
        for (dir, file) in &graph.packages {
            for call in &self.parsed[file].calls {
                if NOT_TARGETS.contains(&call.function.as_str()) {
                    continue;
                }
                let pkg = self.packages.get_mut(dir).expect("every BUILD file has its package");
                let id = graph.targets.len();
                let name = call.name().map(String::from);
                match &name {
                    Some(n) => pkg.named.entry(n.clone()).or_default().push(id),
                    // Without a name this is no rule, unless a macro makes one up.
                    None => {
                        let written = call.arg("name").map(|v| v.strings.clone()).unwrap_or_default();
                        let known = pkg.patterns.len();
                        pkg.patterns.extend(written.iter().filter(|s| s.contains('*') && !s.trim_matches('*').is_empty()).filter_map(|s| Some((glob_regex(s)?, id))));
                        if call.arg("name").is_some() && pkg.patterns.len() == known {
                            pkg.unnamed.push(id);
                        }
                    }
                }
                for written in OUTPUTS.iter().filter_map(|k| call.arg(k)) {
                    let outs = expand(&self.parsed, written, file);
                    for out in outs.strings.iter().map(|o| o.trim_start_matches(':')) {
                        match computed_regex(out).filter(|_| out.contains('*')) {
                            Some(r) if !out.trim_matches('*').is_empty() => pkg.patterns.push((r, id)),
                            Some(_) => pkg.unnamed.push(id),
                            None => pkg.named.entry(out.to_string()).or_default().push(id),
                        }
                    }
                }
                pkg.all.push(id);
                let manual = call.arg("tags").is_some_and(|t| t.strings.contains("manual"));
                graph.targets.push(Target { package: dir.clone(), name, test: is_test_rule(&call.function) && !manual, runs_script: call.function == "sh_test", ..Target::default() });
                made.push((id, file.clone(), call.clone()));
            }
        }
        for (_, file, call) in &made {
            let patterns: BTreeSet<String> =
                self.mentions(&call.function, file).strings.iter().map(|(s, _)| s.clone()).filter(|s| s.contains('*') && !s.trim_matches('*').is_empty() && !s.contains([' ', '/', ':'])).collect();
            let words = if patterns.is_empty() { BTreeSet::new() } else { call.args.iter().flat_map(|(_, v)| v.strings.iter().cloned()).collect() };
            let from = match self.parsed[file].loads.get(&call.function) {
                None => From::Rule,
                Some((_, label)) if self.file_of(label, file).is_some() => From::Macro,
                Some(_) => From::Elsewhere,
            };
            self.makes.push(Made { from, patterns, words });
        }
        for (id, file, call) in made {
            let dir = graph.targets[id].package.clone();
            let mut t = Target::default();
            let inputs = call.args.iter().filter(|(k, _)| !k.as_deref().is_some_and(|k| NOT_INPUTS.contains(&k)));
            for (key, value) in inputs.map(|(k, v)| (k.as_deref(), v)).chain([(None, &call.around)]) {
                let mut full = expand(&self.parsed, value, &file);
                let before = t.files.clone();
                // The words of a list of names are no labels, although a target may be called the same.
                if key.is_some_and(|k| k.contains("name")) {
                    full.strings.retain(|s| s.starts_with([':', '/', '@']) || self.files.contains(&join(&dir, s)));
                    full.strings.retain(|s| !self.packages[&dir].named.contains_key(s));
                }
                self.inputs(&full, &file, &dir, key.is_some_and(|k| INPUTS.contains(&k)), &mut t);
                // A macro of this name may hand its sources on as data.
                let compiled = self.makes[id].from != From::Macro && call.function.starts_with("cc_") && matches!(key, Some("srcs" | "hdrs" | "textual_hdrs"));
                if !compiled {
                    t.data.extend(t.files.difference(&before).cloned());
                    t.data.extend(full.strings.iter().map(|s| join(&dir, s.trim_start_matches(':'))).filter(|f| t.files.contains(f)));
                }
                if matches!(key, Some("srcs" | "src" | "main" | "test_file" | "test_files" | "test_src" | "test_srcs")) {
                    t.sources.extend(t.files.difference(&before).cloned());
                    // Named twice, as `srcs` and `main` are.
                    t.sources.extend(full.strings.iter().map(|s| join(&dir, s.trim_start_matches(':'))).filter(|f| t.files.contains(f)));
                }
            }
            let own = graph.targets[id].name.clone();
            // A macro may take a file by the name of the target.
            if let Some(name) = &own {
                let pkg = &self.packages[&dir];
                t.files.extend(pkg.files.iter().filter(|f| !f.contains('/') && f.rsplit_once('.').is_some_and(|(s, _)| s == name)).map(|f| join(&dir, f)));
            }
            let known = t.files.clone();
            self.macro_files(&call, &file, &dir, &mut t);
            for (label, from) in self.macro_labels(&call.function, &file) {
                self.implicit(&label, &dir, &from, own.as_deref(), &mut t);
            }
            t.data.extend(t.files.difference(&known).cloned());
            // A BUILD file below the package takes the files there away from it.
            let taken: BTreeSet<&str> = t.files.iter().map(|f| self.package_of(f)).filter(|p| *p != dir && under_root(&dir, p)).collect();
            let taken: Vec<String> = taken.into_iter().filter_map(|p| graph.packages.get(p)).cloned().collect();
            t.files.extend(taken);
            t.reads.retain(|r| r.len() < 1000);
            t.deps.remove(&id);
            let g = &mut graph.targets[id];
            (g.files, g.sources, g.data, g.reads, g.deps) = (t.files, t.sources, t.data, t.reads, t.deps);
        }
    }

    /// The package directory a file belongs to.
    fn package_of<'f>(&self, file: &'f str) -> &'f str {
        let mut dir = parent(file);
        while !dir.is_empty() && !self.packages.contains_key(dir) {
            dir = parent(dir);
        }
        dir
    }

    /// Files of the calling package that a macro names itself: `native.glob(["*.h"])`, `"main.cc"`, `name + "_impl.cc"`.
    fn macro_files(&self, call: &Call, file: &str, dir: &str, t: &mut Target) {
        let said = self.mentions(&call.function, file);
        self.globs(&said.globs, dir, t);
        let pkg = &self.packages[dir];
        let words: BTreeSet<&String> = call.args.iter().flat_map(|(_, v)| &v.strings).collect();
        for (s, _) in said.strings.iter().filter(|(s, _)| !s.starts_with(['/', ':', '@', '.'])) {
            if let Some(name) = call.name().filter(|_| s.contains('.')) {
                self.gone(dir, &s.replace('*', name), t);
            }
            if !s.contains('*') {
                t.files.extend(Some(join(dir, s)).filter(|f| self.files.contains(f)));
                continue;
            }
            if !s.contains('.') {
                continue;
            }
            let (before, after) = s.split_once('*').unwrap_or((s, ""));
            let after = after.rsplit('*').next().unwrap_or(after);
            // `.cc` alone after the unknown part: only a file called like one of the words, or like a part of the name.
            let near = |m: &str| words.iter().any(|w| w.as_str() == m || (w.len() > 2 && m.len() > 2 && (m.contains(w.as_str()) || (call.name() == Some(w) && w.contains(m)))));
            let fits = |f: &&String| f.strip_prefix(before).and_then(|f| f.strip_suffix(after)).is_some_and(near);
            t.files.extend(pkg.files.iter().filter(fits).map(|f| join(dir, f)));
        }
    }

    fn globs(&self, globs: &[(Vec<String>, Vec<String>)], dir: &str, t: &mut Target) {
        // The files of packages below count too: a BUILD file that is new there took them away.
        for (include, exclude) in globs {
            let set = |l: &[String]| l.iter().filter_map(|p| glob_regex(p)).collect::<Vec<_>>();
            let deep = include.iter().any(|p| p.contains('/') || p.contains("**"));
            let (taken, left) = (set(include), set(exclude));
            let fits = |f: &str| taken.iter().any(|r| r.is_match(f)) && !left.iter().any(|r| r.is_match(f));
            t.files.extend(self.packages[dir].files.iter().filter(|f| fits(f)).map(|f| join(dir, f)));
            if deep {
                let below = self.packages.range::<String, _>((std::ops::Bound::Excluded(dir.to_string()), std::ops::Bound::Unbounded)).take_while(|(d, _)| d.starts_with(dir));
                for (d, p) in below.filter(|(d, _)| under_root(dir, d)) {
                    if p.files.iter().any(|f| fits(strip_root(dir, &join(d, f)))) {
                        t.files.extend(BUILD_FILES.iter().map(|n| join(d, n)).find(|f| self.files.contains(f)));
                    }
                }
            }
            t.reads.extend(include.iter().map(|p| join(&trimtest_core::glob::escape(dir), &read_glob(p))));
        }
    }

    fn inputs(&self, value: &Value, file: &str, dir: &str, labels: bool, t: &mut Target) {
        for s in value.strings.iter().filter(|s| !s.is_empty() && !s.contains(char::is_whitespace)) {
            self.input(s, dir, labels, t);
        }
        self.globs(&value.globs, dir, t);
        for n in &value.names {
            for (label, from) in self.macro_labels(n, file) {
                self.implicit(&label, dir, &from, None, t);
            }
        }
    }

    /// The package and name a label stands for. `None`: it is no label, or is not in this repository.
    fn label(&self, s: &str, dir: &str) -> Option<(String, String)> {
        let (base, s) = match s.strip_prefix('@') {
            Some(rest) => {
                let rest = rest.trim_start_matches('@');
                let (repo, path) = rest.split_once("//").unwrap_or((rest, ""));
                // `@repo` is `@repo//:repo`.
                let path = if rest.contains("//") { path.to_string() } else { format!(":{repo}") };
                (if repo.is_empty() { self.root } else { self.repositories.get(repo)?.as_str() }, format!("//{path}"))
            }
            None => (self.workspace_of(dir), s.to_string()),
        };
        if let Some(path) = s.strip_prefix("//") {
            let (p, n) = path.split_once(':').unwrap_or((path, path.rsplit('/').next().unwrap_or(path)));
            return Some((below(base, p), n.to_string()));
        }
        s.strip_prefix(':').map(|n| (dir.to_string(), n.to_string()))
    }

    /// The directory that `//` means in a package: a repository inside this one has its own.
    fn workspace_of(&self, dir: &str) -> &str {
        // A repository around this workspace is not the home of what lies in this one.
        self.declared.keys().map(String::as_str).chain([self.root]).filter(|r| under_root(r, dir)).max_by_key(|r| r.len()).unwrap_or(self.root)
    }

    /// The label that `s` is if the undeclared workspace around `dir` is a repository.
    fn as_repository(&self, s: &str, dir: &str) -> Option<String> {
        let path = s.strip_prefix("//")?;
        let base = self.workspace_of(dir);
        let own = self.undeclared.iter().filter(|w| under_root(w, dir) && w.len() > base.len()).max_by_key(|w| w.len())?;
        let (own, path) = (strip_root(base, own), path.strip_prefix(':').map_or_else(|| format!("/{path}"), |n| format!(":{n}")));
        Some(format!("//{own}{path}")).filter(|l| *l != s)
    }

    /// The file a `load` label means, when it is in this repository.
    fn file_of(&self, label: &str, from: &str) -> Option<String> {
        self.file_at(label, from).or_else(|| self.file_at(&self.as_repository(label, parent(from))?, from))
    }

    fn file_at(&self, label: &str, from: &str) -> Option<String> {
        let (p, n) = self.label(label, parent(from)).or_else(|| (!label.contains("//")).then(|| (parent(from).to_string(), label.to_string())))?;
        // `:sub/defs.bzl` and a package above the file both lead to the same path.
        Some(join(&p, &n)).filter(|f| self.files.contains(f))
    }

    /// `labels`: a bare word is a file or a target here too, and no option.
    fn input(&self, s: &str, dir: &str, labels: bool, t: &mut Target) {
        self.input_at(s, dir, labels, t);
        if let Some(s) = self.as_repository(s, dir) {
            self.input_at(&s, dir, labels, t);
        }
    }

    fn input_at(&self, s: &str, dir: &str, labels: bool, t: &mut Target) {
        let Some((package, name)) = self.label(s, dir).or_else(|| (labels && !s.starts_with('@')).then(|| (dir.to_string(), s.to_string()))) else {
            if !s.starts_with('@') {
                self.find(dir, s, t);
            }
            return;
        };
        if labels && !name.contains('*') {
            self.gone(&package, &name, t);
        } else if labels && name.contains('.') && name.contains(char::is_alphabetic) && !package.contains('*') {
            t.reads.insert(join(&trimtest_core::glob::escape(&package), &read_glob(&name)));
        }
        if self.find(&package, &name, t) || name.starts_with("__") {
            return;
        }
        let Some(pkg) = self.packages.get(&package) else {
            // A repository with a BUILD file from elsewhere: what the target holds is not known.
            if let Some(dir) = self.unread.iter().find(|d| under_root(d, &package)) {
                t.files.extend(self.files.iter().filter(|f| under_root(dir, f)).cloned());
            }
            // `//a/b:c.txt` where `a/b` has no BUILD file any more, or never had.
            return;
        };
        if name.contains('*') {
            return;
        }
        self.without_target(&package, t);
        if self.made_or_near(pkg, &name, t) {
            return;
        }
        t.deps.extend(&pkg.unnamed);
        t.deps.extend(pkg.all.iter().filter(|id| self.makes[**id].from == From::Elsewhere));
    }

    /// The BUILD file of `package` had a target that is asked for, or still makes it in a way that can't be seen. Whoever uses it
    /// has to run when that file changes.
    fn without_target(&self, package: &str, t: &mut Target) {
        t.files.extend(BUILD_FILES.iter().map(|n| join(package, n)).find(|f| self.files.contains(f)));
    }

    /// A file that is named but is not there, or would be found if it were.
    fn gone(&self, package: &str, name: &str, t: &mut Target) {
        if name.contains('.') && !self.files.contains(&join(package, name)) && self.packages.get(package).is_some_and(|p| !p.named.contains_key(name)) {
            t.reads.insert(trimtest_core::glob::escape(&join(package, name)));
        }
    }

    /// Add what probably makes the target `name`, which no rule is called.
    fn made_or_near(&self, pkg: &Package, name: &str, t: &mut Target) -> bool {
        let made = self.made_by(pkg, name);
        if !made.is_empty() {
            t.deps.extend(made);
            return true;
        }
        // What makes it cannot be seen from here: a name put together from parameters, or a macro from another repository.
        // Most add to the name of the target: `foo_cc_grpc`, `foo.jar`, `libfoo.so`.
        let bare = name.strip_prefix("lib").and_then(|n| n.split_once('.')).map(|(n, _)| n);
        let begins = |n: &str, id: usize| bare == Some(n) || name.strip_prefix(n).is_some_and(|rest| self.makes[id].from != From::Rule || rest.contains('.'));
        let near = pkg.named.iter().filter(|(n, ids)| ids.iter().any(|id| begins(n, *id))).max_by_key(|(n, _)| n.len());
        if let Some((_, ids)) = near {
            t.deps.extend(&pkg.unnamed);
            t.deps.extend(ids);
        }
        near.is_some()
    }

    /// The calls whose macro writes a name like this one (`"%s_op_lib" % n`) and that are given the rest of it.
    fn made_by(&self, pkg: &Package, name: &str) -> Vec<usize> {
        let fits = |id: &&usize| {
            let Made { patterns, words, .. } = &self.makes[**id];
            patterns.iter().any(|p| {
                let (before, after) = p.split_once('*').unwrap_or((p, ""));
                // With more than one unknown part, what stands before the first and after the last still has to fit.
                let after = after.rsplit('*').next().unwrap_or(after);
                let middle = name.strip_prefix(before).and_then(|n| n.strip_suffix(after));
                middle.is_some_and(|m| if p.matches('*').count() == 1 { words.contains(m) } else { words.iter().any(|w| w.len() > 2 && m.contains(w.as_str())) })
            })
        };
        pkg.all.iter().filter(fits).copied().collect()
    }

    /// Add the target or file called `name`. False when there is none.
    fn find(&self, package: &str, name: &str, t: &mut Target) -> bool {
        // `"//p/%s:lib" % n`
        if package.contains('*') {
            let Some(r) = computed_regex(package).filter(|_| !name.contains('*') || !package.trim_matches(['*', '/']).is_empty()) else { return false };
            let fits: Vec<&String> = self.packages.keys().filter(|p| r.is_match(p)).collect();
            return fits.into_iter().filter(|p| self.find(p, name, t)).count() > 0;
        }
        let Some(pkg) = self.packages.get(package) else { return false };
        let mut found = false;
        if name.contains('*') {
            let Some(r) = computed_regex(name) else { return false };
            for ids in pkg.named.iter().filter(|(n, _)| r.is_match(n)).map(|(_, ids)| ids) {
                t.deps.extend(ids);
                found = true;
            }
            for f in pkg.files.iter().filter(|f| r.is_match(f)) {
                t.files.insert(join(package, f));
                found = true;
            }
            return found;
        }
        if let Some(ids) = pkg.named.get(name) {
            t.deps.extend(ids);
            found = true;
        }
        for (_, id) in pkg.patterns.iter().filter(|(r, _)| r.is_match(name)) {
            t.deps.insert(*id);
            found = true;
        }
        let file = join(package, name);
        if self.files.contains(&file) {
            t.files.insert(file);
            found = true;
        } else if !found && !name.is_empty() {
            // A directory stands for all files in it.
            let inside = format!("{}/", file.trim_end_matches('/'));
            let files = self.files.range::<String, _>(&inside..).take_while(|f| f.starts_with(&inside)).filter(|f| self.package_of(f) == package);
            let before = t.files.len();
            t.files.extend(files.cloned());
            found = t.files.len() > before;
            if found {
                // A target may have had the name of the directory.
                self.without_target(package, t);
                t.reads.insert(format!("{}**", trimtest_core::glob::escape(&inside)));
            }
        }
        found
    }

    /// A label written in a macro. Most are options that lead nowhere, so one that cannot be found is left out.
    fn implicit(&self, s: &str, dir: &str, from: &str, name: Option<&str>, t: &mut Target) {
        self.implicit_at(s, dir, from, name, t);
        if let Some(s) = self.as_repository(s, from) {
            self.implicit_at(&s, dir, from, name, t);
        }
    }

    fn implicit_at(&self, s: &str, dir: &str, from: &str, name: Option<&str>, t: &mut Target) {
        let Some((p, n)) = self.label(s, from) else { return };
        if n.contains('*') || p.contains('*') {
            // `":%s_base" % name`, which another rule of the package may be.
            if let Some(name) = name {
                let (p, n) = (p.replace('*', name), n.replace('*', name));
                let package = if s.starts_with(':') { dir } else { &p };
                if !self.find(package, &n, t) {
                    self.without_target(package, t);
                }
            } else {
                // What a function returns.
                self.find(&p, &n, t);
            }
            return;
        }
        if self.find(&p, &n, t) || (s.starts_with(':') && self.find(dir, &n, t)) {
            return;
        }
        let package = if s.starts_with(':') { dir } else { &p };
        if let Some(pkg) = self.packages.get(package) {
            self.without_target(package, t);
            self.made_or_near(pkg, &n, t);
        }
    }

    /// The labels that the function or variable `name`, as `file` knows it, leads to, each with the package it is written in.
    fn macro_labels(&self, name: &str, file: &str) -> BTreeSet<(String, String)> {
        self.mentions(name, file).strings.iter().filter(|(s, _)| (s.starts_with("//") || s.starts_with(':') || s.starts_with('@')) && s.len() > 2).cloned().collect()
    }

    /// Every string that `name`, as `file` knows it, may use, with the package it is written in.
    fn mentions(&self, name: &str, file: &str) -> std::rc::Rc<Mentions> {
        let Some((theirs, label)) = self.parsed.get(file).and_then(|f| f.loads.get(name)) else { return Default::default() };
        let Some(bzl) = self.file_of(label, file) else { return Default::default() };
        let key = (bzl, theirs.clone());
        if let Some(known) = self.macros.borrow().get(&key) {
            return known.clone();
        }
        let mut out = Mentions::default();
        let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
        let mut todo = vec![key.clone()];
        while let Some((bzl, symbol)) = todo.pop() {
            if !seen.insert((bzl.clone(), symbol.clone())) {
                continue;
            }
            let Some(f) = self.parsed.get(&bzl) else { continue };
            if let Some(v) = f.defined.get(&symbol) {
                out.globs.extend(v.globs.iter().cloned());
                out.strings.extend(v.strings.iter().filter(|s| !s.is_empty() && !s.contains(char::is_whitespace)).map(|s| (s.clone(), parent(&bzl).to_string())));
                todo.extend(v.names.iter().map(|n| (bzl.clone(), n.clone())));
            }
            if let Some((theirs, label)) = f.loads.get(&symbol) {
                todo.extend(self.file_of(label, &bzl).map(|b| (b, theirs.clone())));
            }
        }
        let out = std::rc::Rc::new(out);
        self.macros.borrow_mut().insert(key, out.clone());
        out
    }
}

/// `value` with the variables of `file` it mentions.
fn expand(parsed: &BTreeMap<String, File>, value: &Value, file: &str) -> Value {
    let mut out = value.clone();
    let Some(file) = parsed.get(file) else { return out };
    let (mut seen, mut todo) = (BTreeSet::new(), vec![value]);
    while let Some(v) = todo.pop() {
        for more in v.names.iter().filter(|n| seen.insert(*n)).filter_map(|n| file.defined.get(n)) {
            out.add(more);
            todo.push(more);
        }
    }
    out
}

/// A pattern of Bazel as a glob of trimtest: only `*` is special there.
fn read_glob(pattern: &str) -> String {
    pattern.split('*').map(trimtest_core::glob::escape).collect::<Vec<_>>().join("*")
}
