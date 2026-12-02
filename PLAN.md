# Plan: `trimtest` (github.com/RabinApps/trimtest), a Rust, multi-language take on testscope

## Context

[Ar9av/testscope](https://github.com/Ar9av/testscope) is a **Python/pytest-only** pytest plugin. It records, per test, which functions/files/dirs/packages the test touched (via `sys.monitoring` + audit hooks), stores that in `.testscope/map.json` keyed by content hash, and on later runs diffs the tree against the map and runs only affected tests. It has no CLI, no adapter layer, and no config file; its trick depends entirely on Python's in-process tracing, so it cannot be ported as-is.

Goal: a Rust, standalone CLI that gives the same "run only the tests this change can reach" behavior for **Swift (XCTest / Swift Testing), Flutter (flutter_test), Java (JUnit/Gradle/Maven), Kotlin, Python (pytest), Jest, Vitest, Playwright**, plus **Rust and Zig** (first-class) and any other language via a declarative adapter (Go, C#, C/C++, Ruby, PHP, ...).

Core design problem: testscope's accuracy comes from runtime tracing, which has no single cross-language equivalent. So the design is **a language-agnostic core in Rust + per-ecosystem adapters**, with two selection tiers:

1. **Static tier (works everywhere, zero setup):** import/dependency graph from tree-sitter. Reverse-reachability from changed files to test files.
2. **Recorded tier (opt-in, precise):** per-test coverage ingested from each ecosystem's native coverage tooling into the same map. Selection then uses function/file-level test->code edges instead of import reachability.

Same map format, same selection algorithm; adapters differ only in how they (a) discover tests, (b) produce edges, (c) run a subset.

## Architecture (Cargo workspace)

```
trimtest/
  crates/
    trimtest-core/      map format, snapshot/hashing, diff, propagation, ordering, explain output
    trimtest-graph/     tree-sitter parsing + import-graph extraction (per-language queries)
    trimtest-adapters/  trait Adapter + one module per ecosystem
    trimtest-cli/       clap CLI: init, record, select, run, explain, ci
    trimtest-cov/       parsers: lcov, JaCoCo XML, coverage.py JSON/SQLite, V8/istanbul JSON, llvm-cov JSON
  tests/fixtures/        tiny sample repos per ecosystem (the integration test bed)
```

Key crates: `clap`, `serde`/`serde_json`, `ignore` (gitignore-aware walk), `blake3` (hashing), `tree-sitter` + grammars (python, typescript/tsx, javascript, swift, dart, java, kotlin), `rayon`, `quick-xml`, `gix` (or shell to `git`), `anyhow`/`thiserror`, `insta` (snapshot tests).

### Adapter trait (the seam everything hangs on)

```rust
trait Adapter {
    fn detect(root: &Path) -> Option<Project>;          // package.json, Package.swift, pubspec.yaml, pom.xml/build.gradle(.kts), pyproject.toml...
    fn discover_tests(&self) -> Vec<TestUnit>;          // file-level at minimum; case-level where cheap
    fn extract_imports(&self, file: &SourceFile) -> Vec<ImportEdge>; // via trimtest-graph
    fn full_run_triggers(&self) -> &[Glob];             // lockfiles, build configs
    fn record(&self, ctx: &RecordCtx) -> Result<Vec<Edge>>;  // per-test coverage -> edges (optional)
    fn run(&self, selection: &Selection) -> Result<ExitStatus>;  // native filter args
}
```

`TestUnit` granularity: **file** is the universal unit; **case** (`file::name`) only where the runner can filter by name cheaply.

## Core algorithm (ported from testscope, generalized)

- **Snapshot:** `ignore`-walk the repo, blake3 each file; diff vs `.trimtest/map.json` by content hash (not git history, so uncommitted edits and stale branches work). Reuse cached entries for unchanged files.
- **Full-run triggers:** per-adapter globs (`package.json`/lockfiles, `Package.resolved`, `pubspec.lock`, `build.gradle*`, `pom.xml`, `pyproject.toml`, `jest/vitest/playwright.config.*`, `Podfile.lock`, `.xcodeproj`).
- **Function fingerprints:** tree-sitter node hash with comments/whitespace stripped (equivalent of testscope's token-stream hash) so reformatting and moves are not changes. Start file-level, add function-level once the static tier ships.
- **Propagation:** worklist over the reverse dependency graph; changed symbol/file -> importers -> tests. Changed test file => run it; changed shared config/fixtures/setup files (`conftest.py`, `setupFiles`, `test_helper`, `Resources`) => run their dir/scope.
- **Always run:** tests unknown to the map (new) and last-failed (`lastfailed.json`).
- **Non-code deps:** `r:` edges for data files read by tests (recorded tier) plus basename substring search (static tier), as testscope does.
- **Ordering:** failed-last-run first, changed, then by recorded duration; keep whole files together.
- **Explainability:** `.trimtest/last-selection.json` with a reason per selected test; `trimtest explain <test>`.
- **Safety nets:** `unobserved` list (changed files nothing depends on), `--full` flag, nightly full run guidance, never silently skip on parse failure (fall back to full for that adapter).

## Per-ecosystem adapters

| Ecosystem | Static graph source | Recorded-tier source | Subset run mechanism | Notes |
|---|---|---|---|---|
| **Python/pytest** | `import`/`from` via tree-sitter; `conftest.py` scoping | `coverage.py` with dynamic contexts (`--cov-context=test`) -> SQLite/JSON | pass nodeids / file paths to `pytest` | Closest to original; can match its function-level precision. Optionally run a pytest plugin shim. |
| **Jest** | ES/CJS imports + `jest.mock`, path aliases from tsconfig/jest `moduleNameMapper` | Per-test via V8 coverage in one run per test file (`--coverage --runTestsByPath`) or `jest --findRelatedTests` as fallback | `jest --runTestsByPath` / `-t` | Jest already has `--findRelatedTests`; use as cross-check/fallback. |
| **Vitest** | same as Jest + `vite.config` aliases | V8 coverage JSON (`--coverage`), or Vitest `related` | `vitest run <files>` / `vitest related` | Reuse JS/TS resolver crate with Jest. |
| **Playwright** | static imports from spec files + page objects/fixtures; **E2E has no useful import link to app code** | Optional: V8 coverage of served app (browser `page.coverage`) mapped via source maps | `playwright test <files>` / `--grep` | Hardest. v1: select specs by changed spec/page-object/fixtures/config + user-configured path mappings (`app/routes/** -> tests/e2e/checkout/**`); recorded tier later. |
| **Java** | `import`/same-package refs via tree-sitter; Maven/Gradle module graph for cross-module | JaCoCo per-test (exec data with `sessionid`/test listener or per-class runs) -> XML | `mvn -Dtest=...` / `gradle test --tests` | Multi-module build graph matters; parse `settings.gradle`/`pom.xml` modules. |
| **Kotlin** | same as Java + Kotlin imports; share JVM crate | JaCoCo / Kover | Gradle `--tests` | Mixed Java/Kotlin projects share one JVM graph; KMP source sets as a later stretch. |
| **Swift** | `import Module` is module-level only; need **SwiftPM target graph** from `Package.swift` (`swift package describe --type json`) + intra-module symbol refs | `llvm-cov` JSON with `--enable-code-coverage` per test | `swift test --filter` / `xcodebuild -only-testing` | Module-level granularity statically (coarse); symbol-level needs index-store or recorded tier. Xcode projects: later. |
| **Flutter/Dart** | `import 'package:...'`/relative imports (precise, Dart's are explicit) | `flutter test --coverage` lcov per test file | `flutter test <files>` / `--plain-name` | Dart's explicit imports make the static tier unusually accurate. |

Honest precision ranking for the static tier: Dart, Java/Kotlin, TS/JS, Python, Rust, Go > Swift (module-level), Zig, C/C++ > Playwright (config-mapped).

### Extra languages: Rust, Zig, and an open-ended "others" path

Requirement: Rust and Zig must be first-class, and adding any further language must be cheap. Two mechanisms:

**1. Built-in adapters for the next tier**

| Ecosystem | Static graph source | Recorded-tier source | Subset run mechanism | Notes |
|---|---|---|---|---|
| **Rust (cargo test / nextest)** | `cargo metadata` gives the **crate/workspace dependency graph** (reliable, semantic); tree-sitter-rust for `mod`/`use` within a crate; unit tests live *inside* source files (`#[cfg(test)]`) so a changed src file selects its own crate's tests; integration tests in `tests/` | `cargo llvm-cov` / `-C instrument-coverage` JSON per test binary (nextest runs one process per test, so per-test profraw is easy) | `cargo test -p <crate> <filter>` or `cargo nextest run -E 'test(...)'` | Crate-level selection is cheap and sound; module-level refinement via `mod` tree. Build scripts, `Cargo.lock`, `build.rs`, feature flags => full-run triggers. Macros hide edges, so be conservative. Dogfood target: trimtest tests itself. |
| **Zig** | `build.zig` is code, not data: ask Zig for the graph (`zig build --help`/`-l`, `zig build test --summary all`) and parse `@import("...")` in sources via tree-sitter-zig; `test "name" {}` blocks live inline in source files, so changed file => its test blocks plus importers' | Zig has no first-party coverage; use `kcov` (DWARF) or `zig test --test-cmd` under it, per test binary | `zig build test` with `-Dtest-filter=<name>` / `zig test file.zig --test-filter` | Zig is the weakest-tooling case, so it validates the "static-only" path. `build.zig`, `build.zig.zon` => full-run triggers. Comptime/conditional imports handled conservatively. |
| **Go** | `go list -deps -test -json ./...` (exact package graph from the toolchain) | `go test -coverprofile` per package (`-run` per test for case-level) | `go test <pkgs> -run <regex>` | Cheapest high-precision adapter after Dart; good early win. |
| **C# / .NET** | `.sln`/`.csproj` ProjectReference graph + `using` | Coverlet/`dotnet-coverage` Cobertura | `dotnet test --filter` | Same shape as JVM. |
| **C/C++** | `compile_commands.json` / CMake file-API + `#include` scan | `gcov`/`llvm-cov` | `ctest -R` / `-I` | Includes + CMake target graph. |
| **Ruby / PHP** | `require`/`use` scan; Gemfile.lock/composer.lock triggers | SimpleCov / Xdebug-PCOV | `rspec <files>` / `phpunit --filter` | Later; dynamic loading means conservative. |

**2. Declarative "generic adapter" for everything else.** Ship `trimtest-generic`, which needs no Rust code: a language is described in `trimtest.toml` or a `languages/<name>.toml` file shipped in-tree:

```toml
[language.zig]
globs         = ["**/*.zig"]
test_globs    = ["**/*_test.zig", "src/**/*.zig"]   # inline-test languages: tests live in sources
grammar       = "zig"                                # a bundled tree-sitter grammar (optional)
import_query  = '(builtin_function "@import" (string) @path)'   # tree-sitter query capturing import paths
resolve       = "relative"                           # relative | module-path | external-command
full_run      = ["build.zig", "build.zig.zon"]
run           = "zig build test -Dtest-filter={filter}"
run_files     = "zig test {file}"
list_tests    = "..."                                # optional command to enumerate tests
```

- `resolve = "external-command"` delegates import resolution to a toolchain command that prints JSON edges (e.g. `go list`, `cargo metadata`, `swift package describe`), so the hard, semantic part can reuse the language's own tooling.
- Tree-sitter grammars are compiled in for the supported set; additional grammars load as dynamic libraries (`tree-sitter-loader`) so users add a language without rebuilding.
- Built-in adapters (Python, Rust, Go, ...) are just pre-baked versions of the same config plus Rust code only where it pays off (JS path aliases, JVM module graphs, Cargo workspace, SwiftPM).
- **Inline-test languages** (Rust, Zig, D, Swift/Kotlin sometimes) need one core concept: a `TestUnit` may be the *source file itself*. The adapter trait exposes `tests_inline: bool`; propagation then selects the file's own tests whenever it changes.
- Adapter conformance suite is shared, so a new language is "done" when it passes the same fixture checks.

## Config (`trimtest.toml`, optional; auto-detect by default)

```toml
[[project]]            # one per ecosystem root in a monorepo
adapter = "vitest"
root = "web"
[full_run]
extra = ["shared/**"]
[map]                  # needed for Playwright and cross-language edges
"api/src/**" = ["web/e2e/**"]
```

## CLI

- `trimtest init` : detect adapters, write config, add `.trimtest/` to `.gitignore`
- `trimtest record` : full run with coverage; writes the map (recorded tier)
- `trimtest select [--base <ref>]` : print affected tests (text/JSON/GitHub matrix output)
- `trimtest run` : select + invoke the native runner
- `trimtest explain <test>` : why selected / not selected
- `trimtest cache` (save/restore/key): shared baseline cache, built; plus an example GitHub Actions workflow

## Phases

1. **Core + Python adapter (static tier).** Map format, snapshot/diff, import-graph propagation, `select`/`run`/`explain`, pytest runner. Port testscope's fixtures as a conformance test (same changes => same selection).
2. **JS/TS: Jest + Vitest.** Shared TS resolver (tsconfig paths, package exports, barrel files). Add the full-run trigger sets.
3. **Dart/Flutter + Java/Kotlin.** Dart is easy and a good second validation of the trait; JVM needs the Gradle/Maven module graph.
3b. **Rust, Go, Zig + generic adapter.** Rust first (dogfood: trimtest tests itself via cargo metadata crate graph), then Go (`go list`), then Zig (proves the static-only, inline-test path), and finally extract `trimtest-generic` TOML-defined languages so C#, C/C++, Ruby, PHP etc. need no new Rust.
4. **Swift.** SwiftPM target graph first; XCTest + Swift Testing; Xcode projects later.
5. **Playwright.** Spec/page-object/fixture selection + path-mapping config.
6. **Recorded tier.** `trimtest-cov` parsers + `record` per adapter, in the order of payoff: Python (coverage.py contexts), JS (V8), JVM (JaCoCo), Dart (lcov), Swift (llvm-cov), Playwright (browser coverage).
7. **Polish.** Monorepos/multi-adapter projects, `--base` git mode, GitHub Action, cache strategy, benchmarks against full runs and against each runner's native option (`jest --findRelatedTests`, Gradle test selection, Bazel-style graphs).

Each phase ends with: adapter passes the shared conformance suite, a fixture repo shows correct selection on a scripted set of edits, and a safety test confirms fallback-to-full on ambiguity.

## Risks / open decisions

- **Recorded tier is the long pole.** Per-test coverage is slow/complex in JVM, Swift and browser contexts; static-first keeps v1 shippable. Tier choice should be per-adapter, surfaced in `explain`.
- **Dynamic features defeat static graphs** (reflection, dynamic `import()`, DI, Swift protocol dispatch, Playwright E2E). Mitigation: conservative fallbacks, `unobserved` reporting, nightly full run, user `[map]` overrides.
- **Parsing is not resolving.** Tree-sitter gives syntax, not semantics; alias/module resolution per ecosystem is the main accuracy cost.
- **Competing built-ins** (Jest `--findRelatedTests`, Vitest `related`, Gradle incremental, Nx/Bazel) set the bar; benchmark against them.
- To confirm with you: distribution (single static binary via `cargo-dist`/Homebrew/`npx` wrapper), license, and whether to also ship thin framework plugins (pytest/Jest reporters) later for finer recording.
- Name, the original is Apache-2.0: reimplementing the idea is fine; copy no code without keeping the license.

## Verification

- `cargo test --workspace` with `insta` snapshots of selection output over `tests/fixtures/<ecosystem>/` (scripted edits: change a leaf util, change a test, change a config, add a file, reformat only, rename).
- Conformance suite run against every adapter: formatting-only edit selects nothing; leaf change selects its transitive dependents; lockfile change selects all; unparsable file falls back to full.
- End-to-end on real open-source repos per ecosystem: run full suite, run selected subset after a recorded real commit, assert selected set is a superset of tests that actually fail (mutation/fault-injection like testscope's `bench/`).
- CI: GitHub Actions matrix with each toolchain (Node, Python, JDK, Swift on macOS, Flutter), plus the example `trimtest ci` workflow.
