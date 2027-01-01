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
    /// Files it is made of.
    pub files: BTreeSet<String>,
    /// Files among them that its `srcs` or `main` name.
    pub sources: BTreeSet<String>,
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
    /// How each target is made.
    makes: Vec<Made>,
    macros: std::cell::RefCell<BTreeMap<Place, BTreeSet<Place>>>,
}

/// Does a rule or macro of this name make tests?
fn is_test_rule(function: &str) -> bool {
    let words: Vec<&str> = function.split('_').collect();
    let test = words.iter().any(|w| matches!(*w, "test" | "tests"));
    let other = words.iter().any(|w| matches!(*w, "suite" | "library" | "group" | "data" | "srcs" | "util" | "utils" | "binary" | "filegroup"));
    let ends = matches!(words.last(), Some(&"test" | &"tests"));
    test && (ends || !other) && function != "build_test"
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
        let ignored: Vec<String> = text(&join(root, ".bazelignore")).lines().map(|l| l.trim().trim_end_matches('/')).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| join(root, l)).collect();
        let inside: BTreeSet<String> = files.iter().filter(|f| under_root(root, f) && !ignored.iter().any(|i| under_root(i, f))).cloned().collect();
        let base = |f: &str| f.rsplit('/').next().unwrap_or(f).to_string();

        let mut build: BTreeMap<String, String> = BTreeMap::new();
        for name in BUILD_FILES.iter().rev() {
            build.extend(inside.iter().filter(|f| base(f) == *name).map(|f| (parent(f).to_string(), f.clone())));
        }
        let mut parsed: BTreeMap<String, File> = BTreeMap::new();
        for f in inside.iter().filter(|f| f.ends_with(".bzl") || WORKSPACE_FILES.contains(&base(f).as_str())).chain(build.values()) {
            parsed.insert(f.clone(), starlark::read(&text(f)));
        }

        let mut repositories = BTreeMap::new();
        for f in inside.iter().filter(|f| WORKSPACE_FILES.contains(&base(f).as_str()) && parent(f) != root) {
            repositories.entry(base(parent(f))).or_insert_with(|| parent(f).to_string());
        }
        for (file, call) in parsed.iter().flat_map(|(f, p)| p.calls.iter().map(move |c| (f, c))) {
            let literal = |k: &str| call.arg(k).and_then(|v| v.strings.first()).filter(|s| !s.contains('*')).cloned();
            match call.function.as_str() {
                "workspace" | "module" if parent(file) == root => drop(call.name().map(|n| repositories.insert(n.to_string(), root.to_string()))),
                "local_repository" | "local_path_override" => {
                    if let (Some(n), Some(p)) = (literal("name").or_else(|| literal("module_name")), literal("path").and_then(|p| normalize(&join(root, &p)))) {
                        repositories.insert(n, p);
                    }
                }
                _ => {}
            }
        }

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
        let mut reader = Reader { root, files: &inside, parsed, packages, repositories, makes: Vec::new(), macros: Default::default() };
        let mut graph = Graph { packages: build, ..Graph::default() };
        reader.targets(&mut graph);
        for (file, p) in &reader.parsed {
            let loaded = p.loaded.iter().filter_map(|l| reader.file_of(l, file)).collect();
            graph.loads.insert(file.clone(), loaded);
        }
        let mut todo: Vec<String> = WORKSPACE_FILES.iter().map(|n| join(root, n)).filter(|f| inside.contains(f)).collect();
        while let Some(f) = todo.pop() {
            if graph.workspace.insert(f.clone()) {
                todo.extend(graph.loads.get(&f).into_iter().flatten().cloned());
            }
        }
        graph
    }
}

