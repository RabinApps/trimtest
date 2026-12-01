# Contributing to trimtest

See `AGENTS.md` for the layout and the checks to run before you finish: `cargo test --workspace` and
`cargo clippy --workspace --all-targets -- -D warnings` must be clean, and every fix needs a regression test that
fails first.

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
`deno`, `nose2`, `behave`, `ruby`, `rspec`, `php`, `dotnet`, `mix`, `psql`, `pgprove`. The tool environment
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
