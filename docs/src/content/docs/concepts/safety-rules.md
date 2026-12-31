---
title: Safety rules and when everything runs
description: The cases where trimtest runs the whole suite for a project instead of guessing which tests a change affects.
---

trimtest runs the whole suite (per project) instead of guessing when it cannot trace a change:

- **No baseline recorded yet.**
- **A full-run trigger changed:** a lockfile, a build config, a CI, Docker, `.env` or Makefile-style file (the built-in
  cross-cutting list, see `[full_run] defaults` / `exclude`), or a file matched by `[full_run] extra`.
- **A tracked path git reports is not a source file trimtest parses:** a submodule bump, an ignored path.
- **`--strict` or `on_unobserved = "full"`** and a change that no test is known to reach.
- **The default branch, when `run_full_on_default_branch = true`.** Every test runs, whatever changed. The reason is
  `default branch (run_full_on_default_branch)`. The default branch is `origin/HEAD` when git knows it, otherwise
  `main` or `master`. Off by default.
- **A tracked file was deleted that no test is known to depend on.** It can still break the build, for example a
  Cargo `[[bench]]` target.

A project with no tests runs nothing.

## Always-run tests

- New tests and tests that failed last time always run, ahead of the rest.
- Tests matching `unskippable = [globs]` in `trimtest.toml` always run too, even when nothing they reach changed. Use
  this for tests with external calls or shared state that no import edge can trace. Each is reported with the reason
  `unskippable`. Soundness is unaffected: it only adds tests.
- When a run is narrowed (`--project`, `--shard`) the failures from the parts you did not run are kept for next time.

## Fixtures and other non-code files

A data file is linked to a test that names it, that loads its directory (`transcripts/`), that builds its path from a
directory and a name, or that matches it with a glob (`transcripts/*.json`). A changed file under a directory that
holds test sources selects those tests unless a more specific match applies, or `unobserved_exclude` lists the file. A match that may be chance (a name inside
a longer one, a glob with no directory such as `*.json`, or a path behind a prefix such as `{root}/` or `../`) runs the
test, but does not count as tracing the file.

## Unobserved changes

A changed file that nothing is known to depend on is reported as `unobserved`. By default that is a warning; set
`on_unobserved = "full"` (or pass `--strict`) to run everything instead. Under the default, such a change selects
nothing by itself, so it can under-select: `select --json` reports it as `uncertain`, `select --exit-code`
exits `3` when nothing else is selected, and a passing `run` exits `3` too, so a CI job does not go green on a change it
could not trace. The selected tests still run. `run --dry-run` exits `0` in that case, because nothing runs, so there is
no pass to doubt.
A file that end-to-end tests drive through a running app (Playwright, Cypress, Detox, ...) is also `unobserved` when some
tests reach it but others were not selected and may use it:
[nothing links those to the app](/languages/javascript/#playwright).
A narrowed run (`--project`, `--shard`) covers only part of the tree. An untraced change that a selected project runs
in full is covered by that run. With `--project`, a change that a project you did not select reaches (through its
tests, a `[map]` rule, or a file its tests name) or owns is out of the run's scope and is not reported; any other
untraced change, such as a shared data file or workflow no project owns or reaches, still exits `3`.

Files you know are not test input (agent skills, examples, ...) can be acknowledged with
`unobserved_exclude = [globs]` in `trimtest.toml`: matching changes are never reported as `unobserved` — no
warning, no strict full run, no exit 3 — but stay listed in `changed`, and a test reaching one still runs. See
[the config reference](/reference/config/).

## Why it is built this way

A missed failure costs far more than a slightly larger test run. Every rule above favours running more. The
[soundness bench](/trust/soundness/) mutates real open-source projects to check that this holds.
