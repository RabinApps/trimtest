# trimtest

Run only the tests affected by your code changes. trimtest is an open-source test impact analysis CLI for Python,
JavaScript/TypeScript, Rust, Go, Java/Kotlin, Swift, Dart, C/C++, Ruby and more, for local runs and CI. When it cannot
trace a change, it runs everything.

**Documentation: <https://trimtest.dev>** · [Issues](https://github.com/RabinApps/trimtest/issues) · [Support the project](https://trimtest.dev/project/support/) · for AI agents: [`/llms.txt`](https://trimtest.dev/llms.txt)

**Sponsored by [SupDesk](https://supdesk.app)**, the feedback and support console for solo founders, devs and small teams.
Want to become a sponsor? [See how](https://trimtest.dev/project/support/#become-a-sponsor).

It is a Rust CLI inspired by [Ar9av/testscope](https://github.com/Ar9av/testscope) (Python/pytest only), with a
language-agnostic core and one adapter per ecosystem. See how it compares with
[pytest-testmon](https://trimtest.dev/compare/pytest/), [Jest and Vitest](https://trimtest.dev/compare/jest-vitest/) and
[Nx and Turborepo](https://trimtest.dev/compare/monorepo-tools/).

| Ecosystem | Runners | Graph source | Maturity |
|---|---|---|---|
| Python | pytest | tree-sitter imports, package `__init__` chain, `conftest.py` scoping | Stable |
| Python | unittest, nose2, behave | same | Beta (unittest benched on one repo; nose2 and behave ran against the real tool, not benched) |
| JS/TS | Jest, Vitest, Playwright (Chromium) | tree-sitter imports/`require`/`import()`/`jest.mock`, tsconfig `paths`, barrels | Stable |
| JS/TS | Mocha, `node:test`, Deno, Bun | same | Beta (one small repo each; the Bun repo has a single source file) |
| JS/TS | tape, tests run as plain `node file.js` | same | Beta (one repo each) |
| Any language | Bazel test rules | `BUILD` and `.bzl` files | Experimental |
| PowerShell | Pester | paths the scripts name | Experimental |
| JS/TS | Claude Code plugins (`claude plugin test`) | by plugin | Experimental |
| JS/TS | Cypress, WebdriverIO, Detox | same, plus `[map]` for E2E | Experimental |
| Rust | cargo test | `mod`/`use`/`crate::` paths, workspace crate names, inline `#[cfg(test)]` tests | Stable |
| Go | go test | package = directory, module-path imports | Stable |
| Dart/Flutter | dart test, flutter test | `import`/`export`/`part`, `package:` URIs | Stable |
| Dart/Flutter | Patrol | same | Experimental (needs a device) |
| Java, Kotlin | Gradle, Maven | `import`, wildcard, same-package references | Stable |
| Swift | SwiftPM (`swift test`) | SwiftPM target layout, `import` | Stable |
| Swift, Objective-C | Xcode projects (`xcodebuild test`), Objective-C SwiftPM targets | Xcode targets (module-level), `import`, `@import`, `#import` | Experimental |
| Ruby | RSpec, Minitest | static graph and a file-level recorded tier, see [other languages](https://trimtest.dev/languages/others/) | Beta (RSpec benched on one repo; Minitest not benched) |
| PHP | PHPUnit, Pest | static graph and a file-level recorded tier, see [other languages](https://trimtest.dev/languages/others/) | Beta (PHPUnit, one repo); Pest Experimental |
| .NET | xUnit, NUnit, MSTest | static graph and a file-level recorded tier (coverlet), see [other languages](https://trimtest.dev/languages/others/) | Beta (xUnit, one repo); NUnit, MSTest Experimental |
| Elixir | ExUnit | static graph, see [other languages](https://trimtest.dev/languages/others/) | Beta (one repo) |
| C, C++ (Meson) | `meson test` | sources in `meson.build`, `#include`, linked libraries | Beta |
| Zig | `zig build test` | `@import("x.zig")`, inline `test` blocks | Experimental |
| SQL / PostgreSQL | pgTAP (`pg_prove`), plain `psql` scripts | object names (`create table users` and `users`), `\i`/`\ir` includes | Experimental |
| Shell scripts | bats, shunit2, plain test scripts | what each script sources, runs and reads | Experimental |
| C, C++ (CMake) | CMake with CTest | what CMake links into each test program, `#include`, see [C and C++](https://trimtest.dev/languages/cpp/) | Experimental |
| Mobile E2E | Maestro, Android instrumented | static map | Experimental (need a device) |

Maturity mirrors the [support matrix](https://trimtest.dev/reference/support-matrix/), which defines the levels and is the
source of truth. Stable means run against the real tool and benchmarked on real repositories; Beta means one small
repository each; Experimental means covered by unit and injected-recording tests only. Experimental runners are still
sound by construction (never trimmed below their static graph), but check `trimtest select` on your own repository first.

## Install

```bash
# prebuilt binary (Linux and macOS, x86_64 and arm64): verifies the checksum, installs to ~/.local/bin
curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/main/install.sh | sh

# Windows (PowerShell), x86_64 and arm64: verifies the checksum, installs to %LOCALAPPDATA%\trimtest\bin
irm https://raw.githubusercontent.com/RabinApps/trimtest/main/install.ps1 | iex

# from Homebrew (macOS and Linux)
brew install rabinapps/tap/trimtest

# from PyPI: add it to a Python project, or run it once with `uvx trimtest`
uv add --dev trimtest        # or: pip install trimtest

# from Go: the first run downloads the binary
go install github.com/RabinApps/trimtest/cmd/trimtest@latest

# from pub.dev: add it to a Dart or Flutter project, the first run downloads the binary
dart pub add --dev trimtest

# from npm: add it to a JavaScript project, or run it once with `npx @trimtest/cli`
npm install --save-dev --save-exact @trimtest/cli

# from crates.io (needs a stable Rust toolchain)
cargo install trimtest

# latest main, or a checkout
cargo install --git https://github.com/RabinApps/trimtest trimtest
cargo install --path crates/trimtest-cli
```

In CI, pin the script and the binary: `curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/v0.1.17/install.sh | TRIMTEST_VERSION=v0.1.17 sh`

Linux, macOS and Windows (see the [Windows guide](https://trimtest.dev/guides/windows/)). trimtest drives your project's own runner and
coverage tools and installs none of them: see [what each language needs](https://trimtest.dev/start/install/#requirements-per-language).

## Quick start

If you installed into a project with npm, write `npx trimtest` wherever this says `trimtest`; with uv, `uv run trimtest`; with
Dart, `dart run trimtest`; with `go get -tool` (Go 1.24+), `go tool trimtest`. (`pip` into an activated environment, Homebrew, `go install`
and `dart pub global activate` put `trimtest` itself on your `PATH`, if its directory is on it.)

```bash
cd your-repo
trimtest init                  # writes a commented trimtest.toml and adds .trimtest/ to .gitignore
trimtest record --coverage     # run the suite once and learn what each test executes (use --run for static only)
# ...edit some code...
trimtest select                # which tests that change reaches, and why
trimtest run                   # run just those
```

In a pull request job use `trimtest run --base <base commit of the run>`, which needs no recording, and keep a
scheduled `trimtest run --full` as the safety net. A complete workflow is in
[examples/github-actions.yml](examples/github-actions.yml) and the
[GitHub Actions guide](https://trimtest.dev/guides/github-actions/).

## How it works, in short

`record` snapshots every file by a semantic fingerprint (comments and whitespace ignored) and caches each file's
imports; `select` diffs the tree against it, walks the reverse dependency graph from every changed file and prints
the tests it reaches with a reason chain; `run` invokes each project's native runner with a filter. With
`record --coverage`, per-test coverage recordings (coverage.py, V8, `cargo llvm-cov`, JaCoCo) add dependencies the
import graph cannot see and narrow selection to the functions a test actually ran.

**Safety first:** lockfiles and build configs, untraceable changes, and deleted files nothing depends on force a
full run; new tests and tests that failed last time always run. The [soundness bench](https://trimtest.dev/trust/soundness/)
mutates real open-source projects: no misses were observed in the recorded runs (24 open-source repositories plus 3
bundled fixtures, typically 12 to 24 mutations per run, on both tiers where the language has a recorded tier). The samples are small,
one repository per runner for most, so this is encouraging, not a proof. Zero misses in 12 faults still leaves a 95% Wilson interval of 0 to 24% for the miss rate. See the
[support matrix](https://trimtest.dev/reference/support-matrix/), the [known limits](https://trimtest.dev/trust/limits/)
and [bench/RESULTS.md](bench/RESULTS.md).

Exit codes: `0` passed (or nothing selected), `1` a test failed, `2` trimtest itself failed, `3` selection is
uncertain (run the full suite).

## Documentation

| | |
|---|---|
| [Concepts](https://trimtest.dev/concepts/how-it-works/) | how selection works, the two tiers, the safety rules |
| [Languages](https://trimtest.dev/languages/python/) | per-ecosystem details and limits |
| [Guides](https://trimtest.dev/guides/github-actions/) | CI, sharding, monorepos, timeouts, troubleshooting |
| [Reference](https://trimtest.dev/reference/cli/) | every command and flag, `trimtest.toml`, exit codes, JSON output |
| [For AI agents](https://trimtest.dev/agents/for-ai-agents/) | rules, an `AGENTS.md` snippet, a Claude Code skill, `llms.txt` |

The site's source is in [`docs/`](docs/) (Astro Starlight); the CLI reference and the `trimtest.toml` JSON Schema
are generated from the binary. Design notes are in [PLAN.md](PLAN.md); benchmark results in
[bench/RESULTS.md](bench/RESULTS.md); release notes in [CHANGELOG.md](CHANGELOG.md).

## Support

trimtest is free. [Support it](https://trimtest.dev/project/support/) through GitHub Sponsors, PayPal or Buy Me a Coffee.

## License

Apache-2.0.
