//! Which files Vitest and Playwright treat as tests, read from their configs.
//!
//! Anything that cannot be read without running the config widens the answer (the default naming
//! rule stays in play, or the whole project runs); it never narrows it.
use crate::jsconfig::{anchored_literal, re_entry, regex_literal, UNREADABLE};
use crate::util::{ext, file_name};
use std::path::Path;
use trimtest_core::adapter::{join, normalize, parent};
use trimtest_graph::{js_config, js_config_with, js_test_includes, merge_config, Lang, Lit};

const CONFIG_EXTS: &[&str] = &["ts", "js", "mts", "mjs", "cts", "cjs"];

fn read_config(root: &Path, dir: &str, name: &str) -> Lit {
    let text = std::fs::read_to_string(root.join(join(dir, name))).unwrap_or_default();
    Lang::from_path(name).map(|l| js_config(l, &text)).unwrap_or(Lit::Opaque)
}

fn script(rel: &str) -> bool {
    matches!(ext(rel), "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts")
}

/// The default `include` / `testMatch` of both runners: `*.test.*` and `*.spec.*` scripts.
fn default_name(rel: &str) -> bool {
    let n = file_name(rel);
    script(rel) && (n.contains(".test.") || n.contains(".spec."))
}

/// Our glob engine has no extglobs (`?(c|m)`): such a pattern is unreadable rather than silently empty.
pub(crate) fn usable_glob(g: &str) -> bool {
    !["?(", "+(", "@(", "!(", "*("].iter().any(|x| g.contains(x)) && trimtest_core::glob::validate(g).is_ok()
}

/// Vitest's own default `include` uses `?(a|b)` (zero or one of these): spell out each choice, as our glob
/// engine has no extglobs.
fn expand_optional(g: &str) -> Vec<String> {
    let Some((head, rest)) = g.split_once("?(") else { return vec![g.to_string()] };
    let Some((choices, tail)) = rest.split_once(')').filter(|(c, _)| !c.contains('(')) else { return vec![g.to_string()] };
    std::iter::once("").chain(choices.split('|')).flat_map(|c| expand_optional(&format!("{head}{c}{tail}"))).collect()
}

// ---- Vitest ---------------------------------------------------------------------------------------

/// The config names Vitest looks for in a project directory, in its order.
const PROJECT_CONFIGS: &[&str] = &["vitest.config", "vite.config"];
const PROJECT_CONFIG_EXTS: &[&str] = &["ts", "mts", "cts", "js", "mjs", "cjs"];

#[derive(Clone, Debug, Default)]
pub struct VitestProject {
    /// Repo-relative directory the default naming rule applies below.
    pub dir: String,
    /// Repo-relative include globs; `None` = Vitest's default naming rule.
    pub include: Option<Vec<String>>,
    pub exclude: Vec<String>,
    /// Repo-relative globs of the files Vitest type-checks as tests.
    pub typecheck: Vec<String>,
    pub typecheck_exclude: Vec<String>,
    /// Does the type check certainly run for those files, over the whole program, and fail on an error in any file?
    pub checks_whole: bool,
}

#[derive(Clone, Debug, Default)]
pub struct VitestRules {
    pub projects: Vec<VitestProject>,
    /// The config file that could not be read, if so: any change then runs the whole suite.
    pub unreadable: Option<String>,
    /// Every config file that was read, repo-relative: the project's own and those it refers to or imports.
    pub files: Vec<String>,
    /// What the files besides the project's own config add to every test: setup files (repo-relative), setup modules
    /// (as import specifiers) and aliases.
    pub setup_files: Vec<String>,
    pub setup_imports: Vec<String>,
    pub aliases: Vec<(String, Vec<String>)>,
}

impl VitestRules {
    pub fn matches(&self, rel: &str) -> bool {
        let hit = |g: &String| trimtest_core::glob::matches(g, rel);
        let out = |globs: &[String]| globs.iter().any(|g| trimtest_core::glob::matches_segments(g, rel));
        script(rel)
            && self.projects.iter().any(|p| {
                let included = match &p.include {
                    Some(inc) => inc.iter().any(hit),
                    None => trimtest_core::adapter::under_root(&p.dir, rel) && default_name(rel),
                };
                (included && !out(&p.exclude)) || (p.typecheck.iter().any(hit) && !out(&p.typecheck_exclude))
            })
    }

