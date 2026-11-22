use crate::util::*;
use trimtest_core::adapter::{join, normalize, parent, strip_root, under_root};
use std::path::Path;
use trimtest_core::{hash_str, Adapter, Command, Covered, CoverageRun, Extracted, Index, Unit, UnitKind};
use trimtest_graph::{python_imports, python_units, token_stream, Lang, RawKind};

pub struct Python {
    pub root: String,
    /// Runner prefix (`uv run`, `poetry run`); empty = system `python3 -m pytest`.
    pub prefix: Vec<String>,
    /// Extra repo-relative directories searched for imports (`import_roots` in trimtest.toml and
    /// `pythonpath` in the pytest config).
    pub extra_roots: Vec<String>,
    /// pytest runs doctests (`--doctest-modules`): modules containing `>>>` are test files.
    pub doctest: bool,
}

fn is_test_name(rel: &str) -> bool {
    let n = file_name(rel);
    n.ends_with(".py") && (n.starts_with("test_") || n.ends_with("_test.py"))
}

impl Python {
    /// Directories searched for absolute imports: the project root, `src/`, `lib/`, configured extra
    /// roots, and every ancestor directory of the importer with its `src/` and `lib/` (pytest's
    /// rootdir and conftest conventions put test directories on `sys.path`).
    fn search_roots(&self, from: &str) -> Vec<String> {
        let mut roots = vec![self.root.clone(), join(&self.root, "src"), join(&self.root, "lib")];
        roots.extend(self.extra_roots.iter().cloned());
        let mut dir = parent(from).to_string();
        loop {
            if under_root(&self.root, &dir) {
                roots.push(dir.clone());
                roots.push(join(&dir, "src"));
                roots.push(join(&dir, "lib"));
            }
            if dir.is_empty() || dir == self.root {
                break;
            }
            dir = parent(&dir).to_string();
        }
        roots.sort();
        roots.dedup();
        roots
    }

    /// Does the runner prefix start a project environment manager (`uv run`, `poetry run`, ...)?
    /// Only those put the environment in `<project>/.venv`.
    fn uses_project_runner(&self) -> bool {
        let stem = |p: &String| {
            Path::new(p).file_stem().and_then(|s| s.to_str()).map(str::to_string)
        };
        matches!((self.prefix.first(), self.prefix.last()), (Some(first), Some(last))
            if last == "run" && matches!(stem(first).as_deref(), Some("uv" | "poetry")))
    }

    /// The interpreter of the project's own virtualenv, when it has one. `<project>/.venv` is what
    /// `uv run` and an in-project `poetry run` use, so this is the same interpreter without the
    /// wrapper: `select` checks the coverage version through it, and skipping the `uv run` spawn
    /// keeps that check cheap. It also avoids a `uv run` re-sync, which drops packages the runner
    /// does not know about (coverage among them).
    fn venv_python(&self, abs_root: &Path) -> Option<String> {
        if !self.uses_project_runner() {
            return None;
        }
        let env = abs_root.join(&self.root).join(".venv");
        let dir = if cfg!(windows) { "Scripts" } else { "bin" };
        let names: &[&str] = if cfg!(windows) { &["python.exe"] } else { &["python", "python3"] };
        names.iter().map(|n| env.join(dir).join(n)).find(|p| p.is_file()).map(|p| p.display().to_string())
    }

    /// The interpreter that owns the project's environment: the project venv when there is one,
    /// else the runner prefix plus `python` for `uv run`/`poetry run`, and a bare `python3`
    /// otherwise. The recorded tier has to measure with the same interpreter the runner uses. On
    /// Windows a venv has `python.exe` but no `python3.exe`, so the `python3` fallback resolved
    /// *outside* the environment: coverage was not installed there, every measurement failed, and
    /// the recording came out empty.
    fn interpreter(&self, abs_root: &Path) -> Vec<String> {
        if let Some(py) = self.venv_python(abs_root) {
            return vec![py];
        }
        if self.prefix.is_empty() {
            vec!["python3".to_string()]
        } else {
            self.prefix.iter().cloned().chain(std::iter::once("python".to_string())).collect()
        }
    }

