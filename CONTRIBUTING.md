# Contributing to trimtest

Thanks for helping. The authoritative rules are in [AGENTS.md](AGENTS.md); in short:

- **Branches.** Open pull requests against `develop`, the default branch. `main` holds released code only: a release is a
  pull request from `develop` into `main`, then a `v*` tag on `main`, which `.github/workflows/tag-release.yml` creates after approval on the `release-tag` environment. Both branches need a pull request and green CI.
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

Other checks CI runs: `cargo deny check` (licenses and advisories, `deny.toml`), an MSRV build (Rust 1.90), and
`cargo fmt --all --check` (run `cargo fmt --all` before committing). Security issues: see [SECURITY.md](SECURITY.md), not a public issue.

## Real-tool tests and `TRIMTEST_REQUIRE_TOOLS`

Tests that need a real tool (jest, pytest and coverage, gradle, dart, psql, ...) skip themselves when the tool is
missing, so you can run the suite without the whole toolchain. A skip prints `skipping: <reason>` and the test
still reports as passed.

To make a missing tool a failure instead, set `TRIMTEST_REQUIRE_TOOLS` to `all`, or to a comma-separated list of
tool names:

```sh
TRIMTEST_REQUIRE_TOOLS=jest,python cargo test -p trimtest
TRIMTEST_REQUIRE_TOOLS=all cargo test -p trimtest --test js_runners   # fails: mocha is not set up
```

Tests do this through `skip_or_fail(tool, reason)` in `crates/trimtest-cli/tests/common/mod.rs`; use it for any
new test that depends on an external tool rather than printing and returning. Tool names in use: `jest`,
`playwright`, `node`, `node22` (Node 22+ for `node:test`), `python` (python3 with pytest and coverage),
`cargo-llvm-cov`, `go`, `maven`, `gradle`, `dart`, `flutter`, `patrol`, `swift`, `xcodebuild`, `mocha`, `bun`,
`deno`, `nose2`, `behave`, `ruby`, `rspec`, `php`, `dotnet`, `mix`, `psql`, `pgprove`, `adb-absent` (the maestro tests need `adb` to be missing). The tool environment
variables (`TRIMTEST_JEST_DIR`, `TRIMTEST_GRADLE_BIN`, ...) are listed in `AGENTS.md`.

## What CI enforces

CI sets `TRIMTEST_REQUIRE_TOOLS` only for tools the job installs:

| Job | Required tools |
| --- | --- |
| `real-tools` (Linux) | `cargo-llvm-cov`, `python`, `node`, `jest`, `playwright` |
| `real-tools-windows` | `cargo-llvm-cov`, `python`, `node`, `jest`, `maven`, `gradle` |
| `real-tools-go` | `go` |
| `real-tools-ruby` | `ruby`, `rspec` |
| `real-tools-php` | `php` |
| `real-tools-dotnet` | `dotnet` |
| `real-tools-elixir` | `mix` |

Adapters whose real-tool tests CI does not enforce, and which are therefore covered only by selection (fixture)
tests and the soundness bench unless you run them locally with the tool installed: Dart, Flutter, Patrol, SwiftPM,
Xcode, Mocha, `node:test`, Bun, Deno, nose2, behave, and SQL (`psql`, pgTAP). The macOS job installs no extra tools.
If you change one of these adapters, run its real-tool test locally with the tool set up and
`TRIMTEST_REQUIRE_TOOLS` naming it, so the test cannot skip.