    /// The type checks that running `rel` starts, one per project. `None` unless there is one and each covers its whole
    /// program.
    pub fn type_checks(&self, rel: &str) -> Option<Vec<String>> {
        let checks = |p: &VitestProject| p.typecheck.iter().any(|g| trimtest_core::glob::matches(g, rel)) && !p.typecheck_exclude.iter().any(|g| trimtest_core::glob::matches_segments(g, rel));
        let mut names = Vec::new();
        for (i, p) in self.projects.iter().enumerate().filter(|(_, p)| checks(p)) {
            if !p.checks_whole || self.unreadable.is_some() {
                return None;
            }
            let dir = if p.dir.is_empty() { "." } else { &p.dir };
            // Two projects of one directory may use different tsconfigs.
            let twin = self.projects.iter().enumerate().any(|(j, q)| j != i && q.dir == p.dir && !q.typecheck.is_empty());
            names.push(if twin { format!("{dir} (project {})", i + 1) } else { dir.to_string() });
        }
        (!names.is_empty()).then_some(names)
    }

    /// Does any config file that was read contain `needle`?
    pub fn mentions(&self, root: &Path, needle: &str) -> bool {
        self.files.iter().any(|f| std::fs::read_to_string(root.join(f)).map_or(true, |t| t.contains(needle)))
    }
}

/// A list setting's items; a single value is a list of one.
fn items(v: &Lit) -> Vec<&Lit> {
    match v {
        Lit::Array(a) => a.iter().collect(),
        one => vec![one],
    }
}

fn is_glob(s: &str) -> bool {
    s.contains(['*', '?', '[', ']', '{', '}', '(', ')', '!'])
}

/// Rules from `vitest.workspace.*`, `vitest.config.*` or else `vite.config.*`; `None` without such a file.
pub fn vitest_rules(root: &Path, dir: &str, names: &[String]) -> Option<VitestRules> {
    let find = |stem: &str| CONFIG_EXTS.iter().map(|e| format!("{stem}.{e}")).find(|n| names.contains(n));
    let workspace = find("vitest.workspace");
    let name = workspace.clone().or_else(|| find("vitest.config")).or_else(|| find("vite.config"))?;
    let config = join(dir, &name);
    let (projects, mut rules) = read_vitest(root, dir, &config, workspace.is_some(), false);
    match projects {
        Some(projects) => rules.projects = projects,
        None => {
            let everywhere = VitestProject { dir: dir.to_string(), ..Default::default() };
            rules.projects = vec![everywhere, VitestProject { include: Some(literal_includes(root, dir, &name)), ..Default::default() }];
            rules.unreadable = Some(config);
        }
    }
    Some(rules)
}

/// Rules from `config`, which Vitest is given by name when it starts in `dir`. `None` when it cannot be read.
pub fn named_vitest_rules(root: &Path, dir: &str, config: &str) -> Option<VitestRules> {
    let (projects, mut rules) = read_vitest(root, dir, config, false, true);
    rules.projects = projects?;
    Some(rules)
}

/// What a config file says. `alone`: no other reader sees its setup files and aliases.
fn read_vitest(root: &Path, dir: &str, config: &str, workspace: bool, alone: bool) -> (Option<Vec<VitestProject>>, VitestRules) {
    let mut reader = VitestReader { root, dir, read: Default::default(), rules: Default::default(), followed: alone, complete: true };
    let value = reader.read_file(config);
    let projects = reader.projects(&value, workspace);
    // Settings of other files that decide what a test loads are new ground for the other readers, which only see the
    // project's own config: when one of them cannot be read, neither can the whole.
    reader.followed |= reader.read.files.borrow().len() > 1 || reader.read.merged.get();
    let projects = projects.filter(|_| reader.complete || !reader.followed);
    let mut rules = if reader.followed { reader.rules } else { VitestRules::default() };
    rules.files = reader.read.files.into_inner().into_iter().collect();
    (projects, rules)
}

/// `shared` for `vite.shared.config.ts`, `integration` for `vitest.config.integration.ts`.
pub fn vitest_label(config: &str) -> String {
    let words: Vec<&str> = file_name(config).split('.').filter(|w| !matches!(*w, "vite" | "vitest" | "config")).collect();
    // The last one is the extension.
    words[..words.len().saturating_sub(1)].join(".")
}

/// The config files read so far.
#[derive(Default)]
struct Files {
    files: std::cell::RefCell<std::collections::BTreeSet<String>>,
    /// The files being read, outermost first: an import of one of them is a cycle.
    open: std::cell::RefCell<Vec<String>>,
    /// Was a `mergeConfig` seen?
    merged: std::cell::Cell<bool>,
}

impl Files {
    /// The exported value of a config file, with the configs it imports.
    fn value(&self, root: &Path, rel: &str) -> Lit {
        let Ok(text) = std::fs::read_to_string(root.join(rel)) else { return Lit::Opaque };
        self.files.borrow_mut().insert(rel.to_string());
        if self.open.borrow().iter().any(|f| f == rel) {
            return Lit::Opaque;
        }
        self.merged.set(self.merged.get() || text.contains("mergeConfig"));
        self.open.borrow_mut().push(rel.to_string());
        let import = |spec: &str| imported_file(root, rel, spec).map_or(Lit::Opaque, |f| self.value(root, &f));
        let value = Lang::from_path(rel).map_or(Lit::Opaque, |l| js_config_with(l, &text, parent(rel), &import));
        self.open.borrow_mut().pop();
        value
    }
}