    fn module_candidates(base: &str, module: &str, idx: &Index, out: &mut Vec<String>) -> bool {
        let m = module.replace('.', "/");
        let mut found = false;
        for cand in [join(base, &format!("{m}.py")), join(base, &format!("{m}/__init__.py"))] {
            if let Some(c) = normalize(&cand) {
                if idx.has(&c) {
                    out.push(c);
                    found = true;
                }
            }
        }
        if found {
            // Importing a.b.c also executes the __init__.py of every parent package.
            let mut path = String::new();
            for seg in module.split('.').filter(|s| !s.is_empty()) {
                path = if path.is_empty() { seg.to_string() } else { format!("{path}/{seg}") };
                let init = join(base, &format!("{path}/__init__.py"));
                if let Some(c) = normalize(&init) {
                    if idx.has(&c) {
                        out.push(c);
                    }
                }
            }
        }
        found
    }
}

impl Adapter for Python {
    fn name(&self) -> String {
        if self.root.is_empty() { "pytest".into() } else { format!("pytest@{}", self.root) }
    }
    fn root(&self) -> &str {
        &self.root
    }
    fn owns(&self, rel: &str) -> bool {
        ext(rel) == "py" && under_root(&self.root, rel)
    }
    fn fingerprint(&self, _rel: &str, src: &str) -> String {
        match token_stream(Lang::Python, src) {
            Some(t) => hash_str(&t),
            None => hash_str(src),
        }
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let is_test = is_test_name(rel) || (self.doctest && src.contains(">>>"));
        Extracted { imports: python_imports(src), provides: vec![], is_test, reads: vec![] }
    }
    fn units(&self, _rel: &str, src: &str) -> Option<Vec<Unit>> {
        Some(
            python_units(src)?
                .into_iter()
                .map(|u| Unit {
                    key: u.key,
                    kind: match u.kind {
                        RawKind::Func => UnitKind::Func,
                        RawKind::Class => UnitKind::Class,
                        RawKind::Stmt => UnitKind::Stmt,
                    },
                    hash: hash_str(&u.tokens),
                    names: u.names,
                    refs: u.refs,
                    lines: u.body,
                })
                .collect(),
        )
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(m) = spec.strip_prefix("abs:") {
            if m.is_empty() {
                return out;
            }
            for r in self.search_roots(from) {
                Self::module_candidates(&r, m, idx, &mut out);
            }
        } else if let Some(m) = spec.strip_prefix("str:") {
            // A dotted string may name a module or an attribute of one: take the longest prefix
            // that resolves to a file.
            let segs: Vec<&str> = m.split('.').collect();
            let roots = self.search_roots(from);
            for k in (1..=segs.len()).rev() {
                let prefix = segs[..k].join(".");
                let mut found = Vec::new();
                for r in &roots {
                    Self::module_candidates(r, &prefix, idx, &mut found);
                }
                if !found.is_empty() {
                    out.extend(found);
                    break;
                }
            }
        } else if let Some(rest) = spec.strip_prefix("rel:") {
            let (dots, m) = rest.split_once(':').unwrap_or(("1", ""));
            let n: usize = dots.parse().unwrap_or(1);
            let mut base = parent(from).to_string();
            for _ in 1..n {
                base = parent(&base).to_string();
            }
            if m.is_empty() {
                let init = join(&base, "__init__.py");
                if idx.has(&init) {
                    out.push(init);
                }
            } else {
                Self::module_candidates(&base, m, idx, &mut out);
            }
        }
        out.sort();
        out.dedup();
        out
    }
    fn full_run_triggers(&self) -> Vec<String> {
        ["pyproject.toml", "setup.py", "setup.cfg", "tox.ini", "pytest.ini", "noxfile.py", "requirements*.txt", "*.lock", "Pipfile", ".python-version", "constraints*.txt", "poetry.lock", "uv.lock"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }
    fn scope_dir(&self, rel: &str) -> Option<String> {
        (file_name(rel) == "conftest.py").then(|| parent(rel).to_string())
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let mut argv: Vec<String> = if self.prefix.is_empty() {
            ["python3", "-m", "pytest"].iter().map(|s| s.to_string()).collect()
        } else {
            self.prefix.iter().cloned().chain(std::iter::once("pytest".to_string())).collect()
        };
        if !all {
            argv.extend(tests.iter().map(|t| strip_root(&self.root, t).to_string()));
        }
        vec![Command { cwd: self.root.clone(), argv }]
    }
    fn spawns_processes(&self, src: &str) -> bool {
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| regex::Regex::new(r"\bsubprocess\b|\bos\.(?:system|popen|exec\w*|spawn\w*|fork|forkpty)\(|\bmultiprocessing\b|\bpexpect\b|\basyncio\.create_subprocess_\w+|\bcreate_subprocess_(?:exec|shell)\b|\bProcessPoolExecutor\b|\bimport\s+pty\b|\bpty\.(?:spawn|fork)\b|\bconcurrent\.futures\b.*Process").unwrap()).is_match(src)
    }
    fn records_test_file(&self) -> bool {
        true
    }
        fn tool_version(&self, abs_root: &Path) -> String {
        let mut cov = self.interpreter(abs_root);
        cov.extend(["-m", "coverage", "--version"].map(String::from));
        let mut py = self.interpreter(abs_root);
        py.push("--version".into());
        let cov_args: Vec<&str> = cov.iter().map(String::as_str).collect();
        let py_args: Vec<&str> = py.iter().map(String::as_str).collect();
        format!(
            "{}; {}",
            crate::util::tool_output(&cov_args, &abs_root.join(&self.root)),
            crate::util::tool_output(&py_args, abs_root)
        )
    }
    fn coverage(&self, test: &str, abs_root: &Path, scratch: &Path) -> Option<CoverageRun> {
        let proj = abs_root.join(&self.root);
        let data = scratch.join("cov.data");
        let json = scratch.join("cov.json");
        let cmd = |argv: Vec<String>| Command { cwd: self.root.clone(), argv };
        let s = |x: &str| x.to_string();
        // coverage.py ignores --include when the project's config sets `source`, which would limit the
        // recording to that package. Measure with a minimal config of our own in that case.
        let rcfile = coverage_rcfile(&proj, scratch);
        let mut argv = self.interpreter(abs_root);
        argv.extend([s("-m"), s("coverage"), s("run")]);
        if let Some(rc) = &rcfile {
            argv.push(format!("--rcfile={}", rc.display()));
        }
        argv.extend([
            format!("--data-file={}", data.display()),
            format!("--include={}/*", proj.display()),
            s("--omit=*/site-packages/*,*/.venv/*,*/venv/*"),
            s("-m"), s("pytest"), s("-p"), s("no:xdist"), strip_root(&self.root, test).to_string(),
        ]);
        let run = cmd(argv);
        let mut rep = self.interpreter(abs_root);
        rep.extend([s("-m"), s("coverage"), s("json")]);
        if let Some(rc) = &rcfile {
            rep.push(format!("--rcfile={}", rc.display()));
        }
        rep.extend([format!("--data-file={}", data.display()), s("-o"), json.display().to_string()]);
        let report = cmd(rep);
        let root = abs_root.to_path_buf();
        Some(CoverageRun {
            before: Box::new(|| {}),
            steps: vec![(run, vec![]), (report, vec![])],
            parse: Box::new(move || {
                let text = std::fs::read_to_string(&json)?;
                let mut cov = Covered::default();
                for (f, lines) in crate::cov::coveragepy_lines(&text)? {
                    if let Some(rel) = crate::cov::to_repo_rel(&root, &proj, &f) {
                        cov.files.insert(rel.clone());
                        cov.lines.insert(rel, lines);
                    }
                }
                Ok(cov)
            }),
        })
    }
}

