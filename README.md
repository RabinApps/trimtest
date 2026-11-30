# trimtest

Run only the tests a change can reach, across languages. A Rust CLI inspired by
[Ar9av/testscope](https://github.com/Ar9av/testscope) (Python/pytest only), generalized to a
language-agnostic core plus per-ecosystem adapters. When it cannot trace a change, it runs everything.

**Documentation: <https://trimtest.rabinapps.com>** · for AI agents: [`/llms.txt`](https://trimtest.rabinapps.com/llms.txt)

| Ecosystem | Runner | Graph source |
|---|---|---|
| Python | pytest | tree-sitter imports, package `__init__` chain, `conftest.py` scoping |
| JS/TS | Jest, Vitest, Playwright | tree-sitter imports/`require`/`import()`/`jest.mock`, tsconfig `paths`, barrels |
| Rust | cargo test | `mod`/`use`/`crate::` paths, workspace crate names, inline `#[cfg(test)]` tests |
| Go | go test | package = directory, module-path imports |
| Dart/Flutter | flutter test / dart test | `import`/`export`/`part`, `package:` URIs |
| Java, Kotlin | Gradle / Maven | `import`, wildcard, same-package references |
| Swift, Objective-C | SwiftPM (`swift test`), Xcode projects (`xcodebuild test`) | SwiftPM target layout or Xcode targets (module-level), `import`, `@import`, `#import` |
| Zig | `zig build test` | `@import("x.zig")`, inline `test` blocks |
| SQL / PostgreSQL | pgTAP (`pg_prove`), plain `psql` scripts | object names (`create table users` ↔ `users`), `\i`/`\ir` includes |

## Install

```bash
# prebuilt binary (Linux and macOS, x86_64 and arm64): verifies the checksum, installs to ~/.local/bin
curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/main/install.sh | sh

# Windows (PowerShell), x86_64 and arm64: verifies the checksum, installs to %LOCALAPPDATA%\trimtest\bin
irm https://raw.githubusercontent.com/RabinApps/trimtest/main/install.ps1 | iex

# from crates.io (needs a stable Rust toolchain)
cargo install trimtest

# latest main, or a checkout
cargo install --git https://github.com/RabinApps/trimtest trimtest
cargo install --path crates/trimtest-cli
```

Linux, macOS and Windows (see the [Windows guide](https://trimtest.rabinapps.com/guides/windows/)). trimtest drives your project's own runner and
coverage tools and installs none of them: see [what each language needs](https://trimtest.rabinapps.com/start/install/#requirements-per-language).

## Quick start

```bash
cd your-repo
trimtest init                  # writes a commented trimtest.toml and adds .trimtest/ to .gitignore
trimtest record --coverage     # run the suite once and learn what each test executes (use --run for static only)
# ...edit some code...
trimtest select                # which tests that change reaches, and why
trimtest run                   # run just those
```

In CI use `trimtest run --base origin/main`, which needs no recording, and keep a scheduled
`trimtest run --full` as the safety net. A complete workflow is in
[examples/github-actions.yml](examples/github-actions.yml) and the
[GitHub Actions guide](https://trimtest.rabinapps.com/guides/github-actions/).

## How it works, in short

`record` snapshots every file by a semantic fingerprint (comments and whitespace ignored) and caches each file's
imports; `select` diffs the tree against it, walks the reverse dependency graph from every changed file and prints
the tests it reaches with a reason chain; `run` invokes each project's native runner with a filter. With
`record --coverage`, per-test coverage recordings (coverage.py, V8, `cargo llvm-cov`, JaCoCo) add dependencies the
import graph cannot see and narrow selection to the functions a test actually ran.

**Safety first:** lockfiles and build configs, untraceable changes, and deleted files nothing depends on force a
full run; new tests and tests that failed last time always run. The [soundness bench](https://trimtest.rabinapps.com/trust/soundness/)
mutates real open-source projects and has found zero misses on both tiers.

Exit codes: `0` passed (or nothing selected), `1` a test failed, `2` trimtest itself failed, `3` selection is
uncertain (run the full suite).

## Documentation

| | |
|---|---|
| [Concepts](https://trimtest.rabinapps.com/concepts/how-it-works/) | how selection works, the two tiers, the safety rules |
| [Languages](https://trimtest.rabinapps.com/languages/python/) | per-ecosystem details and limits |
| [Guides](https://trimtest.rabinapps.com/guides/github-actions/) | CI, sharding, monorepos, timeouts, troubleshooting |
| [Reference](https://trimtest.rabinapps.com/reference/cli/) | every command and flag, `trimtest.toml`, exit codes, JSON output |
| [For AI agents](https://trimtest.rabinapps.com/agents/for-ai-agents/) | rules, an `AGENTS.md` snippet, a Claude Code skill, `llms.txt` |

The site's source is in [`docs/`](docs/) (Astro Starlight); the CLI reference and the `trimtest.toml` JSON Schema
are generated from the binary. Design notes are in [PLAN.md](PLAN.md); benchmark results in
[bench/RESULTS.md](bench/RESULTS.md); release notes in [CHANGELOG.md](CHANGELOG.md).

## License

Apache-2.0.