/// The one file a relative import names. TypeScript sources are imported under the name they compile to, and which of
/// two candidates wins depends on the bundler: then there is no answer.
fn imported_file(root: &Path, from: &str, spec: &str) -> Option<String> {
    let p = normalize(&join(parent(from), spec))?;
    let mut candidates = vec![p.clone()];
    for (js, ts) in [(".js", ".ts"), (".mjs", ".mts"), (".cjs", ".cts")] {
        candidates.extend(p.strip_suffix(js).map(|stem| format!("{stem}{ts}")));
    }
    if !CONFIG_EXTS.contains(&ext(&p)) {
        candidates.extend(CONFIG_EXTS.iter().map(|e| format!("{p}.{e}")));
    }
    candidates.retain(|c| root.join(c).is_file());
    (candidates.len() == 1).then(|| candidates.remove(0))
}

/// Reads one Vitest config with everything it refers to. A method returns `None` when a part that decides discovery
/// needs evaluation.
struct VitestReader<'a> {
    root: &'a Path,
    /// The directory of the config, where Vitest is started.
    dir: &'a str,
    read: Files,
    /// Setup files and aliases found on the way.
    rules: VitestRules,
    /// Did a setting come from anywhere but a literal in the config itself?
    followed: bool,
    /// False once a setting besides the includes could not be read.
    complete: bool,
}

/// The `test` object of a config whose properties can all be seen.
fn test_of(value: &Lit) -> Option<Lit> {
    if !matches!(value, Lit::Object(_)) || value.has_spread() {
        return None;
    }
    match value.get("test") {
        None => Some(Lit::Object(vec![])),
        Some(t) if matches!(t, Lit::Object(_)) && !t.has_spread() => Some(t.clone()),
        Some(_) => None,
    }
}

