use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// `trimtest.toml`: every key is optional. Top-level keys must come before the first `[table]`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "trimtest.toml")]
pub struct Config {
    #[serde(default)]
    pub full_run: FullRun,
    /// Flaky-test handling: retries, quarantine. Never changes which tests are selected.
    #[serde(default)]
    pub flaky: Flaky,
    /// Result reuse across runs. Off by default; never changes which tests are selected.
    #[serde(default)]
    pub cache: CacheCfg,
    /// glob of changed files -> globs of tests to run (for E2E suites with no import link).
    #[serde(default)]
    pub map: BTreeMap<String, Vec<String>>,
    /// Globs of files that are never tracked.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Globs of project names, as `trimtest detect` prints them, to leave out: `["gradle@android", "xcode@ios/*"]`. A
    /// pattern must match the whole name, and `*` also matches `/`. An excluded project is not listed, selected or
    /// recorded, and its tests never run. A changed file only it tracks is reported as unobserved unless `ignore` or
    /// `unobserved_exclude` covers it.
    #[serde(default)]
    pub exclude_projects: Vec<String>,
    /// Honour `.gitignore` when scanning (set to false to track gitignored generated sources).
    #[serde(default = "yes")]
    pub respect_gitignore: bool,
    /// Extra globs of files that are tests (for naming conventions trimtest does not know).
    #[serde(default)]
    pub tests: Vec<String>,
    /// Command prefix per runner kind (`python`, `unittest`, `nose2`, `behave`, `js`, `jest`, `vitest`, `playwright`, `mocha`, `node-test`, `bun`, `deno`, `cypress`, `wdio`, `patrol`, `ruby`, `rspec`, `minitest`, `php`, `phpunit`, `pest`, `sql`, `pg_prove`, `psql`, `swift`), e.g.
    /// `python = "uv run"`, `js = "pnpm exec"`. Overrides what is detected from lockfiles. `swift` is not a prefix: it
    /// replaces `swift test` itself, e.g. `swift = "swift test --build-system swiftbuild --parallel"`.
    #[serde(default)]
    pub runner: BTreeMap<String, String>,
    /// Extra directories (repo-relative) searched when resolving Python imports.
    #[serde(default)]
    pub import_roots: Vec<String>,
    /// What to do with changed files no test is known to reach: `warn` (default) lists them,
    /// `full` runs everything (same as `--strict`).
    #[serde(default)]
    pub on_unobserved: OnUnobserved,
    /// Globs of test files (by test unit path) that always run, whatever changed, like a test that failed last run.
    /// Use them for tests with external calls or shared state that no import edge can trace. Each one is reported
    /// with the reason `unskippable`.
    #[serde(default)]
    pub unskippable: Vec<String>,
    /// When true, a run on the repository's default branch selects the whole suite, with the reason
    /// `default branch (run_full_on_default_branch)`. The default branch is `origin/HEAD` when git knows it, otherwise
    /// `main` or `master`. Default false.
    #[serde(default)]
    pub run_full_on_default_branch: bool,
    /// Globs of changed files acknowledged as not test input (agent skills, examples, ...):
    /// a change to one never appears in `unobserved`, so it never forces a strict full run nor
    /// `select --exit-code` 3. A test that does reach such a file still runs: this only silences
    /// the uncertainty, it does not stop tracking (unlike `ignore`).
    #[serde(default)]
    pub unobserved_exclude: Vec<String>,
    /// Kill a runner command that takes longer than this many seconds (and everything it started);
    /// the tests it was running count as failed. `--timeout` overrides it. Unset or 0 = no limit.
    #[serde(default)]
    pub timeout: Option<u64>,
    /// Seconds for the whole `trimtest run`; past it the running command is killed and the rest are not
    /// started, so their tests count as failed. `--total-timeout` overrides it. Unset or 0 = no limit.
    #[serde(default)]
    pub total_timeout: Option<u64>,
    /// How many directory levels deep project markers are searched for (default 6).
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// Explicit projects, for layouts marker detection cannot see.
    #[serde(default)]
    pub project: Vec<Project>,
    /// Which tests Playwright runs, for a `playwright.config.*` that trimtest cannot read because it computes
    /// `testDir`, `testMatch` or `projects` (from `process.env`, say).
    #[serde(default)]
    pub playwright: Playwright,
    /// C and C++ projects built with CMake.
    #[serde(default)]
    pub cmake: Cmake,
}

