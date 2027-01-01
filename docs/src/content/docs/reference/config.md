---
title: trimtest.toml
description: Every trimtest.toml key, with its type, default and effect, plus the JSON Schema for editors and agents.
---

`trimtest init` writes a commented `trimtest.toml`. All keys are optional, unknown keys are errors, and top-level
keys must come before the first `[table]`. Validate with `trimtest check`; errors name the file and the key.

A JSON Schema is published at [`/schema/trimtest.schema.json`](/schema/trimtest.schema.json). For editors with the
Even Better TOML extension, add `#:schema https://trimtest.dev/schema/trimtest.schema.json` as the first
line of the file.

| Key | Meaning |
|---|---|
| `ignore = [globs]` | files that are never tracked |
| `exclude_projects = [globs]` | projects to leave out, by the names `trimtest detect` prints (see [below](#the-exclude_projects-key)) |
| `tests = [globs]` | extra files that are tests, in **every** adapter that tracks them (see [below](#the-tests-key)) |
| `import_roots = [dirs]` | extra Python import roots |
| `respect_gitignore = false` | also track gitignored files |
| `on_unobserved = "full"` | what to do with a changed file no test is known to reach: `"warn"` (the default) lists it and runs only the selected tests, `"full"` runs everything. It also applies when some projects already run in full: those keep their reason, and every other one reports `strict: not known to affect any test:` with the files |
| `unobserved_exclude = [globs]` | changed files acknowledged as not test input (agent skills, examples): never reported as `unobserved`, so they never force a strict full run nor `select --exit-code` 3. They stay listed in `changed`, and a test that reaches one still runs; unlike `ignore`, tracking is not turned off |
| `unskippable = [globs]` | test units (by path) that always run, whatever changed, like a test that failed last run. Each is reported with the reason `unskippable`. Use it for tests with external calls or shared state that no import edge traces. A glob that matches no test is ignored |
| `run_full_on_default_branch = true` | on the repository's default branch, run the whole suite, with the reason `default branch (run_full_on_default_branch)`. The default branch is `origin/HEAD` when git knows it, otherwise `main` or `master`; a detached HEAD (a PR merge ref) is never the default branch. Default `false` |
| `timeout = secs` | kill a runner command that runs longer (and its descendants); its tests count as failed. `run --timeout` overrides; 0 = no limit |
| `total_timeout = secs` | stop the whole run after this long: the running command is killed (with its descendants), the rest are not started, and their tests count as failed. `run --total-timeout` overrides; 0 = no limit |
| `max_depth = n` | how deep project markers are searched (default 6; Python and Android device test files without it, 12) |
| `[full_run] extra = [globs]` | files that force a full run |
| `[full_run] defaults = false` | turn off the built-in cross-cutting triggers (CI config, Dockerfile, docker-compose, `.env*`, Makefile, tox.ini, lockfiles and manifests); default `true` |
| `[full_run] exclude = [globs]` | changed files that never fire a built-in trigger (`extra` and each language's own triggers are unaffected) |
| `[flaky] retries = n` | re-run a failing test unit alone up to `n` times; one that then passes is reported as FLAKY and counts as passed. `run --retries` overrides; default 0 = off |
| `[flaky] quarantine = [globs]` | test units whose failures do not fail the run (they still run, and are printed as QUARANTINED FAILURE). Ignored by `verify` |
| `[flaky] quarantine_after = n` | print a suggestion to quarantine a test once it has passed only after a retry `n` times (never edits the config) |
| `[map] "api/**" = ["web/e2e/**"]` | changed glob → test globs (suites with no import link) |
| `[runner] python = "uv run"` | command prefix per runner (`python`, `js`, `jest`, `vitest`, `playwright`, `sql`, ...); detected from lockfiles otherwise; for JavaScript tools the package manager declared in `package.json` (`packageManager`, `devEngines.packageManager`) comes before the lockfile, and one trimtest does not know runs them with `npx`. `swift` replaces `swift test` itself, e.g. `"swift test --build-system swiftbuild --parallel"` |
| `[playwright] test_dir`, `test_match`, `test_ignore` | what a `playwright.config.*` resolves to when it computes `testDir`, `testMatch` or `projects` (from `process.env`, say) and trimtest cannot read it. With it the runner is no longer uncertain and changes narrow normally. Only an unreadable config is replaced; a glob trimtest cannot use keeps it uncertain; a change to the config file still runs everything it configures |
| `[playwright] stop_at = ["lib/**", "app/**"]` | where the static import graph stops for Playwright. A change to a matching file selects no spec through imports, and a spec does not depend on every file because of code behind a matching file (app code that imports `child_process`, say). Link those files to their specs with `[map]`: trimtest will not do it for you, and one without a rule is reported as unobserved for Playwright (`--strict` runs everything). A spec that starts processes itself or through a helper that does not match, or has a computed `import()` of its own, is still selected for matching files. Edited specs, helpers that do not match, files a recording saw the browser execute and the other runners are unaffected; specs are measured again after `stop_at` changes |
| `[playwright] by_function = ["packages/shared/**"]` | files whose functions count one by one for specs measured by `record --coverage`. A change selects a spec that ran a changed function, in its own process or in the browser, instead of every spec that loaded the file ([when to use it](/languages/javascript/#one-import-loads-the-whole-package)). What only a server runs is not seen: link such files to their specs with `[map]`. Specs are measured again after it changes |
| `[cmake] build_dir = "out/debug"` | the configured CMake build directory that says what each C or C++ test is built from, and in which `run` builds and tests. Default: `build`, or a configured directory found in the project ([C and C++](/languages/cpp/)) |
| `[[project]] kind = "python"`, `dir = "svc"` | force a project the markers cannot find |

## Example

```toml
#:schema https://trimtest.dev/schema/trimtest.schema.json
ignore = ["vendor/**", "examples/**"]
on_unobserved = "full"
unobserved_exclude = ["skills/**"]
timeout = 600
total_timeout = 1800

[full_run]
extra = ["config/*.yml"]

unskippable = ["tests/e2e/**"]
run_full_on_default_branch = true

[map]
"api/**" = ["web/e2e/**"]

[runner]
python = "uv run"
```

## The `exclude_projects` key

`ignore` stops trimtest from tracking files, but a marker file in an ignored folder still makes a project, listed with
0 files and 0 tests. Leave such projects out by name:

```toml
ignore = ["android/**", "ios/**", "macos/**"]
exclude_projects = ["gradle@android", "ruby@android", "ruby@ios", "xcode@ios/*", "xcode@macos/*"]
```

- A pattern must match the whole name, and `*` also matches `/`: `*@android` leaves out every project whose root is
  `android`, and `xcode@*` every Xcode project in a subfolder.
- It applies to every command, not only to `detect` and `check`: **the tests of an excluded project never run**, not
  even with `--full`.
- A changed file that only an excluded project tracks is reported as unobserved, so with `on_unobserved = "full"` it
  runs everything else. Add the folder to `ignore` or `unobserved_exclude` if no other project needs it.
- `trimtest check` warns about an entry that matches no project.

## The `tests` key

`tests` is global, not per project. A matching file counts as a test in each adapter that tracks it, so in a
monorepo where several JavaScript projects import one shared package, a glob that matches files there makes each of
those adapters list and run them. Write globs as narrowly as you can (`apps/web/checks/**`, not `**/*.check.ts`),
and prefer the runner's own `include` / `testMatch`, which stays inside its project.

How each adapter finds tests without it is described in
[JavaScript and TypeScript](/languages/javascript/#which-files-are-tests).

## Notes

- Built-in full-run triggers: besides each language's own (`Cargo.lock`, `conftest.py` scope, ...), a change to CI
  config (`.github/workflows/**`, `.gitlab-ci.yml`, `.circleci/**`, `Jenkinsfile`, ...), a `Dockerfile*` or
  `docker-compose*`, an `.env*` file, a `Makefile`/`justfile`/`tox.ini`, or a dependency manifest or lockfile
  (`package.json`, `go.mod`, `Gemfile.lock`, `pyproject.toml`, `pom.xml`, ...) runs every test of each project it applies to.
  One inside a project applies to that project; one outside every project (a root `Dockerfile` in a monorepo with no root project) applies to all. A CI folder (`.github/`, `.gitlab/`,
  `.circleci/`, `.buildkite/`) applies to every project beside or below it, root project or not.
  Use `defaults = false` or `exclude` if your tests do not depend on such a file.

- A project nested under another is its own project unless it is a workspace member of it; see
  [Monorepos](/guides/monorepos/).
- Globs are validated when the config loads.