impl VitestReader<'_> {
    fn read_file(&self, rel: &str) -> Lit {
        self.read.value(self.root, rel)
    }

    /// A path setting as a repo-relative path; a plain string is relative to `base`.
    fn path(&self, v: &Lit, base: &str) -> Option<String> {
        match v {
            Lit::Here(p) => normalize(p),
            Lit::Str(s) if !s.starts_with('/') => normalize(&join(base, s)),
            _ => None,
        }
    }

    /// A glob setting as a repo-relative glob inside the project.
    fn glob(&self, v: &Lit, base: &str) -> Option<Vec<String>> {
        // A directory called `(app)` or `[id]` would be read as part of the pattern.
        if is_glob(base) {
            return None;
        }
        let g = match v {
            Lit::Here(p) => p.clone(),
            Lit::Str(s) if !s.starts_with('/') => join(base, s),
            _ => return None,
        };
        let one = |g: String| {
            // `a/*/../b`: `..` after a wildcard does not name one directory.
            let wild = g.split('/').skip_while(|p| !is_glob(p)).any(|p| p == "..");
            let n = normalize(&g).filter(|_| !wild && !g.contains('\\') && usable_glob(&g))?;
            trimtest_core::adapter::under_root(self.dir, &n).then_some(n)
        };
        expand_optional(&g).into_iter().map(one).collect()
    }

    /// An `include` list. `!pattern` entries only leave files out, so they are not needed.
    fn includes(&self, v: &Lit, base: &str) -> Option<Vec<String>> {
        let globs: Option<Vec<Vec<String>>> = items(v).into_iter().filter(|g| !matches!(g, Lit::Str(s) if s.starts_with('!'))).map(|g| self.glob(g, base)).collect();
        Some(globs?.concat())
    }

    /// An `exclude` list. What cannot be read only means fewer files are excluded.
    fn excludes(&self, v: Option<&Lit>, base: &str) -> Vec<String> {
        v.map(items).unwrap_or_default().into_iter().filter_map(|g| self.glob(g, base)).flatten().collect()
    }

    /// The root directory of the config Vitest starts with.
    fn main_root(&self, value: &Lit) -> Option<String> {
        match value.get("test").and_then(|t| t.get("root")).or_else(|| value.get("root")) {
            None => Some(self.dir.to_string()),
            Some(r) => self.path(r, self.dir),
        }
    }

    /// The project a config describes, run in `at`.
    fn project(&mut self, value: &Lit, at: &str) -> Option<VitestProject> {
        let test = test_of(value)?;
        let base = match test.get("dir") {
            None => at.to_string(),
            // A relative `dir` follows the directory Vitest is started in, not the project's root.
            Some(Lit::Str(_)) if at != self.dir => return None,
            Some(d) => self.path(d, at)?,
        };
        if !trimtest_core::adapter::under_root(self.dir, &base) {
            return None;
        }
        let include = match test.get("include") {
            None => None,
            Some(v) => Some(self.includes(v, &base)?),
        };
        let mut p = VitestProject { dir: base.clone(), include, exclude: self.excludes(test.get("exclude"), &base), ..Default::default() };
        if let Some(check) = test.get("typecheck") {
            self.complete &= matches!(check, Lit::Object(_)) && !check.has_spread();
            // Off unless enabled; a value that needs evaluation may be on.
            if check.get("enabled").is_some_and(|e| *e != Lit::Bool(false)) {
                p.typecheck = match check.get("include") {
                    Some(v) => self.includes(v, &base)?,
                    None => ["test", "spec"].iter().map(|k| join(&base, &format!("**/*.{k}-d.*"))).collect(),
                };
                p.typecheck_exclude = self.excludes(check.get("exclude"), &base);
                // Vitest runs the checker on the tsconfig once, whichever tests it is given, and reports what it finds in
                // the other files as source errors. An `exclude` that was not read could leave a test out of the check.
                p.checks_whole = check.get("enabled") == Some(&Lit::Bool(true))
                    && check.get("ignoreSourceErrors").is_none_or(|v| *v == Lit::Bool(false))
                    && check.get("checker").is_none_or(|v| matches!(v, Lit::Str(s) if s == "tsc" || s == "vue-tsc"))
                    && check.get("exclude").is_none_or(|v| items(v).into_iter().all(|g| self.glob(g, &base).is_some()));
            }
        }
        let loads = self.loads(value, &test, at);
        self.complete &= loads.is_some();
        Some(p)
    }

    /// Collect what a project's tests load besides their own imports. `None` when that cannot be read.
    fn loads(&mut self, value: &Lit, test: &Lit, at: &str) -> Option<()> {
        // Source files that hold tests of their own are not found by name.
        if test.get("includeSource").is_some_and(|v| *v != Lit::Array(vec![])) {
            return None;
        }
        // A browser instance may have its own `include`.
        if let Some(browser) = test.get("browser") {
            if !matches!(browser, Lit::Object(_)) || browser.has_spread() {
                return None;
            }
            for i in browser.get("instances").map(items).unwrap_or_default() {
                if !matches!(i, Lit::Object(_)) || i.has_spread() || ["include", "exclude", "includeSource", "dir", "root", "setupFiles", "alias"].iter().any(|k| i.get(k).is_some()) {
                    return None;
                }
            }
        }
        for key in ["setupFiles", "globalSetup", "environment", "runner", "snapshotEnvironment", "snapshotSerializers", "diff"] {
            for v in test.get(key).map(items).unwrap_or_default() {
                // An object `diff` holds formatting options.
                if key == "diff" && matches!(v, Lit::Object(_)) {
                    continue;
                }
                self.rules.setup_files.push(self.path(v, at)?);
                if let Lit::Str(s) = v {
                    if !s.starts_with('.') {
                        self.rules.setup_imports.push(s.clone());
                    }
                }
            }
        }
        let resolve = value.get("resolve");
        let mut alias = Vec::new();
        if resolve.is_some_and(|r| !matches!(r, Lit::Object(_)) || r.has_spread()) {
            alias.push((String::new(), vec![UNREADABLE.to_string()]));
        }
        for v in resolve.and_then(|r| r.get("alias")).into_iter().chain(test.get("alias")) {
            for item in items(v) {
                self.alias(item, at, &mut alias);
            }
        }
        self.rules.aliases.extend(alias);
        Some(())
    }

    /// `{ "@": dir }` or `{ find: "@", replacement: dir }`. A target that cannot be read is marked so for the names it covers.
    fn alias(&self, v: &Lit, at: &str, out: &mut Vec<(String, Vec<String>)>) {
        // A bare name is another module, not a path.
        let target = |to: &Lit| if matches!(to, Lit::Str(s) if !s.starts_with('.')) { None } else { self.path(to, at) };
        if let (Some(Lit::Regex(src, flags)), Some(to)) = (v.get("find"), v.get("replacement")) {
            // A `$` in the replacement means something to `String.replace`.
            let to = target(to).filter(|t| flags.is_empty() && !t.contains('$'));
            out.push(match (anchored_literal(src), src.strip_prefix('^').and_then(regex_literal).filter(|p| p.ends_with('/')), to) {
                (Some(name), _, Some(to)) => re_entry(&format!("^{}$", regex::escape(&name)), vec![to]),
                // `/^@\//` with a directory: the same as the plain name `@/`.
                (_, Some(prefix), Some(to)) => (prefix, vec![to]),
                _ if flags.is_empty() => re_entry(src, vec![UNREADABLE.to_string()]),
                _ => (String::new(), vec![UNREADABLE.to_string()]),
            });
            return;
        }
        let mut push = |find: String, to: &Lit| out.push((find, vec![target(to).unwrap_or_else(|| UNREADABLE.to_string())]));
        match (v, v.get("find"), v.get("replacement")) {
            (Lit::Object(_), Some(Lit::Str(find)), Some(to)) => push(find.clone(), to),
            (Lit::Object(o), None, None) => o.iter().for_each(|(k, to)| push(if k == "..." { String::new() } else { k.clone() }, to)),
            _ => push(String::new(), &Lit::Opaque),
        }
    }

    /// Every project of the config Vitest starts with.
    fn projects(&mut self, value: &Lit, workspace: bool) -> Option<Vec<VitestProject>> {
        let nested = value.get("test").and_then(|t| t.get("projects").or_else(|| t.get("workspace")));
        let (entries, main) = match (value, nested) {
            (Lit::Array(a), _) if workspace => (a, Some(self.dir.to_string())),
            (_, Some(Lit::Array(a))) if !workspace => {
                // A spread could hide a `root`, which every entry depends on.
                test_of(value)?;
                (a, self.main_root(value))
            }
            (_, None) if !workspace => {
                let at = self.main_root(value)?;
                return Some(vec![self.project(value, &at)?]);
            }
            _ => return None,
        };
        let main = main?;
        let mut out = Vec::new();
        let mut paths = Vec::new();
        for e in entries {
            match e {
                Lit::Object(_) => out.push(self.inline_project(value, e, &main)?),
                Lit::Str(_) | Lit::Here(_) => paths.push(e),
                _ => return None,
            }
        }
        if !paths.is_empty() {
            self.followed = true;
            if workspace && self.config_beside_sets_root() {
                return None;
            }
            for (rel, is_dir) in self.project_paths(&paths, &main)? {
                out.push(self.project_at(&rel, is_dir)?);
            }
        }
        Some(out)
    }

    /// Could the config next to a workspace file move the directory its entries are relative to?
    fn config_beside_sets_root(&self) -> bool {
        PROJECT_CONFIGS
            .iter()
            .flat_map(|n| PROJECT_CONFIG_EXTS.iter().map(move |e| format!("{n}.{e}")))
            .any(|n| std::fs::read_to_string(self.root.join(self.dir).join(n)).is_ok_and(|t| t.contains("root")))
    }

    /// A project written out in the list, on top of the config it extends.
    fn inline_project(&mut self, main: &Lit, entry: &Lit, main_root: &str) -> Option<VitestProject> {
        let merged = match entry.get("extends") {
            None | Some(Lit::Bool(false)) => entry.clone(),
            // Vite merges arrays: an inherited include adds to the project's own.
            Some(Lit::Bool(true)) => merge_config(main.clone(), entry.clone()),
            Some(v @ (Lit::Str(_) | Lit::Here(_))) => {
                self.followed = true;
                let file = self.path(v, main_root)?;
                merge_config(self.read_file(&file), entry.clone())
            }
            Some(_) => return None,
        };
        let test = test_of(&merged)?;
        let at = match (test.get("root"), entry.get("root")) {
            (Some(r), _) => self.path(r, self.dir)?,
            (None, Some(r)) => self.path(r, main_root)?,
            (None, None) => main_root.to_string(),
        };
        self.project(&merged, &at)
    }

    /// The project in a directory, or of a config file named directly.
    fn project_at(&mut self, rel: &str, is_dir: bool) -> Option<VitestProject> {
        let at = if is_dir { rel } else { parent(rel) }.to_string();
        if !trimtest_core::adapter::under_root(self.dir, &at) {
            return None;
        }
        let config = if is_dir {
            let names = PROJECT_CONFIGS.iter().flat_map(|n| PROJECT_CONFIG_EXTS.iter().map(move |e| format!("{n}.{e}")));
            names.map(|n| join(&at, &n)).find(|c| self.root.join(c).is_file())
        } else {
            Some(rel.to_string())
        };
        let tsconfig = crate::jsconfig::tsconfig_paths(self.root, &at);
        self.rules.aliases.extend(tsconfig.aliases);
        self.rules.aliases.extend(tsconfig.base_url.map(|b| (String::new(), vec![b])));
        self.rules.aliases.extend(crate::jsconfig::package_imports(self.root, &at));
        // Without a config of its own a directory has Vitest's defaults: nothing is inherited.
        let Some(config) = config else { return Some(VitestProject { dir: at, ..Default::default() }) };
        // `projects` in here is ignored by Vitest, as it lists projects of the config it starts with only.
        let value = self.read_file(&config);
        let test = test_of(&value)?;
        // The file's directory is the root. Another one may win or lose, and a relative one follows the shell.
        let elsewhere = |r: Option<&Lit>| r.is_some_and(|r| !matches!(r, Lit::Here(p) if normalize(p).as_deref() == Some(&at)));
        if elsewhere(value.get("root")) || elsewhere(test.get("root")) {
            return None;
        }
        self.project(&value, &at)
    }

    /// What the strings in a project list name: `(repo-relative path, is a directory)`.
    fn project_paths(&self, entries: &[&Lit], base: &str) -> Option<std::collections::BTreeSet<(String, bool)>> {
        let mut out = std::collections::BTreeSet::new();
        let (mut globs, mut without) = (Vec::new(), Vec::new());
        for e in entries {
            let e = match e {
                Lit::Str(s) => &Lit::Str(s.replace("<rootDir>/", "")),
                other => *other,
            };
            match e {
                Lit::Str(s) if s.starts_with('!') => without.extend(self.glob(&Lit::Str(s[1..].to_string()), base).unwrap_or_default()),
                Lit::Str(s) | Lit::Here(s) if is_glob(s) => globs.extend(self.glob(e, base)?),
                _ => {
                    let p = self.path(e, base)?;
                    let kind = std::fs::metadata(self.root.join(&p)).ok()?;
                    out.insert((p, kind.is_dir()));
                }
            }
        }
        for g in globs {
            for (p, is_dir) in self.expand(&g)? {
                if without.iter().any(|w| trimtest_core::glob::matches_segments(w, &p)) {
                    continue;
                }
                // Vitest refuses to start when a glob matches a file that is not a config.
                if !is_dir && !is_project_config(file_name(&p)) {
                    return None;
                }
                out.insert((p, is_dir));
            }
        }
        Some(out)
    }

    /// The files and directories a repo-relative glob matches, as Vitest looks them up. `None` when there are too many
    /// to look at.
    fn expand(&self, glob: &str) -> Option<Vec<(String, bool)>> {
        let fixed: Vec<&str> = glob.split('/').take_while(|p| !is_glob(p)).collect();
        // Without `**` a glob is as deep as it has slashes.
        let depth = if glob.contains("**") { 64 } else { glob.matches('/').count() + 1 };
        let mut pending = vec![(fixed.join("/"), fixed.len())];
        let (mut out, mut seen) = (Vec::new(), 0);
        while let Some((d, level)) = pending.pop() {
            for e in std::fs::read_dir(self.root.join(&d)).into_iter().flatten().flatten() {
                seen += 1;
                if seen > 100_000 {
                    return None;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                if matches!(name.as_str(), "node_modules" | ".git" | ".DS_Store") || name.contains(".timestamp-") {
                    continue;
                }
                // Follows links, as Vitest does.
                let Ok(kind) = std::fs::metadata(e.path()) else { continue };
                let p = join(&d, &name);
                if trimtest_core::glob::matches_segments(glob, &p) {
                    out.push((p.clone(), kind.is_dir()));
                }
                if kind.is_dir() && level + 1 < depth {
                    pending.push((p, level + 1));
                }
            }
        }
        Some(out)
    }
}

