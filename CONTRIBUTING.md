# Contributing to trimtest

Thanks for helping. The authoritative rules are in [AGENTS.md](AGENTS.md); in short:

- **Layout.** A Rust workspace: `trimtest-core` (selection, fingerprints, map, config), `trimtest-graph` (tree-sitter
  units), `trimtest-adapters` (per-language adapters), `trimtest-cli` (the `trimtest` binary). The docs site is in
  `docs/` (Astro Starlight).
- **Tests first.** Every fix needs a regression test, written to fail first.
- **Clean before you finish.** `cargo test --workspace --locked` and
  `cargo clippy --workspace --all-targets --locked -- -D warnings` must both pass.
- **Soundness comes first.** When trimtest cannot trace a change it must run more tests, never fewer. If you touch
  selection, graph or adapter code, run `python3 bench/bench.py <repo> [--coverage]` on a repository for the language
  and confirm zero misses (see [bench/RESULTS.md](bench/RESULTS.md) for the repo keys and how to read the output).
- **Generated docs.** The CLI reference page is generated from the binary. After changing a flag or its help text, run
  `cd docs && npm run gen:cli` and commit the result.
- **Real-tool tests skip themselves** when the tool is missing (`TRIMTEST_JEST_DIR`, `TRIMTEST_GRADLE_BIN`, ... listed
  in AGENTS.md). CI installs the cheap ones; install the ones for the area you change and run those tests locally.
- **Claims match evidence.** Maturity and bench claims in the README and docs must match
  [the support matrix](docs/src/content/docs/reference/support-matrix.md) and `bench/RESULTS.md`.

Other checks CI runs: `cargo deny check` (licenses and advisories, `deny.toml`), an MSRV build (Rust 1.90), and an
advisory `cargo fmt --check`. Security issues: see [SECURITY.md](SECURITY.md), not a public issue.
