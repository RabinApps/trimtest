---
title: Static vs recorded tier
description: The static import graph, the recorded coverage tier, which languages have which, and what falling back to the static graph means.
---

## Static tier

The static tier uses only the import graph. It needs no recording and works with `--base <ref>`. It is precise
where imports are explicit (Dart, Go, TS/JS, Rust, Python), name-based for SwiftPM (below), module-level for
Objective-C and Xcode, and conservative around
dynamic features (reflection, dependency injection, `eval`, macros, named Zig modules, Playwright E2E).

### SwiftPM

Swift has no per-file imports inside a module, so a file depends on the files that declare a name it uses: types,
top-level declarations, extension members, and, for extensions, the extended type or the project protocol conformed to.
Only the file's own target and the targets it depends on in `Package.swift` count; dependencies that are computed
rather than written out are not restricted. A dependency added to a target after it is declared, by a name the manifest
spells out (`package.targets.first { $0.name == "X" }?.dependencies.append("Y")`), adds exactly those names; a computed
one unrestricts that target. A `#if` in the manifest does not unrestrict anything, and `package.dependencies` changes
do not touch a target. If the manifest computes a target's name or `path:`, or sets a target's path or name
afterwards, no target is restricted. Code in a non-test target never reaches a test target's files. `private` and `fileprivate` declarations are not reachable by name, and a
member added by an extension of a project class, struct, enum or actor is reached through that type.
trimtest reads the syntax, not the compiler's types, so a common member name can link more files than the compiler
would. It falls back to the whole module when names cannot carry the dependency: macro targets, C-family sources,
`NSClassFromString`, `objc_getClass` and `NSSelectorFromString` with a computed name (a literal class name `Name` or `Module.Name` given to `NSClassFromString` or `objc_getClass` called by its bare name (`Foundation.NSClassFromString` is not), not a mangled `_Tt` one, in a file that parses, links the Swift files that declare or extend that class and every Objective-C file that implements a class; `NSSelectorFromString` always links everything), subscripts and operators added to types the project does not own, and a changed file
that no test reaches by name; a link made only because a test looks something up at run time does not count as a
name. A file the grammar cannot read inside a function body is read as usual with those bodies taken as plain words, when that repair works; repair can fail (an unterminated string, or `#/` or `\/` anywhere in the file), and the file is then read word by word like any
other file that does not parse; any
other file that does not parse is read word by word. `trimtest explain --hubs` shows which
changed files select the most tests and through what.

`record --coverage` on macOS builds once and runs each XCTest file with `xcrun xctest`. Files using Swift Testing or
nested test classes, a `[runner] swift` with anything beyond `--build-system` and `--parallel`, and a launch that
fails go through `swift test` instead.

#### Large packages: record coverage

In a large package, names link most library files to each other, so the static tier can select nearly every test for a
small library change. This is common when the library is a single large target: `select` then reports something like
`swiftpm: 476 of 482 tests selected` for a one-line edit, and the run saves little time. `select` prints a hint on
stderr when most selected tests come from the static graph and none of the selected tests has tier `recorded`. Recorded coverage is what narrows it:

```sh
trimtest record --coverage --lenient
```

`--lenient` carries on when a test file fails when run on its own; without it, one such failure means no baseline is
saved. Those files are not measured and keep using the static graph. It is still an error when every test file of a runner fails that way and none is measured: then the runner itself
cannot start, and a baseline with nothing measured would only look like a recording that does not help.

In a large SwiftPM package, changing one line of behaviour in a library file can select most of the test files
statically and far fewer with a recording. How many depends on how your code is connected.

Know the costs before you rely on it:

- **Time.** The first recording of that package took about an hour and a half. Later recordings re-measure only the
  tests whose test file or executed files changed.