impl Reader<'_> {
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
                for out in ["out", "outs", "hdrs_out", "output"].iter().filter_map(|k| call.arg(k)).flat_map(|v| &v.strings) {
                    pkg.named.entry(out.trim_start_matches(':').to_string()).or_default().push(id);
                }
                pkg.all.push(id);
                let manual = call.arg("tags").is_some_and(|t| t.strings.contains("manual"));
                graph.targets.push(Target { package: dir.clone(), name, test: is_test_rule(&call.function) && !manual, ..Target::default() });
                made.push((id, file.clone(), call.clone()));
            }
        }
        for (_, file, call) in &made {
            let patterns: BTreeSet<String> =
                self.mentions(&call.function, file).into_iter().map(|(s, _)| s).filter(|s| s.contains('*') && !s.trim_matches('*').is_empty() && !s.contains([' ', '/', ':'])).collect();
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
                let mut full = Value::default();
                self.expand(value, &file, &mut full, &mut BTreeSet::new());
                let before = t.files.clone();
                // The words of a list of names are no labels, although a target may be called the same.
                if key.is_some_and(|k| k.contains("name")) {
                    full.strings.retain(|s| s.starts_with([':', '/', '@']) || self.files.contains(&join(&dir, s)));
                    full.strings.retain(|s| !self.packages[&dir].named.contains_key(s));
                }
                self.inputs(&full, &file, &dir, &mut t);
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
            for (label, from) in self.macro_labels(&call.function, &file) {
                self.implicit(&label, &dir, &from, &mut t);
            }
            t.deps.remove(&id);
            let g = &mut graph.targets[id];
            (g.files, g.sources, g.deps) = (t.files, t.sources, t.deps);
        }
    }

    /// `value` with the variables of `file` it mentions.
    fn expand(&self, value: &Value, file: &str, out: &mut Value, seen: &mut BTreeSet<String>) {
        out.add(value);
        for n in value.names.iter().filter(|n| !n.is_empty()) {
            if let Some(v) = self.parsed.get(file).and_then(|f| f.defined.get(n)) {
                if seen.insert(n.clone()) {
                    self.expand(v, file, out, seen);
                }
            }
        }
    }

    fn inputs(&self, value: &Value, file: &str, dir: &str, t: &mut Target) {
        for s in value.strings.iter().filter(|s| !s.is_empty() && !s.contains(char::is_whitespace)) {
            self.input(s, dir, t);
        }
        let pkg = &self.packages[dir];
        for (include, exclude) in &value.globs {
            let set = |l: &[String]| l.iter().filter_map(|p| glob_regex(p)).collect::<Vec<_>>();
            let (include, exclude) = (set(include), set(exclude));
            t.files.extend(pkg.files.iter().filter(|f| include.iter().any(|r| r.is_match(f)) && !exclude.iter().any(|r| r.is_match(f))).map(|f| join(dir, f)));
        }
        for n in &value.names {
            for (label, from) in self.macro_labels(n, file) {
                self.implicit(&label, dir, &from, t);
            }
        }
    }

    /// The package and name a label stands for. `None`: it is no label, or is not in this repository.
    fn label(&self, s: &str, dir: &str) -> Option<(String, String)> {
        let (base, s) = match s.strip_prefix('@') {
            Some(rest) => {
                let (repo, path) = rest.trim_start_matches('@').split_once("//")?;
                (if repo.is_empty() { self.root } else { self.repositories.get(repo)?.as_str() }, format!("//{path}"))
            }
            None => (self.workspace_of(dir), s.to_string()),
        };
        if let Some(path) = s.strip_prefix("//") {
            let (p, n) = path.split_once(':').unwrap_or((path, path.rsplit('/').next().unwrap_or(path)));
            return Some((join(base, p), n.to_string()));
        }
        s.strip_prefix(':').map(|n| (dir.to_string(), n.to_string()))
    }

    /// The directory that `//` means in a package: a repository inside this one has its own.
    fn workspace_of(&self, dir: &str) -> &str {
        self.repositories.values().filter(|r| under_root(r, dir)).max_by_key(|r| r.len()).map_or(self.root, String::as_str)
    }

    /// The file a `load` label means, when it is in this repository.
    fn file_of(&self, label: &str, from: &str) -> Option<String> {
        let (p, n) = self.label(label, parent(from)).or_else(|| (!label.contains("//")).then(|| (parent(from).to_string(), label.to_string())))?;
        // `:sub/defs.bzl` and a package above the file both lead to the same path.
        Some(join(&p, &n)).filter(|f| self.files.contains(f))
    }

    fn input(&self, s: &str, dir: &str, t: &mut Target) {
        let Some((package, name)) = self.label(s, dir) else {
            // A bare word may be a file or a target here, or only an option.
            if !s.starts_with('@') {
                self.find(dir, s, t);
            }
            return;
        };
        if self.find(&package, &name, t) || name.starts_with("__") {
            return;
        }
        let Some(pkg) = self.packages.get(&package) else {
            // `//a/b:c.txt` where `a/b` has no BUILD file any more, or never had.
            return;
        };
        let made = self.made_by(pkg, &name);
        if !made.is_empty() {
            t.deps.extend(made);
            return;
        }
        t.deps.extend(&pkg.unnamed);
        // What makes it cannot be seen from here: a name put together from parameters, or a macro from another repository.
        // Most add to the name of the target: `foo_cc_grpc`, `foo.jar`, `libfoo.so`.
        let bare = name.strip_prefix("lib").and_then(|n| n.split_once('.')).map(|(n, _)| n);
        let begins = |n: &str, id: usize| bare == Some(n) || name.strip_prefix(n).is_some_and(|rest| self.makes[id].from != From::Rule || rest.contains('.'));
        let near = pkg.named.iter().filter(|(n, ids)| ids.iter().any(|id| begins(n, *id))).max_by_key(|(n, _)| n.len());
        match near {
            Some((_, ids)) => t.deps.extend(ids),
            None => t.deps.extend(pkg.all.iter().filter(|id| self.makes[**id].from == From::Elsewhere)),
        }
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
        let Some(pkg) = self.packages.get(package) else { return false };
        let mut found = false;
        if name.contains('*') {
            let Some(r) = glob_regex(name) else { return false };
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
        }
        found
    }

    /// A label written in a macro. Most are options that lead nowhere, so one that cannot be found is left out.
    fn implicit(&self, s: &str, dir: &str, from: &str, t: &mut Target) {
        if let Some((p, n)) = self.label(s, from) {
            if !n.contains('*') && !self.find(&p, &n, t) && s.starts_with(':') {
                self.find(dir, &n, t);
            }
        }
    }

    /// The labels that the function or variable `name`, as `file` knows it, leads to, each with the package it is written in.
    fn macro_labels(&self, name: &str, file: &str) -> BTreeSet<(String, String)> {
        self.mentions(name, file).into_iter().filter(|(s, _)| (s.starts_with("//") || s.starts_with(':') || s.starts_with('@')) && s.len() > 2).collect()
    }

    /// Every string that `name`, as `file` knows it, may use, with the package it is written in.
    fn mentions(&self, name: &str, file: &str) -> BTreeSet<(String, String)> {
        let Some((theirs, label)) = self.parsed.get(file).and_then(|f| f.loads.get(name)) else { return BTreeSet::new() };
        let Some(bzl) = self.file_of(label, file) else { return BTreeSet::new() };
        let key = (bzl, theirs.clone());
        if let Some(known) = self.macros.borrow().get(&key) {
            return known.clone();
        }
        let mut out = BTreeSet::new();
        let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
        let mut todo = vec![key.clone()];
        while let Some((bzl, symbol)) = todo.pop() {
            if !seen.insert((bzl.clone(), symbol.clone())) {
                continue;
            }
            let Some(f) = self.parsed.get(&bzl) else { continue };
            if let Some(v) = f.defined.get(&symbol) {
                out.extend(v.strings.iter().filter(|s| !s.is_empty() && !s.contains(char::is_whitespace)).map(|s| (s.clone(), parent(&bzl).to_string())));
                todo.extend(v.names.iter().map(|n| (bzl.clone(), n.clone())));
            }
            if let Some((theirs, label)) = f.loads.get(&symbol) {
                todo.extend(self.file_of(label, &bzl).map(|b| (b, theirs.clone())));
            }
        }
        self.macros.borrow_mut().insert(key, out.clone());
        out
    }
}