/// `[cmake]`: where the build of a CMake project is.
#[derive(Debug, Default, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cmake {
    /// The configured build directory (repo-relative or absolute) that says what each test is built from, and in which
    /// `trimtest run` builds and tests. Unset = `build`, or the configured directory found in the project.
    #[serde(default)]
    pub build_dir: Option<String>,
}

/// `[playwright]`: state what an unreadable Playwright config resolves to, so the runner stops being
/// uncertain. Only a config trimtest cannot read is replaced; a readable one is still read.
#[derive(Debug, Default, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Playwright {
    /// Repo-relative directory the specs live in. Unset = the config's own directory.
    #[serde(default)]
    pub test_dir: Option<String>,
    /// Globs of spec files, like Playwright's `testMatch`. Unset = Playwright's default naming rule
    /// (`*.spec.*`, `*.test.*`). Declaring `test_dir` or `test_match` is what makes the set known.
    #[serde(default)]
    pub test_match: Vec<String>,
    /// Globs of files Playwright leaves out, like `testIgnore`.
    #[serde(default)]
    pub test_ignore: Vec<String>,
    /// Globs of files where Playwright's static import graph stops. A change to a matching file selects no spec
    /// through imports, and a spec does not depend on every file because of what such a file imports: `[map]` is
    /// the link to them. A spec that itself starts processes or imports a computed path, or does so through a file
    /// that does not match, still depends on matching files. Tests of other runners keep the full graph.
    #[serde(default)]
    pub stop_at: Vec<String>,
    /// Globs of files whose functions matter one by one. A spec measured by `record --coverage` is selected for a
    /// change to a matching file only when it ran a changed function, in its own process or in the browser, instead of
    /// whenever it loaded the file: one import of a package's index loads every file behind it. Code that only a
    /// server runs is not seen, so link a matching file that a server runs to its specs with `[map]`.
    #[serde(default)]
    pub by_function: Vec<String>,
}

impl Playwright {
    /// Has the owner stated the set?
    pub fn declared(&self) -> bool {
        self.test_dir.is_some() || !self.test_match.is_empty()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum OnUnobserved {
    #[default]
    Warn,
    Full,
}

/// The `[[project]] kind` values the adapters recognise.
pub const PROJECT_KINDS: &[&str] =
    &["python", "js", "rust", "go", "dart", "jvm", "swift", "zig", "meson", "ruby", "php", "dotnet", "elixir", "sql", "shell", "cmake", "patrol", "maestro", "detox", "android-instrumented"];

/// `[[project]]`: force an adapter of `kind` at `dir`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct Project {
    /// `python`, `js`, `rust`, `go`, `dart`, `jvm`, `swift`, `zig`, `meson`, `ruby`, `php`, `dotnet`, `elixir`, `sql`, `shell` or `cmake` (plus `patrol`, `maestro`, `detox`, `android-instrumented`).
    pub kind: String,
    pub dir: String,
}

fn yes() -> bool {
    true
}

/// The JSON Schema of `trimtest.toml`, generated from [`Config`] so it cannot drift from the parser.
pub fn json_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Config)).expect("a schema is JSON")
}