/// When the project's coverage config sets `source`/`source_pkgs`, return a minimal replacement
/// config (keeping only `concurrency`) written under `scratch`; `--include` is ignored otherwise.
fn coverage_rcfile(proj: &Path, scratch: &Path) -> Option<std::path::PathBuf> {
    let source = regex::Regex::new(r"(?m)^\s*source(?:_pkgs|_dirs)?\s*=").unwrap();
    let conc = regex::Regex::new(r"(?m)^\s*concurrency\s*=\s*(.+)$").unwrap();
    let mut found = false;
    let mut concurrency = None;
    for name in [".coveragerc", "setup.cfg", "tox.ini", "pyproject.toml"] {
        let Ok(t) = std::fs::read_to_string(proj.join(name)) else { continue };
        if name == "pyproject.toml" && !t.contains("tool.coverage") {
            continue;
        }
        if source.is_match(&t) {
            found = true;
        }
        if concurrency.is_none() {
            concurrency = conc.captures(&t).map(|c| c[1].trim().trim_matches(|x| x == '[' || x == ']' || x == '"' || x == '\'').replace(['"', '\''], ""));
        }
    }
    if !found {
        return None;
    }
    let rc = scratch.join("coveragerc");
    let mut body = String::from("[run]\n");
    if let Some(c) = concurrency {
        body.push_str(&format!("concurrency = {c}\n"));
    }
    std::fs::write(&rc, body).ok()?;
    Some(rc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps_in(prefix: &[&str], repo: &Path) -> Vec<Vec<String>> {
        let scratch = tempfile::tempdir().unwrap();
        let py = Python { root: String::new(), prefix: prefix.iter().map(|s| s.to_string()).collect(), extra_roots: vec![], doctest: false };
        let run = py.coverage("tests/test_a.py", repo, scratch.path()).expect("a coverage run");
        run.steps.into_iter().map(|(c, _)| c.argv).collect()
    }

    fn steps(prefix: &[&str]) -> Vec<Vec<String>> {
        let repo = tempfile::tempdir().unwrap();
        steps_in(prefix, repo.path())
    }

    #[test]
    fn the_recorded_tier_measures_in_the_projects_environment() {
        let st = steps(&["uv", "run"]);
        assert_eq!(st[0][..5], ["uv", "run", "python", "-m", "coverage"], "{:?}", st[0]);
        assert_eq!(st[1][..5], ["uv", "run", "python", "-m", "coverage"], "{:?}", st[1]);

        let st = steps(&[]);
        assert_eq!(st[0][..3], ["python3", "-m", "coverage"], "{:?}", st[0]);
    }

    #[test]
    fn a_project_venv_is_called_directly_instead_of_through_the_runner() {
        let repo = tempfile::tempdir().unwrap();
        let venv = repo.path().join(".venv");
        let exe = if cfg!(windows) { venv.join("Scripts").join("python.exe") } else { venv.join("bin").join("python") };
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        let py = exe.display().to_string();

        // Two fewer interpreter spawns per selection: neither step goes through `uv run`.
        let st = steps_in(&["uv", "run"], repo.path());
        assert_eq!(st[0][..3], [py.as_str(), "-m", "coverage"], "{:?}", st[0]);
        assert_eq!(st[1][..3], [py.as_str(), "-m", "coverage"], "{:?}", st[1]);

        // A prefix that is not a project runner still needs its wrapper: `.venv` is not ours.
        let st = steps_in(&["poetry", "run"], repo.path());
        assert_eq!(st[0][..3], [py.as_str(), "-m", "coverage"], "{:?}", st[0]);
        let st = steps_in(&["sandbox", "run"], repo.path());
        assert_eq!(st[0][..3], ["sandbox", "run", "python"], "{:?}", st[0]);
    }
}
