# trimtest

Run only the tests a change can reach, across languages. A Rust CLI inspired by
[Ar9av/testscope](https://github.com/Ar9av/testscope) (Python/pytest only), generalized to a
language-agnostic core plus per-ecosystem adapters.

| Ecosystem | Runner | Graph source |
|---|---|---|
| Python | pytest | tree-sitter imports, package `__init__` chain, `conftest.py` scoping |
| JS/TS | Jest, Vitest, Playwright | tree-sitter imports/`require`/`import()`/`jest.mock`, tsconfig `paths`, barrels |
| Rust | cargo test | `mod`/`use`/`crate::` paths, workspace crate names, inline `#[cfg(test)]` tests |
| Go | go test | package = directory, module-path imports |
| Dart/Flutter | flutter test / dart test | `import`/`export`/`part`, `package:` URIs |
| Java, Kotlin | Gradle / Maven | `import`, wildcard, same-package references |
| Swift | SwiftPM (`swift test`) | SwiftPM target layout (module-level) |
| Zig | `zig build test` | `@import("x.zig")`, inline `test` blocks |

## How it works

1. `trimtest record` snapshots every file by a **semantic fingerprint** (token stream without
   comments/whitespace where a grammar exists) and caches each file's imports in `.trimtest/map.json`.
2. `trimtest select` diffs the tree against the map (so uncommitted edits and stale branches work),
   walks the reverse dependency graph from every changed file, and prints the tests it reaches with a
   reason chain. `--base <ref>` compares against git instead and needs no map.
3. `trimtest run` selects and invokes each project's native runner with a filter.

Safety rules: lockfiles / build configs force a **full run** for that project; new tests and tests
that failed last time always run; deleting a file without a map falls back to a full run; changed
files nothing is known to depend on are reported as `unobserved`; non-code files (fixtures, data)
select tests whose source mentions the file name.

## Recorded tier (Python, Jest, Vitest, Java/Kotlin, Rust)

`trimtest record --coverage` runs every test file on its own under the ecosystem's coverage tooling
and stores the files it actually executed (`coverage.py` for pytest, `NODE_V8_COVERAGE` for
Jest/Vitest). `select` and `run` then use those measurements for any test with a valid recording
(`--tier static` ignores them):

- catches dependencies the import graph cannot see (`importlib.import_module`, `await import(variable)`),
- skips imports that never executed (e.g. type-only imports erased by the compiler),
- a recording is ignored if the test file changed since, and tests without one fall back to the graph.

**Function-level (Python):** the recording also keeps which function bodies ran (coverage.py line data
mapped to each function's body). Files are split into units: functions/methods, class headers and
module-level statements, each with its own comment-insensitive hash. A changed file then selects a test only if
- a function it executed changed or was removed,
- a changed module-level name (`LIMIT = 5`) or class header is mentioned by code that test ran, here or in an
  importer (`from m import *` always counts),
- a class header changed and the test ran one of its methods, or
- import-time code with no bound name changed (imports, bare calls, `if`/`try` blocks).

An unrelated function edit, an unexecuted function, or an edit to an `if __name__ == "__main__":` block selects
nothing. Name matching is by identifier, not by call graph, so it errs toward selecting; dynamic access by
string (`getattr(mod, "LIMIT")`) is not seen. 
**Function-level (Jest/Vitest):** V8 coverage has no usable line numbers (offsets refer to transformed
code), but it does list every function by name with a call count. Files are split into units the same
way (functions, `const f = () => ..`, class methods, class headers, other statements) and a unit counts
as executed when a function with its name was called. Conservative by construction: same-named
functions (`run` in two classes) share a verdict, a unit the runtime never listed counts as executed,
and if none of a file's functions are recognised (names mangled by a transform) the file stays
file-level. `export default`, destructuring declarations, imports/re-exports and any statement with no
bound name are treated as "any change counts"; `export * from` makes every changed name relevant.
TypeScript types are tracked by name like any other declaration. Verified on Vitest 2 and Jest 29.

Requires `coverage` installed for Python (a JDK plus Gradle/Maven for the JVM, `cargo-llvm-cov` for Rust). Vitest is measured with `--pool=threads` because forked
workers are killed before they flush V8 coverage. Granularity is file-level (a changed file selects
every test that executed it). Re-baselining (`record`, with or without `--coverage`) keeps every recording whose test file and executed files are unchanged and only re-measures the rest (`--remeasure` forces everything). `record` baselines the tree after the run (so files tests create, like `Cargo.lock`, are not seen as changes). 

**JVM (Gradle and Maven):** each test class runs alone under JaCoCo and the executed source files are kept.
For Gradle an init script (`-I`, nothing in your build files changes) applies the `jacoco` plugin to every
`java` project and makes the report cover **all modules' classes**, since a test may exercise its dependencies.
For Maven the `jacoco-maven-plugin` goals are invoked directly. This catches reflection, `Class.forName`,
service loaders and DI-created classes that the import graph cannot see. Because JaCoCo cannot vouch for
compile-time constants (`static final`, `const val`), `inline` code, statement-less classes (interfaces,
annotations) or test helpers (only main classes are measured), those files stay attached to every test that
statically depends on them. Verified with a multi-module Gradle 8 build (Java and Kotlin) and Maven builds on JDK 17. Not supported: Android modules (no `java` plugin, so they fall back to the graph).
For multi-module Maven builds one shared exec file collects the whole reactor (`-pl <module> -am`) and a
report is produced per module, so a test executing code in a dependency module is still seen. Verified on
a two-module Maven build. JVM recordings are file-level (no function-level breakdown yet).

**Rust:** each integration test (`tests/*.rs`) and each file with inline `#[cfg(test)]` tests runs alone under
`cargo llvm-cov` (inline files filter by module path, so they run the file's tests plus any whose module path
matches). Needs `cargo-llvm-cov` and the `llvm-tools` rustup component. Rust has no reflection, so the gain is
narrowing, not catching hidden dependencies: a test that imports a module but never runs the code that uses
`heavy.rs` is not selected when `heavy.rs` changes. Constants/statics, `macro_rules!`, `include_str!` users and
everything under `tests/`, `benches/` and `examples/` (llvm-cov leaves those out) stay attached to tests that
statically depend on them. File-level only.

**Tests that start other processes** (Rust `Command::new`/`CARGO_BIN_EXE_*`, Python `subprocess`/`os.system`,
JVM `ProcessBuilder`) cannot be measured through their children, so `record --coverage` records them as
depending on every file of the project: they run on any change. Node children inherit the V8 coverage
environment, so Jest/Vitest are measured normally.

Deliberately not recorded: Go, Swift and Dart resolve imports at compile time, so the static graph is
already exact there (and statement-less files such as Go constants never appear in coverage output,
which would make recordings *less* safe). Zig and Playwright are not implemented.

## Quick start

```bash
cd your-repo
trimtest init                  # writes a commented trimtest.toml
trimtest record --coverage     # run the suite once and learn what each test executes (use --run for static only)
# ...edit some code...
trimtest select                # which tests that change reaches, and why
trimtest run                   # run just those
```

`init` adds `.trimtest/` to your `.gitignore`; keep it out of git. In CI use
`trimtest run --base origin/main`, which needs no recording. Always keep a scheduled full run as the safety net.

## Install

```bash
# prebuilt binary (Linux and macOS, x86_64 and arm64): verifies the checksum, installs to ~/.local/bin
curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/main/install.sh | sh
#   TRIMTEST_VERSION=v0.1.0 pins a release; TRIMTEST_INSTALL_DIR=/usr/local/bin changes the target

# from crates.io (needs a stable Rust toolchain)
cargo install trimtest

# latest main, or a checkout
cargo install --git https://github.com/RabinApps/trimtest trimtest
cargo install --path crates/trimtest-cli
```

Binaries and checksums are also on the [releases page](https://github.com/RabinApps/trimtest/releases).

trimtest drives your project's own runner and coverage tools; it installs none of them. Install what the
projects you run it on need:

| Ecosystem | Needed for selection | Needed for `record --coverage` |
|---|---|---|
| Python | `pytest` | `coverage` |
| JS/TS | Node + Jest, Vitest or Playwright | same (V8 coverage, nothing extra) |
| Rust | `cargo` | `cargo-llvm-cov` and `rustup component add llvm-tools-preview` |
| Java/Kotlin | JDK + Gradle (or `./gradlew`) or Maven (or `./mvnw`) | same; JaCoCo is fetched by the build |
| Go, Swift, Dart/Flutter, Zig | the language's own toolchain | no recorded tier |

Linux and macOS only; Windows exits with a message (use WSL).

## Usage

```bash
trimtest init
trimtest detect            # which projects were found
trimtest record --run      # run everything once; record baseline only if green
trimtest record --coverage # same, but per-test (Python/Jest/Vitest) to learn what each test executes
trimtest select            # what would run, and why
trimtest run               # run only the affected tests
trimtest run --base origin/main   # PR mode, no map needed
trimtest explain tests/test_core.py
```

### More commands and flags

```bash
trimtest check                         # validate trimtest.toml (errors name the file and key), list detected projects
trimtest select --strict               # run everything if a change is not known to affect any test
trimtest select --format github        # append any/count/matrix to $GITHUB_OUTPUT
trimtest select --exit-code            # exit 1 when something is selected, 0 when nothing is
trimtest run --project pytest@api      # only matching projects (repeatable; alias --only)
trimtest run --shard 2/4               # a stable quarter of the selected tests (for CI matrices)
trimtest run --timeout 600             # kill a runner command after 600s (and everything it started)
trimtest run --total-timeout 1800     # stop the whole run after 1800s; unstarted commands count as failed
trimtest record --update-if-green      # run the affected tests, re-record only if they pass
trimtest --verbose|--quiet ...         # more or less output; run prints a timing summary
trimtest explain pkg/util.py           # a test (all reasons, evidence tier) or a changed source file
```

### Exit codes

| code | meaning |
|---|---|
| 0 | everything selected ran and passed (or nothing was selected) |
| 1 | a test failed (`select --exit-code`: something was selected) |
| 2 | trimtest itself failed (bad config, no project found, git error, ...) |
| 3 | selection is uncertain: a selected test cannot be run by the runner |

### When everything runs

trimtest runs the whole suite (per project) instead of guessing when it cannot trace a change:
no baseline recorded yet, a full-run trigger changed (lockfile, build config, `[full_run] extra`),
a tracked path git reports is not a source file we parse (submodule bump, ignored path),
`--strict` / `on_unobserved = "full"` with a change no test is known to reach, and **a tracked file
was deleted that no test is known to depend on** (it can still break the build, for example a Cargo
`[[bench]]` target). A project with no tests runs nothing.

### `trimtest.toml`

All keys are optional; unknown keys are errors. Top-level keys must come before the first `[table]`.

| key | meaning |
|---|---|
| `ignore = [globs]` | files that are never tracked |
| `tests = [globs]` | extra files that are tests |
| `import_roots = [dirs]` | extra Python import roots |
| `respect_gitignore = false` | also track gitignored files |
| `on_unobserved = "full"` | run everything when a changed file reaches no test (default `"warn"`) |
| `timeout = secs` | kill a runner command that runs longer (and its descendants); its tests count as failed. `run --timeout` overrides; 0 = no limit |
| `total_timeout = secs` | stop the whole run after this long: the running command is killed (with its descendants), the rest are not started, and their tests count as failed. `run --total-timeout` overrides; 0 = no limit |
| `max_depth = n` | how deep project markers are searched (default 6) |
| `[full_run] extra = [globs]` | files that force a full run |
| `[map] "api/**" = ["web/e2e/**"]` | changed glob -> test globs (suites with no import link) |
| `[runner] python = "uv run"` | command prefix per runner (`python`, `js`, `jest`, `vitest`, `playwright`); detected from lockfiles otherwise |
| `[[project]] kind = "python"`, `dir = "svc"` | force a project the markers cannot find |

A project nested under another is its own project unless it is a workspace member of it
(npm/pnpm/yarn workspaces, `go.work`/`replace`, uv/PDM workspaces, Cargo and Gradle/Maven modules).

### Supported and unsupported

| | static | recorded (`--coverage`) | function-level |
|---|---|---|---|
| Python (pytest) | yes | yes | yes |
| JS/TS (Jest, Vitest) | yes | yes | yes (by function name) |
| Playwright | yes (`[map]` for E2E) | no | no |
| Rust | yes | yes (`cargo llvm-cov`) | no |
| Java/Kotlin (Gradle, Maven) | yes | yes (JaCoCo) | no |
| Go, Swift (SwiftPM), Dart/Flutter, Zig | yes | no | no |

Not supported: **Windows** (trimtest exits with a clear message; use WSL or a Linux/macOS runner),
Xcode-only Swift projects without `Package.swift`, Android-specific test runners.
Recordings are tied to the coverage tool version and the commit they were made at; against another
`--base` they are ignored with a warning.

## Status and limits

Runner invocations verified end to end against real toolchains: `go test`, `swift test`, pytest with
coverage.py, Jest 29, Vitest, Playwright (real Chromium), `cargo test` with `cargo llvm-cov`, and
Gradle 8 and Maven 3 with JaCoCo. The Flutter/Dart and Zig commands are covered only by
`--dry-run`/unit tests so far. The `phase8` (Jest, Playwright) and `phase10` (Maven, Gradle) tests skip
themselves when their tool is missing; point `TRIMTEST_JEST_DIR`, `TRIMTEST_PLAYWRIGHT_DIR` or
`TRIMTEST_GRADLE_BIN` at an install to run them. trimtest passes `-Dorg.gradle.vfs.watch=false` to Gradle,
because its file watcher can miss an edit made right after a build and run stale classes.

The bench ([bench/RESULTS.md](bench/RESULTS.md)) mutates real open-source projects and checks that the
selected tests catch every failure the full suite does: zero misses on both tiers so far.

This is the **static tier** from [PLAN.md](PLAN.md): precise where imports are explicit (Dart, Go,
TS/JS, Rust, Python), module-level for Swift, and conservative around dynamic features
(reflection, DI, `eval`, macros, named Zig modules, Playwright E2E). The recorded tier is described above and covers Python, Jest, Vitest, Java/Kotlin and Rust. Always keep a nightly full
run as a safety net. Selection granularity is file-level, except Python tests with a `--coverage` recording (function-level).

## CI

See [examples/github-actions.yml](examples/github-actions.yml).