impl Default for Config {
    fn default() -> Config {
        Config {
            timeout: None,
            total_timeout: None,
            on_unobserved: OnUnobserved::Warn,
            unobserved_exclude: Vec::new(),
            unskippable: Vec::new(),
            run_full_on_default_branch: false,
            max_depth: None,
            project: Vec::new(),
            playwright: Playwright::default(),
            cmake: Cmake::default(),
            full_run: FullRun::default(),
            flaky: Flaky::default(),
            cache: CacheCfg::default(),
            map: BTreeMap::new(),
            ignore: Vec::new(),
            exclude_projects: Vec::new(),
            respect_gitignore: true,
            tests: Vec::new(),
            runner: BTreeMap::new(),
            import_roots: Vec::new(),
        }
    }
}

/// `[full_run]`: files that force a full run.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FullRun {
    /// Extra globs that force a full run of the project when they change.
    #[serde(default)]
    pub extra: Vec<String>,
    /// Built-in cross-cutting triggers (CI config, Dockerfile, docker-compose, `.env*`, Makefile, tox.ini,
    /// lockfiles and manifests, ...) that force a full run for every language. Default true; false turns them all off.
    #[serde(default = "default_true")]
    pub defaults: bool,
    /// Changed files matching one of these globs never fire a built-in trigger, for example `["Dockerfile*"]`.
    /// `extra` and each language's own triggers are unaffected.
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// `[flaky]`: retry failing test units and quarantine known-flaky ones. Off by default.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Flaky {
    /// Re-run a failing test unit alone up to this many times. One that then passes is reported as FLAKY and
    /// counts as passed; one that fails every attempt is a real failure. `--retries` overrides it. 0 = off.
    #[serde(default)]
    pub retries: u32,
    /// Globs of test units whose failures do not fail the run. They are still selected and run, and a failure
    /// is printed as a QUARANTINED FAILURE. Not applied by `trimtest verify`.
    #[serde(default)]
    pub quarantine: Vec<String>,
    /// Suggest (never apply) quarantining a test once it has passed only after a retry this many times.
    #[serde(default)]
    pub quarantine_after: Option<u32>,
}

/// `[cache]`: remembering passes across runs (see `result_cache`). Off by default.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CacheCfg {
    /// Skip a test unit that already passed under the same inputs (its test file, every file it executed and every
    /// file the static graph reaches from them, and its runner command). Only a test selected by its own recording is
    /// skipped; one also picked by a `[map]` rule, a directory or name rule or a static edge always runs. Failures are
    /// never remembered or skipped, and an unknown input always runs. `run --reuse-results` also enables it. Never applies to `--full`.
    #[serde(default)]
    pub reuse_results: bool,
}

fn default_true() -> bool {
    true
}