/// `vitest.config.ts`, `vite.config.ts`, `vitest.unit.config.ts`.
fn is_project_config(name: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^vite(?:st)?(?:\.[\w-]+)?\.config\.").unwrap()).is_match(name)
}

/// Every `test.include` literal still visible in an unreadable config, so that those tests are at least listed.
fn literal_includes(root: &Path, dir: &str, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(root.join(join(dir, name))).unwrap_or_default();
    Lang::from_path(name).map(|l| js_test_includes(l, &text)).unwrap_or_default().iter().map(|g| join(dir, g.trim_start_matches("./"))).collect()
}

// ---- Playwright -----------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum Pattern {
    Glob(String),
    Regex(regex::Regex),
}

impl Pattern {
    /// `segments`: read a glob the runner's way, for patterns that leave files out.
    fn matches(&self, abs: &str, rel: &str, segments: bool) -> bool {
        // Playwright matches against the absolute path.
        match self {
            Pattern::Glob(g) if segments => trimtest_core::glob::matches_segments(g, rel),
            Pattern::Glob(g) => trimtest_core::glob::matches(g, rel),
            Pattern::Regex(r) => r.is_match(&format!("{abs}/{rel}")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct PwProject {
    /// Repo-relative test directory.
    pub dir: String,
    /// `None` = the default naming rule.
    pub test_match: Option<Vec<Pattern>>,
    pub ignore: Vec<Pattern>,
}

/// One Playwright config file.
#[derive(Clone)]
pub struct PwRules {
    /// File name inside the project directory.
    pub config: String,
    /// Is this the config `playwright test` picks up without `-c`?
    pub default: bool,
    pub projects: Vec<PwProject>,
    /// False when `testDir` / `testMatch` / `projects` needs evaluation.
    pub readable: bool,
    /// The repo root as the runner sees it, for regexes.
    pub abs: String,
    /// What tells this config apart from the directory's others.
    pub label: String,
    /// The app the specs open.
    pub app: crate::jswebserver::App,
}

// `abs` is left out: this is part of the discovery key, which must not depend on where the checkout lives.
impl std::fmt::Debug for PwRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PwRules")
            .field("config", &self.config)
            .field("default", &self.default)
            .field("projects", &self.projects)
            .field("readable", &self.readable)
            .field("label", &self.label)
            .field("app", &self.app)
            .finish()
    }
}

impl PwRules {
    /// Is `rel` a spec of this config? Read generously: a match means "run it".
    pub fn matches(&self, rel: &str) -> bool {
        self.claims(rel, false)
    }

    /// The runner's own reading of `testMatch`, for taking a file away from the unit runners.
    pub fn matches_exactly(&self, rel: &str) -> bool {
        self.claims(rel, true)
    }

    fn claims(&self, rel: &str, segments: bool) -> bool {
        script(rel)
            && self.projects.iter().any(|p| {
                trimtest_core::adapter::under_root(&p.dir, rel)
                    && !p.ignore.iter().any(|g| g.matches(&self.abs, rel, true))
                    && match &p.test_match {
                        Some(m) => m.iter().any(|g| g.matches(&self.abs, rel, segments)),
                        None => default_name(rel),
                    }
            })
    }
}

/// `local` for `playwright.local.config.ts`.
fn short_label(config: &str) -> String {
    let n = config.strip_prefix("playwright.").unwrap_or(config);
    n.split(".config.").next().filter(|l| *l != n && !l.is_empty()).map(String::from).unwrap_or_else(|| config.to_string())
}

pub fn is_pw_config(name: &str) -> bool {
    name.strip_prefix("playwright.").and_then(|r| r.rsplit_once('.')).map(|(stem, e)| CONFIG_EXTS.contains(&e) && (stem == "config" || stem.ends_with(".config"))).unwrap_or(false)
}

fn patterns(v: &Lit) -> Option<Vec<Pattern>> {
    let items: Vec<&Lit> = match v {
        Lit::Array(a) => a.iter().collect(),
        one => vec![one],
    };
    items
        .into_iter()
        .map(|i| match i {
            Lit::Str(g) if usable_glob(g) => Some(Pattern::Glob(if g.starts_with("**/") { g.clone() } else { format!("**/{g}") })),
            Lit::Regex(p, flags) => regex::RegexBuilder::new(&p.replace("\\/", "/")).case_insensitive(flags.contains('i')).build().ok().map(Pattern::Regex),
            _ => None,
        })
        .collect()
}

/// Every Playwright config of a directory, the default one first.
pub fn playwright_configs(root: &Path, dir: &str, names: &[String], declared: &trimtest_core::config::Playwright) -> Vec<PwRules> {
    let default = CONFIG_EXTS.iter().map(|e| format!("playwright.config.{e}")).find(|n| names.contains(n));
    let mut files: Vec<&String> = names.iter().filter(|n| is_pw_config(n)).collect();
    files.sort_by_key(|n| (Some(*n) != default.as_ref(), (*n).clone()));
    let mut rules: Vec<PwRules> = files.into_iter().map(|n| playwright_rules(root, dir, n, Some(n) == default.as_ref(), declared)).collect();
    // `playwright.local.config.ts` beside `.js`: both would be `#local`, and one would overwrite the other.
    let labels: Vec<String> = rules.iter().map(|r| r.label.clone()).collect();
    for r in rules.iter_mut().filter(|r| !r.default) {
        if labels.iter().filter(|l| **l == r.label).count() > 1 {
            r.label = r.config.clone();
        }
    }
    rules
}

fn playwright_rules(root: &Path, dir: &str, name: &str, default: bool, declared: &trimtest_core::config::Playwright) -> PwRules {
    let value = read_config(root, dir, name);
    let mut readable = matches!(value, Lit::Object(_)) && !value.has_spread();
    let test_dir = |v: &Lit, fallback: &str, readable: &mut bool| match v.get("testDir") {
        None => fallback.to_string(),
        Some(Lit::Str(s)) => normalize(&join(dir, s)).unwrap_or_else(|| {
            *readable = false;
            fallback.to_string()
        }),
        Some(_) => {
            *readable = false;
            fallback.to_string()
        }
    };
    let list = |v: &Lit, key: &str, readable: &mut bool| {
        v.get(key).and_then(|x| {
            let p = patterns(x);
            *readable &= p.is_some();
            p
        })
    };
    let top = PwProject { dir: test_dir(&value, dir, &mut readable), test_match: list(&value, "testMatch", &mut readable), ignore: list(&value, "testIgnore", &mut readable).unwrap_or_default() };
    let projects = match value.get("projects") {
        None => vec![top],
        Some(Lit::Array(a)) if !a.is_empty() => a
            .iter()
            .map(|p| {
                readable &= matches!(p, Lit::Object(_));
                // A spread in a project (`...devices[..]` belongs under `use`) could hide its testDir.
                readable &= !p.has_spread();
                PwProject {
                    dir: test_dir(p, &top.dir, &mut readable),
                    test_match: list(p, "testMatch", &mut readable).or_else(|| top.test_match.clone()),
                    ignore: list(p, "testIgnore", &mut readable).unwrap_or_else(|| top.ignore.clone()),
                }
            })
            .collect(),
        Some(Lit::Array(_)) => vec![top],
        Some(_) => {
            readable = false;
            vec![top]
        }
    };
    let abs = root.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_string();
    let mut rules = PwRules { config: name.to_string(), default, projects, readable, abs, label: short_label(name), app: crate::jswebserver::app(root, dir, &value) };
    if !rules.readable && declared.declared() {
        // The owner states what the config resolves to. Globs that cannot be used would narrow wrongly, so
        // they keep the config unreadable instead.
        if let Some(p) = declared_project(dir, declared) {
            rules.projects = vec![p];
            rules.readable = true;
        }
    }
    if !rules.readable {
        eprintln!("trimtest: warning: cannot read which tests `{}` runs (testDir, testMatch or projects needs evaluation); any change here runs everything it configures", join(dir, name));
        // Guess generously so that the tests are at least listed.
        rules.projects = ["e2e", "tests", "playwright"].iter().map(|d| PwProject { dir: join(dir, d), test_match: None, ignore: vec![] }).collect();
    }
    rules
}

/// The `[playwright]` table as one project, or `None` when a glob or the directory is unusable.
fn declared_project(dir: &str, d: &trimtest_core::config::Playwright) -> Option<PwProject> {
    let globs = |gs: &[String]| -> Option<Vec<Pattern>> { gs.iter().map(|g| usable_glob(g).then(|| Pattern::Glob(if g.starts_with("**/") { g.clone() } else { format!("**/{g}") }))).collect() };
    let test_dir = match &d.test_dir {
        Some(t) => normalize(t.trim_matches('/'))?,
        None => dir.to_string(),
    };
    let test_match = if d.test_match.is_empty() { None } else { Some(globs(&d.test_match)?) };
    Some(PwProject { dir: test_dir, test_match, ignore: globs(&d.test_ignore)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(name: &str, text: &str) -> VitestRules {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(name), text).unwrap();
        vitest_rules(d.path(), "", &[name.to_string()]).unwrap()
    }

    #[test]
    fn only_the_vitest_include_names_test_files() {
        // `optimizeDeps.include` and `coverage.include` are source globs: reading them as test files made
        // every source file a "test" (Justified-Gallery's vite.config.ts, SupDesk's apps/api).
        let r = rules(
            "vite.config.ts",
            "export default defineConfig({\n  optimizeDeps: { include: ['src/**/*'] },\n  test: { include: ['test/unit/**/*.test.ts'] },\n  coverage: { include: ['lib/**'] },\n});\n",
        );
        assert!(r.matches("test/unit/a.test.ts"));
        assert!(!r.matches("src/a.ts") && !r.matches("lib/a.ts") && !r.matches("src/a.test.ts"));
        let r = rules("vitest.config.ts", "export default { test: { coverage: { reporter: ['text'], include: ['src/**'] }, include: ['spec/**/*.ts'] } };");
        assert!(r.matches("spec/a.ts") && !r.matches("src/a.ts"));
    }

    #[test]
    fn projects_inherit_only_when_they_extend() {
        let r = rules("vitest.config.ts", "export default { test: { include: ['a/*.ts'], projects: [{ test: { include: ['b/*.ts'] } }, { extends: true, test: { exclude: ['a/skip.ts'] } }] } };");
        assert!(r.matches("a/x.ts") && r.matches("b/x.ts") && !r.matches("a/skip.ts") && !r.matches("c/x.test.ts"));
    }

    #[test]
    fn configs_that_need_evaluation_keep_the_default_rule() {
        for text in [
            "export default mergeConfig(base, { test: { include: ['spec/**/*.ts'] } });",
            "export default { test: { include: [...x, 'spec/**/*.ts'] } };",
            "export default defineConfig(({ mode }) => { if (mode) return a; return { test: { include: ['spec/**/*.ts'] } }; });",
        ] {
            let r = rules("vitest.config.ts", text);
            assert!(r.matches("src/a.test.ts") && r.matches("spec/a.ts"), "{text}");
        }
    }

    #[test]
    fn playwright_config_names() {
        assert!(is_pw_config("playwright.config.ts") && is_pw_config("playwright.local.config.mjs"));
        assert!(!is_pw_config("playwright.ts") && !is_pw_config("playwright.config.json"));
    }
}
