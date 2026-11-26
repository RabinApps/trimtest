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
- Tests that need real tools skip themselves when the tool is missing: `TRIMTEST_JEST_DIR`,
  `TRIMTEST_PLAYWRIGHT_DIR`, `TRIMTEST_GRADLE_BIN`, `TRIMTEST_DART_BIN`, `TRIMTEST_FLUTTER_BIN`,
  `TRIMTEST_SWIFT_BIN`.

## Using trimtest in another repository

See https://trimtest.rabinapps.com/agents/for-ai-agents/ (and `/llms.txt`).