/// Files that change how every test runs, whatever the language: CI, containers, environment, task runners and
/// dependency manifests. A change to one is a full-run trigger for each project it can apply to. A glob without a
/// `/` matches the file name at any depth (see `glob::matches`).
pub const DEFAULT_FULL_RUN: &[&str] = &[
    "**/.github/workflows/**",
    "**/.github/actions/**",
    ".gitlab-ci.yml",
    ".gitlab-ci.yaml",
    ".gitlab/**",
    ".circleci/**",
    ".buildkite/**",
    ".travis.yml",
    "azure-pipelines.yml",
    "azure-pipelines.yaml",
    "bitbucket-pipelines.yml",
    "Jenkinsfile",
    ".drone.yml",
    "cloudbuild.yaml",
    "cloudbuild.yml",
    "Dockerfile",
    "Dockerfile.*",
    "*.dockerfile",
    ".dockerignore",
    "docker-compose*.yml",
    "docker-compose*.yaml",
    "compose.yml",
    "compose.yaml",
    ".env",
    ".env.*",
    "*.env",
    "Makefile",
    "makefile",
    "GNUmakefile",
    "justfile",
    "Justfile",
    "Taskfile.yml",
    "Taskfile.yaml",
    "tox.ini",
    "noxfile.py",
    "Procfile",
    "package.json",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "bun.lockb",
    "bun.lock",
    ".npmrc",
    ".nvmrc",
    ".node-version",
    "go.mod",
    "go.sum",
    "go.work",
    "go.work.sum",
    "Gemfile",
    "Gemfile.lock",
    "*.gemspec",
    ".ruby-version",
    ".tool-versions",
    "requirements*.txt",
    "constraints*.txt",
    "pyproject.toml",
    "setup.cfg",
    "setup.py",
    "Pipfile",
    "Pipfile.lock",
    "poetry.lock",
    "uv.lock",
    ".python-version",
    "composer.json",
    "composer.lock",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "gradle.properties",
    "mix.exs",
    "mix.lock",
    "Package.swift",
    "Package.resolved",
    "pubspec.yaml",
    "pubspec.lock",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain",
    "rust-toolchain.toml",
    "**/.cargo/config",
    "**/.cargo/config.toml",
    "tsconfig*.json",
    "jsconfig*.json",
    "Containerfile",
    "Containerfile.*",
    "*.mk",
    "CMakeLists.txt",
    "*.proto",
    "buf.yaml",
    "buf.*.yaml",
    "pytest.ini",
    "WORKSPACE",
    "WORKSPACE.bazel",
    "MODULE.bazel",
    "BUILD",
    "BUILD.bazel",
    "*.bzl",
    ".bazelrc",
    "Earthfile",
    "trimtest.toml",
];

impl FullRun {
    /// Does a built-in cross-cutting trigger fire for this changed path? (`exclude` globs are validated at load.)
    pub fn default_hit(&self, path: &str) -> bool {
        self.defaults && DEFAULT_FULL_RUN.iter().any(|g| crate::glob::matches_ignoring_case(g, path)) && !self.exclude.iter().any(|g| crate::glob::matches_ignoring_case(g, path))
    }
}

impl Default for FullRun {
    fn default() -> Self {
        FullRun { extra: Vec::new(), defaults: true, exclude: Vec::new() }
    }
}