- **Disk.** It needs a full build with coverage instrumentation (3.4 GB for that package).
- **A floor of always-selected tests.** A test file that [starts other processes](#tests-that-start-other-processes)
  is recorded as depending on every project file, so any source change selects it. That package had 14 such files.
- **Small changes elsewhere can select more.** A change in an executable that selects only its own tests statically
  also selects those 14 with a recording. `--tier static` ignores recordings.

## Recorded tier

`trimtest record --coverage` runs every test file on its own under the ecosystem's coverage tooling and stores
the files it actually executed: `coverage.py` for pytest, V8 coverage for Jest and Vitest, `cargo llvm-cov` for
Rust, JaCoCo for Java and Kotlin, `bun test --coverage` / `deno coverage` (lcov) for Bun and Deno, Ruby's own `Coverage`
module, a loaded-files log for PHP and the coverlet collector for .NET. `select` and `run` then use those measurements for any test with a valid
recording (`--tier static` ignores them). Recordings:

- catch dependencies the import graph cannot see (`importlib.import_module`, `await import(variable)`, reflection,
  service loaders, DI-created classes),
- skip imports that never executed (for example type-only imports erased by the compiler),
- are ignored if the test file changed since, if the coverage tool version changed, or if you compare against
  another `--base`; those tests fall back to the static graph.

Measuring one test file at a time is slow for a large suite. `--jobs 4` measures up to four at once, for Jest, Vitest,
Mocha, `node:test`, pytest and Go. Use it only when your tests can run at the same time: two that need the same port,
database or file would fail, or wait for each other.

With Vitest's `typecheck` on, Vitest runs `tsc` over the whole project for every test file. While recording, trimtest lets it
run once per project and skips it after that, because the types decide nothing about what a test executes. If that check fails, the
next test runs it too, so type errors still show up as failed tests. On Windows the checker runs for every test.

Re-recording keeps every recording whose test file and executed files are unchanged and re-measures the rest
(`--remeasure` forces everything). `record` baselines the tree *after* the run, so files tests create, like
`Cargo.lock`, are not seen as changes.

## Which languages have which

| | static | recorded (`--coverage`) | function-level |
|---|---|---|---|
| Python (pytest) | yes | yes | yes |
| JS/TS (Jest, Vitest) | yes | yes | yes (by function name) |
| Playwright | yes (`[map]` for E2E) | yes (Chromium pages and the test worker; only adds to the static graph) | with `by_function` |
| Rust | yes | yes (`cargo llvm-cov`) | yes |
| Java (Gradle, Maven) | yes | yes (JaCoCo) | yes (by method signature) |
| Kotlin (Gradle, Maven) | yes | yes (JaCoCo) | yes (by function signature) |
| Go | yes | yes (`go test -coverprofile`) | yes |
| Dart, Flutter | yes | yes (`dart test --coverage`, `flutter test --coverage`) | yes |
| Swift (SwiftPM) | yes | yes (`swift test --enable-code-coverage`) | yes |
| Objective-C (SwiftPM targets) | yes | yes (same tool, file-level) | no |
| C, C++ (Meson) | yes | no | no |
| Zig | yes | no | no |
| Python (unittest, nose2, behave) | yes | yes (coverage.py) | yes |
| Mocha, `node:test` | yes | yes (V8 coverage) | yes (by function name) |
| Bun | yes | yes (`bun test --coverage`, lcov; file-level) | no |
| Deno | yes | yes (`deno test --coverage`, lcov; file-level) | no |
| Cypress, WebdriverIO | yes (`[map]` for E2E) | no | no |
| Flutter Patrol | yes | no (needs a device) | no |
| Maestro, Detox, Android instrumented | yes | no (needs a device) | no |
| Ruby (RSpec, Minitest) | yes | yes (Ruby's `Coverage`, loaded files; file-level) | no |
| PHP (PHPUnit, Pest) | yes | yes (files each PHP process loaded; file-level) | no |
| .NET (xUnit, NUnit, MSTest) | yes | yes (coverlet collector, Cobertura; file-level) | no |
| Elixir (ExUnit) | yes | no | no |
| SQL / PostgreSQL (pgTAP, psql scripts) | yes | no | no |
| Shell scripts (bats, shunit2, plain) | yes | yes, on Linux (`strace`, every file a test opens; file-level) | no |
| C, C++ (CMake with CTest) | yes | no | no |

## Soundness of the file-level recordings (Ruby, PHP, .NET, Bun, Deno)

Coverage tools report executed lines, and several kinds of change affect a test without ever executing a line of
their own file. These recordings therefore never treat "absent from the report" as "not used" for them; the files
below are recorded as *opaque*, and an opaque file the test statically depends on stays a dependency:

- every file that is not source of that language (templates, JSON, YAML, fixtures, SQL, CSS, ...), because a
  coverage tool cannot see data being read,
- constants and enums that the compiler or bundler inlines (.NET `const`, Bun constants), interfaces and structs
  without executable lines, and code excluded from coverage on purpose (`[ExcludeFromCodeCoverage]`, generated code),
- helpers of the test project itself, which coverlet never instruments,
- for Deno, every TypeScript file unless the project's test task passes `--no-check`: `deno test` type-checks the
  whole module graph, so a changed type in a file that never loaded can still fail the test.

A measurement that cannot be trusted falls back to depending on every project file: Ruby and PHP when no report was
written (killed process, hook bypassed), Ruby when the test forks a child that never reports or starts another
program, and any of them when the test source starts a child process (`system`, `shell_exec`, `Process.Start`,
`Bun.spawn`, `Deno.Command`, ...). These adapters return no recording at all, so the test keeps its static graph, when:

- Ruby: the project already drives simplecov or `Coverage` (`.simplecov`, `Gemfile`, `spec_helper`/`test_helper`
  mention it), or the scratch path contains a space.
- PHP: the runner is wrapped (`[runner]` prefix other than plain `php`).
- .NET: the test project does not reference `coverlet.collector` (trimtest never edits your project files), also
  through `Directory.Build.props` / `Directory.Packages.props`; or it uses `coverlet.msbuild` or a `.runsettings` file.
- Bun: `bunfig.toml` mentions `coverage` (an ignore pattern would hide executed files).
- Deno: the task passes `--coverage`.

PHP deliberately does not use a pcov/xdebug clover report: a line driver cannot tell a class loaded only for its
constants (no line of it runs) from a file never loaded, so a changed constant would be missed. The log of files each
PHP process loaded (`get_included_files()`, written by an `auto_prepend_file` that reaches PHPUnit's child processes
through `PHP_INI_SCAN_DIR`) is a superset of what ran, needs no extension, and is sound. Ruby likewise uses the
stdlib `Coverage` module that simplecov wraps, so no gem is needed and a project's simplecov filters cannot hide
files. Both record whole files (a loaded file counts as used), so selection is not function-level.

## What "falls back to the static graph" means

Zig, Cypress, WebdriverIO, Elixir, SQL and C/C++ (and shell scripts on macOS and Windows) have no recorded tier, so they use the static graph; so does any other language where `record --coverage` has no support. They do **not** run every test: the
graph decides, and the safety rules still apply. Go, Swift and Dart resolve imports at compile time, so the
static graph is already exact there, before any recording. Statement-less files such as Go constants never appear in coverage output,
which would make recordings *less* safe, so they are deliberately not recorded.

## Tests that start other processes

Tests that spawn child processes (Rust `Command::new`/`CARGO_BIN_EXE_*`, Python `subprocess`/`os.system`, JVM
`ProcessBuilder`, Swift `Process()`/`Pipe()`) cannot be measured through their children. In a static selection, a
test that can reach such code through its imports depends on every file. `record --coverage` records a test that way
when its own file starts processes, or when it ran code that does: a function in a library that the test imports but
never calls does not count. Where the coverage tool cannot tell which functions ran, the whole executed file counts.
The same holds for a JavaScript or TypeScript test that calls a bundler (see
[Tests that bundle code](/languages/javascript/#tests-that-bundle-code)). A recording made by an earlier version is not trusted for such a test until `record` measures it again. Node children inherit the V8 coverage environment, so Jest
and Vitest are measured normally.

A SwiftPM file of a package target (test, `.executableTarget` or library) is only run by a process from build output. A test that starts processes
therefore depends on them through those processes only when its test code (the test, or a helper only tests use)
looks for that output: `Bundle(for:)`, `Bundle.allBundles`, `Bundle.main.bundleURL`, `productsDirectory`,
`BUILT_PRODUCTS_DIR`, a `.build/` path, `swift run` or `swift build`, a `...BIN...` environment variable, or a
package script that does one of these. A library edit reaches a test that starts processes only by the names the
test uses, like any other test. If your tests receive a binary's path some
other way, name the build output in the test helper that reads it.

For Swift, the static tier follows names declaration by declaration, and a member through the values of its type: a
change to `Session.run` does not reach a local or another type's method called `run`. Protocols, superclasses and
generic code still pass it on. A change to something the engine or the app reaches (a hub type) reaches a large share
of the tests that way, and `select` says so when more than 80% of a project's tests are selected by name links
alone. Run
`trimtest record --coverage` (and share it through the baseline cache) and the same edits select only the tests
that executed the changed function: on a 594-test package, real edits selected 3 to 22 tests with a recording against
all 594 without one.
