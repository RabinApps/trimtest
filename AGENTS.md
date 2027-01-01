# Working on trimtest

Rust workspace: `trimtest-core` (selection, fingerprints, map, config), `trimtest-graph` (tree-sitter units),
`trimtest-adapters` (per-language adapters), `trimtest-cli` (the `trimtest` binary). Docs site in `docs/` (Astro Starlight).
`fuzz/` holds fuzz targets for what trimtest reads; it needs a nightly compiler and only runs in `fuzz-nightly` (see its README).

Before planning any task, run through the "Hard-won lessons" checklist below.

## Before you finish

- Run `cargo fmt --all` before every commit, and check it with `cargo fmt --all --check`. CI's `fmt` job runs that
  check and fails the whole PR on any diff, so an unformatted commit is a failed run.
- `cargo test --workspace` and `cargo clippy --workspace` must be clean.
- Every fix needs a regression test, written to fail first.
- Soundness comes first: a change trimtest traces always selects at least the tests that reach it. A changed file
  no test is known to reach is reported as unobserved: by default (`on_unobserved = "warn"` in `trimtest.toml`) it
  only warns and the selected tests run; under `--strict` or `on_unobserved = "full"` the whole suite runs. The
  default stays `warn` on purpose, so a PR does not run files trimtest does not care about.
  `python3 bench/bench.py <repo> [--coverage]` checks for misses; the target is zero.
- The docs CLI page is generated from the binary. After changing a flag or its help text run
  `cd docs && npm run gen:cli` and commit the result.
- Changelog entries go in a new file under `changelog.d/` (see its README), not in `CHANGELOG.md`.
- Some pages under `docs/src/content/docs` are generated, and CI fails if they are stale. Edit the source, not the
  page: `trust/changelog.md` comes from the root `CHANGELOG.md` (`docs/scripts/sync.mjs`), which only changes at
  release, and `trimfuzz/*.md` (not `overview.md`) comes from `trimfuzz/README.md` (`docs/src/lib/trimfuzz.mjs`). After
  changing docs or that README, run `cd docs && npm run build` and commit what it rewrites.
- Tests that need real tools skip themselves when the tool is missing: `TRIMTEST_JEST_DIR`,
  `TRIMTEST_PLAYWRIGHT_DIR`, `TRIMTEST_GRADLE_BIN`, `TRIMTEST_DART_BIN`, `TRIMTEST_FLUTTER_BIN`,
  `TRIMTEST_SWIFT_BIN`, `TRIMTEST_MOCHA_DIR`, `TRIMTEST_BUN_BIN`, `TRIMTEST_DENO_BIN`, `TRIMTEST_NOSE2_DIR`,
  `TRIMTEST_BEHAVE_DIR`, `TRIMTEST_PATROL_BIN`, `TRIMTEST_RUBY_BIN`, `TRIMTEST_PHP_BIN`, `TRIMTEST_PHPUNIT_PHAR`,
  `TRIMTEST_DOTNET_BIN`, `TRIMTEST_MIX_BIN`, `TRIMTEST_PSQL_BIN`, `TRIMTEST_PGPROVE_BIN` (both also need a reachable database through the `PG*` variables; the pgTAP tests also need the `pgtap` extension available).

## Pushing and pull requests

- Batch fixes and push once. Every push to a pull request restarts CI and cancels the run in progress.
- Open the pull request as a draft while you expect more pushes: a draft skips the macOS, Windows and
  `real-tools` jobs. Mark it ready for review when the work is done.
- CI runs Linux and Windows jobs on GitHub's own runners and macOS jobs on the self-hosted `kinhin-xcode` Macs. A fork's
  pull request must never reach a self-hosted runner: the repository is public, so it can run any code.
- Do not merge until the run for the latest commit has finished green. Skipped jobs on a draft are not a pass.
- For a UI change, include a screenshot of the result in the pull request description.
- For a CLI command change, include test output (or command output) as proof in the pull request description.

## Using trimtest in another repository

See https://trimtest.dev/agents/for-ai-agents/ (and `/llms.txt`).

## Hard-won lessons (check before planning)

Distilled from PR #37's repeated review/CI cycles. Apply to any task.

### Verify the environment, don't assume it
- Probe the actual CI/container image; don't infer from a recycled worker that had tools left behind (fresh pool images had no apt/compiler, so the apt guard failed with Permission denied).
- Check `--help`/usage before chaining flags through nested shells (`python3 -m tarfile` has no `-C`).
- Use absolute paths in containers/scripts; a relative `cp` extracted the main checkout's stale `ci.yml` instead of the worktree's.

### Test in conditions as bare as production
- Validate bootstraps in a pristine container/uid, not a polluted one with tools already installed; a pre-populated env masks missing-tool failures.
- Write test inputs via files/heredocs, not nested `printf` quoting that mangles programs/strings.

### Adversarially review your own fix
- After each fix, enumerate what it does NOT handle and test those cases before submitting; PR #37's pattern was fix → new edge found by reviewer (Go module fall-through accepting non-Go files; `GOWORK=<path>` vs only `=off`; Kotlin raw strings/string templates in comment strippers; Kotest semicolon imports; Spring context deps on abstract bases; `@Named` on injection points vs class headers).
- Widen rather than narrow when uncertain: if tracing a traced change fails, run more tests, never fewer. An untraced changed file follows `on_unobserved` (see "Before you finish").

### Shell/GitHub CLI hygiene
- Write commit messages to a file (`git commit -F <file>`); inline double-quoted messages let zsh execute backticks and destroy code spans.
- `gh pr comment --jq` is not a flag; use `gh api repos/.../issues/.../comments -X POST -f body='<text>'` (the plain comments endpoint 404s under some configs; the replies endpoint works). GitHub rejects the POST without a `body`.

### API economy
- Polling burns the shared-IP rate limit; `gh run watch` polls every 3 seconds by default, so pass a long `--interval` (for example 60), or use event listen or sparse checks instead of loops.