impl Config {
    pub fn load(root: &Path) -> anyhow::Result<Config> {
        let p = root.join("trimtest.toml");
        if !p.exists() {
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(&p)?;
        let mut cfg: Config = toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        cfg.normalize_separators(cfg!(windows));
        cfg.validate().map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        Ok(cfg)
    }

    /// Whether trimtest.toml sets this top-level key, even to its default value.
    pub fn sets(root: &Path, key: &str) -> bool {
        let text = std::fs::read_to_string(root.join("trimtest.toml")).unwrap_or_default();
        toml::from_str::<toml::Table>(&text).is_ok_and(|t| t.contains_key(key))
    }

    /// Paths and globs in the config use `/` as the separator. On Windows people write `\`, which a glob
    /// would read as an escape, so convert it there. On Unix `\` in a glob is a real escape (`\[`) and is
    /// kept. `[[project]] dir` is a plain directory and is converted everywhere.
    pub fn normalize_separators(&mut self, windows: bool) {
        let fix = |s: &mut String| *s = s.replace('\\', "/");
        for p in &mut self.project {
            fix(&mut p.dir);
        }
        for d in &mut self.import_roots {
            fix(d);
        }
        if windows {
            for g in self
                .full_run
                .extra
                .iter_mut()
                .chain(self.full_run.exclude.iter_mut())
                .chain(self.flaky.quarantine.iter_mut())
                .chain(self.ignore.iter_mut())
                .chain(self.exclude_projects.iter_mut())
                .chain(self.tests.iter_mut())
                .chain(self.unskippable.iter_mut())
                .chain(self.unobserved_exclude.iter_mut())
                .chain(self.playwright.test_match.iter_mut())
                .chain(self.playwright.test_ignore.iter_mut())
                .chain(self.playwright.stop_at.iter_mut())
                .chain(self.playwright.by_function.iter_mut())
            {
                fix(g);
            }
            if let Some(d) = &mut self.playwright.test_dir {
                fix(d);
            }
            self.map = std::mem::take(&mut self.map)
                .into_iter()
                .map(|(k, mut v)| {
                    v.iter_mut().for_each(fix);
                    (k.replace('\\', "/"), v)
                })
                .collect();
        }
    }

    /// Does `exclude_projects` leave the project with this name out?
    pub fn excludes_project(&self, name: &str) -> bool {
        self.exclude_projects.iter().any(|g| crate::glob::matches_name(g, name))
    }

    /// Reject bad globs up front instead of silently matching nothing.
    pub fn validate(&self) -> Result<(), String> {
        for p in &self.project {
            if !PROJECT_KINDS.contains(&p.kind.as_str()) {
                return Err(format!("[[project]] kind `{}` is not recognised ({})", p.kind, PROJECT_KINDS.join(", ")));
            }
        }
        let globs = self
            .flaky
            .quarantine
            .iter()
            .chain(self.full_run.extra.iter())
            .chain(self.full_run.exclude.iter())
            .chain(self.ignore.iter())
            .chain(self.exclude_projects.iter())
            .chain(self.unobserved_exclude.iter())
            .chain(self.tests.iter())
            .chain(self.unskippable.iter())
            .chain(self.playwright.stop_at.iter())
            .chain(self.playwright.by_function.iter())
            .chain(self.map.keys())
            .chain(self.map.values().flatten());
        for g in globs {
            crate::glob::validate(g)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> anyhow::Result<Config> {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("trimtest.toml"), text).unwrap();
        Config::load(d.path())
    }

    #[test]
    fn windows_style_separators_in_the_config_are_converted_only_where_they_are_not_escapes() {
        let text = "ignore = ['vendor\\**']\nimport_roots = ['src\\lib']\n[map]\n'api\\**' = ['web\\e2e\\**']\n[[project]]\nkind = 'python'\ndir = 'svc\\api'\n";
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("trimtest.toml"), text).unwrap();
        let mut c: Config = toml::from_str(text).unwrap();
        c.normalize_separators(true);
        assert_eq!(c.ignore, ["vendor/**"]);
        assert_eq!(c.map.get("api/**").map(|v| v.as_slice()), Some(&["web/e2e/**".to_string()][..]));
        assert_eq!(c.project[0].dir, "svc/api");
        assert_eq!(c.import_roots, ["src/lib"]);
        // On Unix a backslash in a glob stays an escape, but directories are still normalised.
        let mut u: Config = toml::from_str(text).unwrap();
        u.normalize_separators(false);
        assert_eq!(u.ignore, ["vendor\\**"]);
        assert_eq!(u.project[0].dir, "svc/api");
    }

    #[test]
    fn full_run_defaults_are_on_and_exclude_is_validated() {
        let c = load("").unwrap();
        assert!(c.full_run.default_hit(".github/workflows/ci.yml") && c.full_run.default_hit("svc/Dockerfile.dev") && !c.full_run.default_hit("src/app.py"));
        let c = load("[full_run]\ndefaults = false\n").unwrap();
        assert!(!c.full_run.default_hit("Makefile"));
        let c = load("[full_run]\nexclude = [\"Dockerfile*\"]\n").unwrap();
        assert!(!c.full_run.default_hit("Dockerfile") && c.full_run.default_hit("Makefile"));
        assert!(load("[full_run]\nexclude = [\"a/[b\"]\n").is_err(), "a bad exclude glob is an error, never a silent skip");
    }

    #[test]
    fn default_triggers_cover_toolchain_build_and_schema_files_in_any_case() {
        let c = load("").unwrap();
        for f in [
            "rust-toolchain.toml",
            "crates/a/.cargo/config.toml",
            ".cargo/config",
            "web/tsconfig.base.json",
            "tsconfig.json",
            "Containerfile",
            "rules.mk",
            "CMakeLists.txt",
            "api/v1/x.proto",
            "buf.gen.yaml",
            "pytest.ini",
            "WORKSPACE",
            "BUILD.bazel",
            "Earthfile",
            "trimtest.toml",
            "svc/.github/workflows/ci.yml",
            "dockerfile",
            "MAKEFILE",
            "docs/DOCKERFILE.dev",
            "Cargo.LOCK",
        ] {
            assert!(c.full_run.default_hit(f), "{f} must force a full run");
        }
        assert!(!c.full_run.default_hit("src/app.py") && !c.full_run.default_hit("README.md"));
        let c = load("[full_run]\nexclude = [\"dockerfile*\"]\n").unwrap();
        assert!(!c.full_run.default_hit("Dockerfile"), "exclude is case-insensitive too");
    }

    #[test]
    fn an_unknown_project_kind_is_an_error() {
        let e = load("[[project]]\nkind = \"pyhton\"\ndir = \"svc\"\n").unwrap_err().to_string();
        assert!(e.contains("pyhton") && e.contains("python"), "{e}");
        for kind in PROJECT_KINDS {
            assert!(load(&format!("[[project]]\nkind = \"{kind}\"\ndir = \"svc\"\n")).is_ok(), "{kind}");
        }
    }

    #[test]
    fn windows_separators_are_converted_in_unobserved_exclude_and_playwright() {
        let text = "unobserved_exclude = ['skills\\**']\n[playwright]\ntest_dir = 'web\\e2e'\ntest_match = ['web\\e2e\\**\\*.spec.ts']\ntest_ignore = ['web\\e2e\\skip\\**']\n";
        let mut c: Config = toml::from_str(text).unwrap();
        c.normalize_separators(true);
        assert_eq!(c.unobserved_exclude, ["skills/**"]);
        assert_eq!(c.playwright.test_dir.as_deref(), Some("web/e2e"));
        assert_eq!(c.playwright.test_match, ["web/e2e/**/*.spec.ts"]);
        assert_eq!(c.playwright.test_ignore, ["web/e2e/skip/**"]);
    }

    #[test]
    fn playwright_stop_at_is_validated_normalised_and_declares_nothing() {
        let c = load("[playwright]\nstop_at = [\"lib/**\"]\n").unwrap();
        assert_eq!(c.playwright.stop_at, ["lib/**"]);
        assert!(!c.playwright.declared(), "stop_at says nothing about which files are specs");
        assert!(load("[playwright]\nstop_at = [\"a/[b\"]\n").is_err());
        let mut w: Config = toml::from_str("[playwright]\nstop_at = ['web\\lib\\**']\n").unwrap();
        w.normalize_separators(true);
        assert_eq!(w.playwright.stop_at, ["web/lib/**"]);
    }

    #[test]
    fn flaky_table_defaults_off_and_quarantine_globs_are_validated() {
        let c = load("").unwrap();
        assert_eq!((c.flaky.retries, c.flaky.quarantine.len(), c.flaky.quarantine_after), (0, 0, None));
        let c = load("[flaky]\nretries = 2\nquarantine = [\"e2e/**\"]\nquarantine_after = 3\n").unwrap();
        assert_eq!((c.flaky.retries, c.flaky.quarantine, c.flaky.quarantine_after), (2, vec!["e2e/**".to_string()], Some(3)));
        assert!(load("[flaky]\nquarantine = [\"a/[b\"]\n").is_err());
        assert!(load("[flaky]\nretry = 1\n").is_err());
    }

    #[test]
    fn unskippable_and_default_branch_keys_parse_and_validate() {
        let c = load("").unwrap();
        assert!(c.unskippable.is_empty() && !c.run_full_on_default_branch);
        let c = load("unskippable = [\"tests/e2e/**\", \"test_billing.py\"]\nrun_full_on_default_branch = true\n").unwrap();
        assert_eq!(c.unskippable, vec!["tests/e2e/**".to_string(), "test_billing.py".to_string()]);
        assert!(c.run_full_on_default_branch);
        assert!(load("unskippable = [\"a[\"]\n").is_err(), "a bad unskippable glob is an error");
        assert!(load("run_full_on_default_branch = \"yes\"\n").is_err());
    }

    #[test]
    fn missing_file_means_defaults() {
        let d = tempfile::tempdir().unwrap();
        let c = Config::load(d.path()).unwrap();
        assert!(c.respect_gitignore && c.ignore.is_empty() && c.on_unobserved == OnUnobserved::Warn);
        assert!(c.timeout.is_none() && c.total_timeout.is_none());
    }

    /// Documents the current default. Changing it to `full` is an owner decision: update the docs
    /// (reference/config, concepts/safety-rules, trust/limits) and the `trimtest init` template with it.
    #[test]
    fn on_unobserved_defaults_to_warn_and_full_is_opt_in() {
        assert_eq!(Config::default().on_unobserved, OnUnobserved::Warn);
        assert_eq!(load("").unwrap().on_unobserved, OnUnobserved::Warn);
        assert_eq!(load("on_unobserved = \"warn\"\n").unwrap().on_unobserved, OnUnobserved::Warn);
        assert_eq!(load("on_unobserved = \"full\"\n").unwrap().on_unobserved, OnUnobserved::Full);
    }

    #[test]
    fn unobserved_exclude_defaults_empty_parses_and_validates() {
        assert!(Config::default().unobserved_exclude.is_empty());
        assert!(load("").unwrap().unobserved_exclude.is_empty());
        let c = load("unobserved_exclude = [\"skills/**\", \"SKILL.md\"]\n").unwrap();
        assert_eq!(c.unobserved_exclude, vec!["skills/**".to_string(), "SKILL.md".to_string()]);
        assert!(load("unobserved_exclude = [\"a[\"]\n").is_err(), "bad globs are rejected like `ignore`");
    }

    #[test]
    fn exclude_projects_defaults_empty_parses_and_validates() {
        assert!(!load("").unwrap().excludes_project("gradle@android"));
        let c = load("exclude_projects = [\"gradle@android\", \"xcode@ios/*\"]\n").unwrap();
        assert!(c.excludes_project("gradle@android") && c.excludes_project("xcode@ios/Runner.xcodeproj"));
        assert!(!c.excludes_project("gradle@android/app") && !c.excludes_project("gradle"));
        assert!(load("exclude_projects = [\"a[\"]\n").is_err());
        let mut w: Config = toml::from_str("exclude_projects = ['xcode@ios\\*']\n").unwrap();
        w.normalize_separators(true);
        assert_eq!(w.exclude_projects, ["xcode@ios/*"]);
    }

    #[test]
    fn unknown_keys_and_bad_globs_name_the_file() {
        let e = load("bogus = 1\n").unwrap_err().to_string();
        assert!(e.contains("trimtest.toml") && e.contains("bogus"), "{e}");
        let e = load("ignore = [\"a[\"]\n").unwrap_err().to_string();
        assert!(e.contains("trimtest.toml"), "{e}");
        assert!(load("[full_run]\nextras = []\n").is_err());
    }

    #[test]
    fn full_config_parses() {
        let c = load("ignore = [\"vendor/**\"]\non_unobserved = \"full\"\nmax_depth = 9\n[runner]\npython = \"uv run\"\n[[project]]\nkind = \"go\"\ndir = \"svc\"\n[map]\n\"api/**\" = [\"e2e/**\"]\n")
            .unwrap();
        assert_eq!((c.max_depth, c.on_unobserved, c.project.len()), (Some(9), OnUnobserved::Full, 1));
        assert_eq!(c.runner["python"], "uv run");
        assert_eq!(c.map["api/**"], vec!["e2e/**".to_string()]);
    }
}
