# Working on trimtest

Rust workspace: `trimtest-core` (selection, fingerprints, map, config), `trimtest-graph` (tree-sitter units),
`trimtest-adapters` (per-language adapters), `trimtest-cli` (the `trimtest` binary). Docs site in `docs/` (Astro Starlight).

## Before you finish

- `cargo test --workspace` and `cargo clippy --workspace` must be clean.
- Every fix needs a regression test, written to fail first.
- Soundness comes first: when trimtest cannot trace a change it must run more, never fewer, tests.
  `python3 bench/bench.py <repo> [--coverage]` checks for misses; the target is zero.
- The docs CLI page is generated from the binary. After changing a flag or its help text run
  `cd docs && npm run gen:cli` and commit the result.
- Some pages under `docs/src/content/docs` are generated, and CI fails if they are stale. Edit the source, not the
  page: `trust/changelog.md` comes from the root `CHANGELOG.md` (`docs/scripts/sync.mjs`). After changing docs or
  `CHANGELOG.md`, run `cd docs && npm run build` and commit what it rewrites.
- Tests that need real tools skip themselves when the tool is missing: `TRIMTEST_JEST_DIR`,
  `TRIMTEST_PLAYWRIGHT_DIR`, `TRIMTEST_GRADLE_BIN`, `TRIMTEST_DART_BIN`, `TRIMTEST_FLUTTER_BIN`,
  `TRIMTEST_SWIFT_BIN`, `TRIMTEST_MOCHA_DIR`, `TRIMTEST_BUN_BIN`, `TRIMTEST_DENO_BIN`, `TRIMTEST_NOSE2_DIR`,
  `TRIMTEST_BEHAVE_DIR`, `TRIMTEST_PATROL_BIN`, `TRIMTEST_RUBY_BIN`, `TRIMTEST_PHP_BIN`, `TRIMTEST_PHPUNIT_PHAR`,
  `TRIMTEST_DOTNET_BIN`, `TRIMTEST_MIX_BIN`, `TRIMTEST_PSQL_BIN`, `TRIMTEST_PGPROVE_BIN` (both also need a reachable database through the `PG*` variables; the pgTAP tests also need the `pgtap` extension available).

## Using trimtest in another repository

See https://trimtest.dev/agents/for-ai-agents/ (and `/llms.txt`).
