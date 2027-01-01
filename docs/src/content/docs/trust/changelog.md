---
title: Changelog
description: "trimtest release notes: new language and runner support, selection and soundness fixes, and changes to CI behaviour in each version."
---

## 0.1.17 - 2027-01-01

- In Go's own repository (`module std`), imports between the standard packages are followed. Before, a change in `strings` did not select the tests of
  packages that import it. As nearly every test there reaches code that starts processes, most changes now run the whole suite.
- Two projects of one repository, where one is built from the other by a path (`core = { path = "../core" }`), are now linked for Python (uv, Poetry,
  Pipenv, requirements files), Rust, JavaScript (`file:`, `link:`), PHP (Composer `path` repositories), Ruby, Gradle, Swift, Elixir and Zig. Before, a change in `core` did not select the tests of the project that uses
  it, and said nothing when `core` had tests of its own. Such a change now runs every test of the projects built from it, directly or through another.
- In the repositories of Rust, Kotlin, Zig and Elixir themselves, a change in the standard library selects the tests that use it without importing
  it: Rust's and Kotlin's prelude, Zig's `@import("std")`, and Elixir's applications, which run on one another.

## 0.1.16 - 2026-12-31

- A change to comments or layout only now selects the tests that start other processes or bundle code, because those programs
  can read comments: a bundler warns about a misplaced `@__PURE__`, and a test can fail on that. Other tests are still not
  selected. Record again to turn it on. Found by bringing back a bug that zod had fixed.
- `select` no longer walks the whole project again for each file that reads a changed one. In large repositories where
  hundreds of tests read the same directory, choosing the tests could take more than 10 minutes. `reasons` now names one
  chain per changed file that was read, not one for every file that read it. Which tests are selected does not change.
- The Linux binaries from npm, PyPI, Homebrew, `install.sh` and the GitHub release read large repositories up to about four times faster. They are static
  musl builds, and musl's memory allocator slows down when files are read on several threads. They now use mimalloc.
- TypeScript recordings: a changed function overload counts as a type, which does nothing at run time, instead of as code that
  runs on import. A private object that has methods (`const memo = { run() {} }`) selects only tests that ran code reading it,
  also behind `export *`. On 30 zod commits this skips 62% of the test files instead of 55%.
- `record --coverage` with Vitest's `typecheck` on runs the type checker once per project instead of once per test file. The
  recording holds the same data; zod takes about 6 minutes instead of 12.5 with `--jobs 4`. Not on Windows yet.
- Playwright recordings: a web worker that ended right after it started could be left out of the recording, with the
  scripts it loaded, so an edit to one of them skipped the spec. Such a spec now depends on every file.

## 0.1.15 - 2026-12-31

- C and C++ projects built with CMake are supported (experimental): trimtest reads from a configured build directory what each CTest program is built from, builds only the selected programs and runs their tests. Without a configured build directory every test runs. `[cmake] build_dir` names the directory.
- trimtest is much faster on large repositories. It reads and parses each file once, on all cores, instead of once for
  every project that uses it. JavaScript workspaces with many packages and .NET solutions with many projects, where it
  could take more than 15 minutes, gain most. What it selects does not change.
- trimtest no longer stops with an error on a Rust file that has a string with a line starting with "use". Such a line
  could also hide the real `use` after it, so that a change missed a test; it no longer does.
- Python tests in a project without `pyproject.toml`, `conftest.py` or another config file are now found, when they use
  unittest or import pytest. They run from the directory that holds their `tests` directory. To leave such a project
  out, name it in `exclude_projects`.
- Tests of Vite+ projects (`vite-plus/test`) are now found, and run with `vp test`.
- Go recordings: a test depends on every project file only when it ran code that starts a process. A file that merely
  imports `os/exec` or names it in a comment, one that was loaded without running any of its functions, the other tests
  of the same package and the test files of other packages no longer count.
- C and C++ projects built with Meson are supported: `trimtest` finds the tests in `meson.build`, follows their sources,
  linked libraries and `#include` lines, and runs the affected ones with `meson test`. Static tier only.
- A project whose script only starts Bun in a nested package (`bun test --cwd tests/smoke/bun`), or that merely
  contains a nested package with `bun:test` or `node:test` files, no longer counts and runs the tests of every nested
  package a second time.
- JavaScript and TypeScript: a constant that a file keeps to itself no longer selects the tests of everything that
  imports the file through `export *`. It must hold a plain value (a literal, a function, or an array, object, `Set` or
  `Map` of those); one that is computed by other code still counts for every importer.
- Where Vitest or ts-jest checks types, the same holds for a private constant, type or interface that is added or removed
  together with the functions that use it, when they use it only in their bodies and their return types are written out.
- `trimtest record --coverage --jobs N` measures up to N test files at once, for Jest, Vitest, Mocha, `node:test`,
  pytest and Go. The default stays one at a time.
- A source file that a grammar cannot finish reading no longer hangs trimtest. Some small Kotlin files with a syntax error
  did. Such a file is now treated like any other file that cannot be read, which selects more tests.
- Very deeply nested code and very long expressions no longer crash trimtest with a stack overflow.
- Swift files with long expressions or large tables are read faster.
- A `%` directly before a non-ASCII character in a script or source-map address no longer stops a recording.
- Large broken Swift and Kotlin files (unclosed comments, long runs of one word) no longer keep trimtest busy for
  minutes. They are treated like any other file that cannot be read.
- A glob in `trimtest.toml` that is too large to compile is reported as invalid instead of crashing trimtest.
- Vitest recordings with `typecheck` on: a test is now selected for the code it ran. What only the type checker can
  notice, such as a changed type, selects one type-checked test for each affected Vitest project instead of every test,
  because Vitest checks the whole project whichever test starts it. Record again to get the full effect.
- Playwright and other end-to-end suites: a changed app file that one spec reaches is still reported as `unobserved` when
  another spec was not selected and may use it, so `--strict` runs the suite. Before, one spec that started a process or
  imported a helper from the app hid the warning for all the others. A `[map]` rule or a recording settles it. The JSON
  output lists these files in `partly_reached` too.
- `check` and `detect` point out Playwright configs whose specs open an app that nothing links them to, with a `[map]` block
  to start from.
- Playwright: every spec depends on the script that `webServer.command` starts and on what it imports, when the command names
  one plainly (`node server.js`, or a `package.json` script that leads to one).
- Playwright recordings: a spec that also runs in WebKit or Firefox keeps what its Chromium pages ran. Before, the whole
  recording was dropped.
- Playwright recordings: the scripts of web workers are recorded, so a page with one no longer makes the spec depend on every
  file. Shared workers now do; before, they were missed.
- Packages: the changelog on pub.dev lists every release, not only the newest one.

## 0.1.14 - 2026-12-30

- A changed `conftest.py` that selected the tests in its directory was also listed under "changed files no test is known to reach", so a passing `run` exited 3, and `--strict` or `on_unobserved = "full"` ran the whole suite. It now counts as reached, and so does a changed file that only a `conftest.py` imports, a package `__init__.py`, and the equivalents in other languages (a file `.rspec` requires, Pest's `Pest.php`). Which tests are selected without `--strict` does not change. A `conftest.py` with no test below it is still reported.
- When a change touched two or more files that force a full run (two CI workflows, or `Makefile` and `pyproject.toml`), only the first counted as covered by it. The others were listed under "changed files no test is known to reach", so a passing `run` could exit 3, and `--strict` or `on_unobserved = "full"` could run projects the change does not affect. Every such file now counts as covered. Which tests are selected without `--strict` does not change.
- When one project ran in full (a changed `pyproject.toml`, say) and another file that its tests reach had changed too, that file was listed under "changed files no test is known to reach" if another project did not run in full, or with `--shard`. A passing `run` then exited 3, and `--strict` or `on_unobserved = "full"` ran every project. Such a file now counts as reached, and so does a deleted source file that made its project run in full. A file no test reaches is still reported, and still makes `--strict` run every project. Which tests are selected without `--strict` does not change.
- Fixed missed tests in JavaScript and TypeScript: a test that calls a bundler (esbuild, Rollup, Vite, webpack and others), itself or through a helper, now depends on every file of the project, as a test that starts a process does. What it bundles is named by a path, a string or a package's build output, so neither the static graph nor a recording saw it. Tests that reach such code, or code that starts processes, run on every change until `trimtest record --coverage` measures them again. Found on zod, whose bundle tests use the built package.
- Releases no longer leave PyPI behind when GitHub has no free macOS runner, as happened with 0.1.11 and 0.1.13 until the job was re-run. The macOS and Windows wheels are now checked before any channel publishes, and a release that misses a channel for any reason ends in a failed job and an open issue that names it.
- Vitest: a config built from other files is now read: `projects` entries that name a folder, a glob (`"packages/*"`) or a config file, `mergeConfig(base, {..})` with a base config imported by relative path, and `extends: "./file"`. Such a config used to give "cannot read which tests `vitest.config.ts` includes" and a full run on every change. The setup files and aliases of the files it is built from count too, a change to one of them runs the whole suite, and a part that cannot be read still means a full run. Found on zod, where every change selected all 205 test files.
- Vitest: the files that `typecheck.include` names (`*.test-d.ts` by default) are tests when `typecheck` is enabled. Editing one selected nothing.
- Vitest: the "cannot read" warning is no longer printed for the config of a workspace member that is not run on its own.

## 0.1.13 - 2026-12-29

- JS/TS: the launcher for Jest, Vitest, Playwright, Mocha, Cypress, WebdriverIO and Detox now follows the package manager the project declares (`packageManager`, or `devEngines.packageManager`, in the nearest `package.json`) before its lockfile. A project that keeps a `pnpm-lock.yaml` and declares another manager got `pnpm exec`, which refuses to run there, so every test failed to start and `record --coverage` measured nothing. A declared manager trimtest has no launcher for runs the tools with `npx`. `[runner]` in `trimtest.toml` still wins. Found on zod, which declares `nub`.
- `trimtest record --coverage --lenient` now fails when every test unit of a runner fails when run alone and none is measured, instead of writing a baseline with nothing recorded and exiting 0. That case means the runner cannot start (a launcher the project refuses, a missing tool), and it made a broken setup look like "recording does not help". `--lenient` still skips single tests that fail on their own. Found on zod.

## 0.1.12 - 2026-12-29

- New `exclude_projects = [globs]` key in `trimtest.toml` leaves projects out by the names `trimtest detect` prints, for example `["gradle@android", "xcode@ios/*"]`. `ignore` stops tracking files, but a marker file in an ignored folder still made `detect` and `check` list an empty project. An excluded project is not listed, selected or recorded by any command, and its tests never run; `trimtest check` warns about an entry that matches no project (#150).
- JS/TS recordings: a function passed to a top-level call (`export const User = define("User", (inst) => { .. })`) is a unit of its own under Vitest, and for plain JavaScript under Mocha and `node:test`. An edit inside one selects the tests that ran it instead of every test that loads the file. When its place among the module's functions is not certain, it counts as executed, as before.
- Vitest recordings: a changed TypeScript `interface`, `type` or `import type` selects no recorded test when nothing in the project can turn a type into code or a failure (no `typecheck`, no Vite plugins, no decorators with `emitDecoratorMetadata`, a config trimtest can read). Added types no longer renumber the statements after them.
- The recorded map is now format 7, because it can hold types. Older maps are still read, but a change to a TypeScript file with types can select more tests than before until you run `trimtest record --coverage` again. An older trimtest does not read the new format.
- JS/TS: a TypeScript file with `in` or `out` variance markers on its type parameters (`interface Box<out T>`, TypeScript 4.7) is read again. The parser rejected it, so trimtest assumed that the file imports everything, and every test that reached it ran on every change. Found on zod, whose core files all use them.

## 0.1.11 - 2026-12-25

- The install tabs on the docs site now open on the visitor's own platform (Windows, or macOS and Linux). A tab you picked earlier still wins.
- Fixed missed tests in JavaScript and TypeScript repositories without a workspace: a relative import that leads into another project (`import { Result } from "../../web/src/result.tsx"`) is now followed, so a change there also selects the tests of the importing project.
- Fixed missed tests that read source files as text (`readFileSync("../src/a.ts")`, `globSync("src/**/*.tsx")`, also through a helper): they now run when such a file changes.
- Fixed missed tests of Cloudflare Workers: a test that imports `cloudflare:test` now depends on `main` of the Wrangler config, which that import loads.
- A change to a file listed in `unobserved_exclude` no longer selects every test in the directories around it. A test that names or reads the file still runs.
- `--project` no longer reports a lockfile of a project that was not selected as untraced, which made a passing `run` exit 3.
- `record --coverage` now measures Playwright specs that never open a page, such as API and database tests (#133). It records what the Playwright worker itself runs, next to what the browser runs.
- New `[playwright] by_function = [globs]` for suites whose specs all import one package's index (#133). A change to a matching file selects the specs that ran a changed function, instead of every spec that loaded the file. What only a server runs is not measured, so link such files with `[map]`.
- Fixed `record --coverage` saying "no coverage support yet" for a project whose recordings were all still valid (#133).
- When tests rewrite files that git tracks (screenshots, golden files) during a recording, the baseline now accepts those files as they were before the run and as they were after it, and `record` names them. Restoring them no longer looks like a change (#133).
- Fixed one test file being listed by two runners when a Playwright config and `node:test` files share a directory (#135). Playwright's default file names match `*.test.js` too, so `detect` reported the same tests under `playwright` and `node-test`, and a run that selected only such a file failed with Playwright's "No tests found". A file that declares its tests with `node:test`, `bun:test` or `Deno.test` now belongs to that runner alone, and a Playwright config that matches nothing else is no longer reported as a project.
- `record --coverage` removes the `.profraw` files that appear in the project while it records. A program a test starts with a cleared environment wrote `default.profraw` there, and the next `select` ran everything under `on_unobserved = "full"`. Files that existed before, and tracked ones, are kept. Delete one left by an earlier version once by hand. A recording killed with Ctrl-C can still leave one. (issue #139)
- A Swift test whose skip or failure message only advises running `(swift build)` or `(swift run)` no longer counts as looking for build output, so it stops depending on every executable target (#106).
- SwiftPM selection follows a member through the values of its type instead of through every mention of its name (#106). Editing one method of a type with common names (`best`, `run`, `state`, `init`) used to reach locals, argument labels and unrelated types of the same name, and from there nearly every test of a large package. A protocol, a superclass, generic code and library protocols such as `Codable` still count as ways to reach it, and code trimtest cannot read keeps the old, wider rule.
- Fixed Swift members whose name is a keyword elsewhere (`copy`, `actor`, `package`) or is written in backticks (`` static let `default` ``): their users are now followed (#106).
- Fixed a missed test with `record --coverage`: a test that starts processes is recorded as depending on every file, but an edit to a single function in one of those files did not select it. Such a recording has no executed-function data, which was read as "no function of this file ran". It now selects the test on any change to a file it depends on (#106).
- `.profraw` and `.profdata` files that `record --coverage` can leave in the repository no longer enter the snapshot, so deleting one no longer forces a full run (#106).
- In a Swift file trimtest cannot parse, locals inside function bodies are no longer taken for module-wide names when the file holds multi-line or raw strings, interpolations with strings of their own, or block comments (shell scripts in test strings often do). Tests that merely used a common word such as `name` or `pid` were linked to that file, which spread "looks for build output" to hundreds of tests (#106).
- In a Swift file trimtest cannot parse, the members of a class, struct, enum, actor or protocol it declares (`var bin`, `func run()`, every `test...` method) are no longer taken for module-wide names; they are reached through the type's name, as in a file that parses. An extension's members and top-level declarations stay named (#106).
- SwiftPM: selecting a wide change no longer takes minutes. The declaration-level walk rescanned who mentions a common name once per declaration it reached, so a 60-file change to a package of 640 test files ran for more than ten minutes (0.1.8 took seconds). Each walk now answers every name once per file and keeps the users it has not reached yet, and the target visibility of a file pair is computed once. The selected tests are unchanged. (#132)
- Fixed a missed test in the coverage tier: a test recorded as depending on every file because it starts processes (its children are invisible to coverage) was ruled out when a function in a file it never ran in-process changed. A recording with no per-function data now selects the test for any change to a file it lists (#106).
- Fixed missed Playwright specs with `record --coverage`: what a page ran before it reloaded or went to another page was lost, so a spec could be left out after a change to that code. Files a document had loaded now count as run in full once the page leaves it. Playwright recordings made by earlier versions are not used any more: run `trimtest record --coverage` again.
- Fixed `run --project` exiting 3 after a full run whose tests all passed: a changed file that the project's own tests read without owning it (a script behind `include_str!` or `//go:embed`) was reported as untraced when another file, such as a CI workflow, had caused the full run.

## 0.1.10 - 2026-12-20

- Selection: in a monorepo, a lockfile or CI workflow changed above the project (the project sits below the repo top) now forces a full run, as it already did at the repo top. Those files were hidden by `git diff --relative`, so the project kept a stale selection. Unrelated files above the project (a sibling's files, a README beside the parent) still do not force a run.
- Faster `select`, `detect`, `explain` and `record` when files depend on every file (an unreadable alias, a computed import): the graph stores one marker per such file instead of an edge to every other file in every project, so time and memory stay close to a project without the fallback (a 20-package pnpm workspace with 20 Vitest projects: 45 s and 6.1 GB before, 3.4 s and 87 MB now). The selected tests are unchanged. The map format is now version 5; this version still reads version 4 maps, but older trimtest versions ignore a version 5 map. (#125)
- Added `docs/src/content/docs/trust/benchmarks.md`: published soundness and selection numbers from `bench/RESULTS.md` (mutation-based bench, zero misses, Wilson intervals, sample-size caveats).
- Updated `docs/src/content/docs/trust/limits.md`: new "Flaky tests are not detected" section stating trimtest does not detect flakes, how to combine with a detector, and a link to the research page.
- Updated `docs/src/content/docs/guides/shared-baseline-cache.md`: GitHub Actions `actions/cache` example for `.trimtest/`, plus merge-queue and nightly full-run safety-net guidance.
- Updated `docs/src/content/docs/agents/for-ai-agents.md`: `trimtest explain <test> --json` for machine-readable edges and evidence tier, so agents can self-correct on a suspected miss.
- Selection: a changed `.cargo/config*` or `rust-toolchain*` at or above the project forces a full run, and so does a change in a directory an adapter declares as `external_roots` (a path dependency outside the project).
- Selection: a scope file (such as `conftest.py`) added or deleted since the recording widens the tests below it, because a recording only knows the files that existed when it was made.
- Run: an adapter can declare a non-zero runner exit as "no test matched" (`tolerates_exit`); such a run is not a failure, and the proof-it-ran check still applies.
- Dart: tests pin that a changed data file which only a dynamically built path (`loadFixture('$dir/$name')`) could read is either run (the test sits in its directory) or reported as unobserved, so `--strict` and `on_unobserved = "full"` still run the suite, and that URL strings tie no data file to a test. No behaviour change.
- Dart: `trimtest run --full` on a pub or melos workspace now runs `dart test` / `flutter test` in the root (when it has a `test/` folder) and in every member from its own directory, instead of only at the workspace root, which failed without a root `test/` and otherwise skipped every member's tests.
- Dart: `Isolate.spawn` no longer counts as starting a process. It runs a function inside the same VM, so a test that reaches it keeps its precise dependencies instead of depending on every file, and `record --coverage` no longer records files the test never ran. `Isolate.spawnUri` and `Process.run` still do. JVM: `ProcessHandle` alone (for example `ProcessHandle.current().pid()`) no longer counts either; `ProcessBuilder` and `Runtime.exec` still do.
- Dart: an interpolated string such as `'$base/users/$id'` is no longer treated as a file read of every changed file, which made hub files pull in nearly every test (and `explain` show chains that are not imports). An extensionless interpolated string with no literal directory reads nothing unless it is the argument of a filesystem or asset call (`File(`, `Directory(`, `rootBundle.load(`, `Image.asset(`...), where it still reads every file. An interpolated path with no literal directory and a data extension reads only files with that extension; web-like suffixes (`.com`, `.html`...) do not count as one.
- `.trimtest/last-selection.json` keeps at most 20 reasons per test (the rest are counted), so a broad selection no longer writes gigabytes.
- Dart: a catch-all read (a file that builds a path at run time for `File(`, `Directory(` or an asset load, with no literal directory) no longer counts as reading a changed `.dart` file, in any package of a monorepo. Dart source is never data, so such a recorder or cache file no longer drags in every test that imports it. Reads with a literal directory (`File('lib/$name')`) and changed data files (json, images, ...) still select the tests that import the reader.
- Dart/Flutter: a nested `pubspec.yaml` is absorbed into the outer package only when the outer `workspace:` (or `melos.yaml` `packages:`) lists it; any other (`example/`, a sibling package) now gets its own adapter instead of being skipped.
- Dart/Flutter: path dependencies are followed transitively and read from every workspace member, and their assets, `pubspec.yaml` and `pubspec_overrides.yaml` now trigger a full run.
- Dart/Flutter: `flutter_test_config.dart`, `pubspec_overrides.yaml` and `melos.yaml` are full-run triggers; pubspecs with CRLF line endings are read correctly.
- Dart/Flutter: only `*_test.dart` files under `test/` (of the package or an absorbed member) count as tests, and a file whose `@TestOn` selector rules out the VM is no longer selected, since `dart test` exits 79 ("No tests ran") for it.
- Dart/Flutter: path dependencies outside the package root are external roots (a change there forces a full run), and a "No tests ran" exit from a tag-gated file is no longer a failure.
- More files force a full run by default: `rust-toolchain*`, `.cargo/config*`, `tsconfig*.json`, `Containerfile`, `*.mk`, `CMakeLists.txt`, `*.proto`, `buf*.yaml`, `pytest.ini`, Bazel files, `Earthfile` and `trimtest.toml`. A `.github/workflows` folder at any depth counts. Built-in triggers and `[full_run] exclude` now match without regard to letter case.
- `trimtest.toml` with an unknown `[[project]] kind` now fails with exit 2 instead of a warning. On Windows, `unobserved_exclude` and the `[playwright]` paths accept `\` separators.
- Docs: moved Jest, Gradle, Playwright and SwiftPM out of "Stable" in the support matrix, noted that the Elixir benchmark shows no precision and that the Ruby, PHP and .NET recorded tiers were not benchmarked, and replaced "sound by construction" for experimental runners with what the static floor actually covers.
- Docs: corrected Rust, Java and Kotlin recordings to function-level, the Go static graph (directory-level, no build tags), the Xcode "unbuilt file" claim, and the gitignored-path limit; added Elixir, Zig, Python-runner and JS-runner sections and the Phoenix, Zig, SQL and dependency-injection limits.
- A changed file that an end-to-end suite (Playwright, Cypress, Maestro, Detox, Patrol) owns and none of its own tests reached is now unobserved, even when another adapter's unit test reached it. A `[map]` rule whose target globs match no test no longer marks the file as handled, so it is reported as unobserved.
- Cypress: a full run now also runs component specs (`cypress run --component`) when the config declares any.
- Playwright recording: popup pages and pages that already existed before recording started are marked incomplete, so the spec keeps its static graph instead of an under-recorded one.
- Detox: helpers imported through tsconfig `paths`/Jest `moduleNameMapper` aliases are linked to their tests, and files matched by a custom `testMatch` are treated as tests (an unreadable `testMatch` widens to every e2e file).
- Maestro: `android/**`, `ios/**`, `app.json`, `app.config.*` and `eas.json` force a full run; `#` lines are only dropped from the fingerprint of YAML flows, not `.js` scripts; web flows (`url:`) no longer need a device. Patrol's `.patrol.env` trigger is now anchored at the package root.
- `trimtest init` names detected end-to-end suites and shows a `[map]` rule that links app code to them.
- Elixir: Phoenix `scope` alias prefixes now resolve router entries to their controllers and LiveViews (nested scopes concatenate). A controller reaches its `*HTML`/`*JSON`/`*View` module, and files using Phoenix views/LiveView read colocated `.heex`/`.eex` templates. A `defimpl` of a protocol the project does not declare (`Jason.Encoder`, `String.Chars`) is reachable from every file, and the protocol name in `defimpl` is alias-expanded. A `test_paths:` or `test_pattern:` that is not a plain literal makes every `.exs` a test. `.erl`, `.hrl`, `.xrl`, `.yrl` and `c_src/` changes run the full suite. The `apply`, `Code.eval_*`, `File.` and `Application.get_env` checks ignore comments and string text (interpolated code still counts).
- Zig: importing a bare module name (anything but `std`, `builtin`, `root`), a computed `@import` argument, or a bare-name `@embedFile` (an anonymous import from `build.zig`) now widens. `@cImport`/`@cInclude` and `build.zig` C source lists read every C source and header. `build.zig` is treated as a test that reads the files it names (`b.path(..)`, `root_source_file`), so changing a file only `build.zig` wires in no longer selects nothing.
- SQL: scripts that read the catalogs (`pg_*`, `information_schema`) or call pgTAP `*_are()` depend on every non-test file. `runtests()` depends on every SQL file, tests included (resolved inside the adapter, no core change). `ALTER TABLE ONLY`, multi-name `DROP`, `RENAME TO`, `GRANT .. ON ALL TABLES IN SCHEMA`, aggregates, tablespaces, databases, users, groups, servers, statistics, foreign data wrappers, text-search objects, access methods and Unicode identifiers now provide their objects. A `\i` with trailing text, or whose target matches no known file, widens. Migration directories at any depth, Flyway (`db/migration`, `V1__x.sql`) and Liquibase changelogs are full-run triggers. `select tap.plan(..)` is recognized as pgTAP, and pgTAP detection ignores comments.
- A test that failed last run is retried until a run of it passes, even after `run --full`, a re-record or a new baseline. The failed-test record used to be dropped when the baseline changed, or overwritten by a run that did not include the test.
- Go: a file a recording saw but never executed is now opaque when it runs code at load (package-level `var`, `init`, blank import); cgo files fingerprint their raw source (the preamble is C code in a comment); Fortran, SWIG, `.hh`/`.hxx`, `.sx`, `.S` and `.mm` files count as part of their package; `//go:embed` patterns in quotes or backquotes may contain spaces.
- JS/TS: tsconfig `references` and sibling `tsconfig*.json` files contribute path aliases; a Jest `testMatch` with an extglob (`@(spec|test)`) is now reported unreadable instead of silently matching nothing; package.json `imports` read nested conditions; workspace globs such as `packages/*/plugins/*` and `apps/**` are expanded.
- Java/Kotlin: a test that only inherits its `@Test` methods from a base class or interface, and `@TestTemplate` methods, are now found as tests.
- Java/Kotlin: `@SpringJUnitConfig`, `@ContextConfiguration`, Spring runners and extensions, `@QuarkusTest`, `@MicronautTest`, Weld, Hilt and generated Dagger components make a test depend on every file.
- Gradle: a selected test now runs `cleanTest` first so it cannot pass as UP-TO-DATE, and the run is checked against fresh `build/test-results` XML. Android and Kotlin Multiplatform modules, whose task is not `test`, are widened instead of run by a wrong task name.
- JaCoCo: a missing report now leaves that one test on the static graph instead of aborting `record`; executed code in a file whose package does not match its directory records the test as depending on every file.
- Kotlin/Java opaque files: any `inline` modifier, MockK (`@MockK lateinit var`, `mockkStatic`, `mockkObject`) and qualified or Kotlin `mock` forms now count.
- Kotlin: top-level declarations after a same-line annotation are found, Java callers of `FooKt` (or `@file:JvmName`) link to the file, and backtick names and nested `${...}` string templates are fingerprinted whole.
- PHP: a test-named file extending a custom base class is a test; `.inc`/`.phtml`/`.module` files are tracked; `phpunit-*.xml` triggers a full run; a `<directory prefix>` rule marks the test rules unreadable; a recording whose run was killed, empty or all-skipped (checked through a JUnit report) is rejected.
- .NET: a namespace is also reachable by its dot-suffixes; custom `[*Fact]`/`[*Theory]`/`[*Test*]` attributes mark test files; records, attribute/exception types, `[assembly:]`, abstract classes and generators are untraceable by coverage; a Cobertura report whose paths resolve to no file (`/_/src`) is unmapped; `Directory.Build.props/targets` feed each project; a full run also runs test projects that no package marks.
- Ruby: Rails/Zeitwerk/Hanami/dry-system apps are found at any depth; the recorder watches `Kernel.system` and `Process._fork`; `*_spec.rb` follows the runner flag; `.rspec` `-rVALUE` is read; the bare Minitest run includes `test_*.rb`.
- `[playwright] stop_at = [globs]` stops the static import graph at matching files, so an end-to-end suite that imports
  app code through its helpers can be narrowed with `[map]` alone (#116).
- `trimtest explain <test>` says when a test is selected because it depends on every file, and names the file behind it:
  code that starts processes (with the line), a computed `require`/`import()`, or a file that does not parse. These
  were shown as a `static import chain` before (#116).
- `--project`: a changed file that no selected project reaches is no longer reported as `unobserved` (exit 3) when a project you did not select reaches it (through its tests, a `[map]` rule, or a file its tests name) or owns it, since that project's own run covers it. A file that no project owns or reaches, such as shared data or a workflow nobody traces, still exits `3`. (issue #117)
- Packages: the pub.dev package now ships an `example/` folder with a runnable example, which pub.dev shows on the package page. `packaging/pub/build.mjs` writes it next to the `pubspec.yaml` it already generated.
- Python: a literal name in `importlib.import_module` or `__import__` that is not a plain identifier (`'my-mod'`, `'.sibling'`) now depends on the project's Python files. Before, the name was ignored, so a change to the module it loaded could select no test.
- Python (pytest): a change to a package `__init__.py` selects the tests below that package, as it already did for unittest and nose2.
- Python (uv): the `members` of `[tool.uv.workspace]` and their `src/` directories are import roots. Only `dir/*` and literal member paths are expanded; other glob shapes add no roots.
- Python (pytest recording): when the project's `addopts` sets workers (`-n auto`), the recording now passes `-n 0` instead of `-p no:xdist`, which made pytest reject the project's own option and fail the recording.
- Renames: a module moved into a package `__init__.py` is recognised as a move again, instead of running the whole suite. Moving a package `__init__.py` away from its package still runs everything.
- `--reuse-results` no longer replays a pass after a data, fixture, config or lock file changed. A test can read such a file without executing a line of it, so no recording names it; any change to one now changes every cached key.
- A timeout or Ctrl-C now kills a runner's whole process group, so a descendant whose parent had already exited (reparented to init, invisible to the `pgrep` walk) no longer survives. Runners start in their own group on Unix.
- Rust: a renamed dependency (`foo = { package = "bar", path = ".." }`) now links the files of the crate it names, in `use` lines and in written-out paths. Before, an edit to `bar` skipped the tests that call it as `foo`.
- Rust: `mod x;` resolves from every target root the manifest names (`[lib] path`, `[[test]]`, `[[bin]]`, `[[bench]]`, `[[example]]`, `build.rs`) and from cargo's own `tests/`, `benches/`, `examples/` and `src/bin/` layout. A module that only sits in a directory or file named `tests`, `bin`, `lib` or `main` is no longer treated as a root.
- Rust: a file with inline tests and doctests keeps its static dependencies after recording, because the recording runs the inline tests but not the doctests. A `#![doc = include_str!("../README.md")]` file counts as holding doctests.
- Rust: a workspace crate named like a local module keeps edges to both. `include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/x"))` links `x`; any other computed `include_*!` path may name any project file. `OUT_DIR` paths are generated by `build.rs`, which already triggers a full run.
- Rust: `.cargo/config.toml` and `.cargo/config` trigger a full run for an adapter below the repo root (`svc/.cargo/config.toml`).
- Python: a `conftest.py` (or package `__init__.py`) added after a recording was made now applies to the recorded tests below it; before, a valid recording hid it.
- JS/TS: a V8 recording keeps the JSON, CSS and other non-script files a test statically depends on, credits a `dist`/`build`/`lib`/`out` script to its `src` file, and treats TypeScript as opaque under ts-jest and Vitest `typecheck`.
- `--shard i/n` prints the digest of the duration table it split by. Shard jobs that print different digests read different maps and will not partition the tests; compare the lines across jobs.
- SwiftPM and Xcode: top-level and type-body `#if` branches are now split into function and type units instead of treating the whole file as one unit. An edit inside an active branch selects only tests that executed that function with a coverage recording, and an edit to an inactive branch selects nothing. Changes to conditions or branch markers stay whole-file. Nested or malformed conditionals still fall back to file level.
- Swift: an edit to a function, property or type in a SwiftPM project is now followed declaration by declaration. It reaches the tests that use what changed, directly or through a short chain of real uses, instead of every test that names anything in the file. Changes that cannot be followed by name (attributes that are not known to be harmless, protocol requirements, subscripts, `callAsFunction`, operators, `main.swift`) keep the file-level reading, so trimtest still runs more, never fewer. A file-private declaration is reached only from its own file, and a change nobody calls selects no test but is still reported as observed.
- Swift: library files are no longer covered by every test that reaches a file that starts a process. Such a test is selected for a library edit only when it uses what changed, as for executable and test files. An edit to a `KinhinKit`-style library file now selects a handful of tests instead of nearly all.
- `select` and `run` now say so when more than 80% of a project's tests are selected by name links alone, and point at `trimtest record --coverage`, which narrows such a selection to the tests that executed the changed function.
- SwiftPM: a package built from a path (`.package(path:)`) now forces a full run when its files change, as does a versioned manifest (`Package@swift-5.9.swift`), which is no longer read as a source file. Resources (asset catalogs, strings, Core Data models, storyboards and anything a `resources:` list names) belong to their target, so editing one selects the target's tests. `--filter` names the compiled module (`Feature-Tests` is `Feature_Tests`), so a hyphenated test target no longer filters to zero tests and passes.
- Xcode: files that only a build setting names (bridging and prefix headers, Info.plist, entitlements, module maps, header search folders) belong to their target. Settings, `TEST_HOST`, `SDKROOT` and `PRODUCT_MODULE_NAME` are also read from the project level and from `.xcconfig` files. Aggregate targets are followed as dependencies. A project that references another Xcode project, or whose `project.pbxproj` cannot be parsed, now runs everything instead of dropping tests. A recording that ran no test, or whose scheme measures coverage of only some targets, is marked unmapped instead of recording that the test reaches nothing.
- `.trimtest/` now ignores itself in git (trimtest writes `.trimtest/.gitignore` when there is none), so it no longer
  shows up in `git status` in a project where `trimtest init` was never run.
- With `--base`, the changed-file count says how many of the files are untracked, `--verbose` marks each one, and
  untracked files no test is known to reach come with a hint to gitignore them. What is selected does not change.
- Vite/Vitest: two common `resolve.alias` shapes are now read, so the files that import the aliased name no longer depend on every file. A replacement built on a top-level `const here = path.dirname(fileURLToPath(import.meta.url))` (or `dirname(..)`, or `import.meta.dirname`) through `path.resolve(here, "..")` or `path.join(here, "..")` is read like `__dirname`; a constant declared with `let`, in a nested scope, or bound again anywhere in the file stays unreadable. A regex `find` that is an anchored name with no metacharacters (`/^@shared$/`) and a readable replacement without `$` is read as an alias for exactly that name; other patterns stay unreadable, and the `i`, `m` and `s` flags of a regex alias are now honoured.
- JavaScript: the word `alias` in a comment or a string of a `vite.config.*` / `vitest.config.*` (`// No alias is configured here.`) no longer makes the alias map unreadable. Before, every file importing a bare package (`vitest`, `react`, ...) then depended on every file, so a one-line change selected (nearly) every test. The same applies to `moduleNameMapper`, `modulePaths`, `moduleDirectories`, `testMatch` and `testRegex` in Jest configs. An `alias` key whose value cannot be read still widens as before. (#123)
- JavaScript: a Vite, Vitest or Jest config that only mentions a delegation in a comment or a string (`// we used to mergeConfig(base, ...)`, `'...all'`, `// import x from './shared'`) is no longer taken to load its settings from another file. Before, its whole alias map became unreadable, with the same over-selection. A real `mergeConfig(...)`, spread or relative import in code still widens.
- Docs: a new Concepts page, "Why tests matter", explains what tests are for, the main types of tests, and where trimtest fits.
- Docs: a new Concepts page, "How each language is traced and measured", draws the trace, measure and select steps for every supported language.

## 0.1.9 - 2026-12-12

- Selected tests run in a history-driven order: a test that failed on the last run comes first, then new and changed tests, and within each group recent and frequent failures from `.trimtest/history.json` run first. The same tests are selected; a missing or corrupt history keeps the old order.
- `trimtest run --junit <path>` writes a JUnit XML report: one testsuite per adapter, one testcase per selected test, with the exit status and the end of the output on a failure. See the GitHub Actions guide for publishing it.
- `trimtest run --jobs N` runs up to N independent test batches at once (default 1, unchanged). Output and the selection and exit code match a run with `--jobs 1`.
- `select --estimate` prints the estimated share of recorded test time the selection saves. It needs durations from `record --coverage`; without them it says so.
- `trimtest.toml`: `unskippable = [globs]` always runs the matching test files, reported with the reason `unskippable`. `run_full_on_default_branch = true` makes a run on the default branch select the whole suite. A pull request label that forces a full run (`trimtest-full`) is described in the GitHub Actions guide.
- `[cache] reuse_results = true` (or `trimtest run --reuse-results`) opt-in: skips a test unit that already passed under the same recorded inputs. Failures are never skipped. Never used with `--full`, `--dry-run` or `--tier static`.
- `trimtest explain <test> --graph dot|mermaid|html` draws the changed files and edges that selected the test. Capped at 200 nodes.
- A passing `trimtest run` exits `3` when a changed file that no test is known to reach was seen (the default `warn`; the selected tests still run). It was `0`. A CI step that treats any non-zero exit as a failure will now fail on such a change: acknowledge the path with `unobserved_exclude`, or pass `--strict` to run everything.
- `trimtest run --budget <duration>` (opt-in, unsound; `10m`, `90s` or seconds) runs the best-ranked selected tests that fit the recorded time and drops the rest. The run prints `NOT SOUND` and exits 3 when it drops tests (a failure still exits 1). Under CI (`CI=true`) it is refused unless `--budget-ack` is given. Needs recorded durations.
- Docs homepage: the logos of every supported language and runner (Python, JavaScript and TypeScript, Rust, Go, Java, Kotlin, Swift, Dart and Flutter, Zig, Ruby, PHP, .NET, Elixir, SQL) sit beside the hero text, each linking to its page. The strip moves under the text on narrow screens.
- Packages: every package page now links to the repository, the issue tracker, https://trimtest.dev and the ways to support the project, and names SupDesk as the sponsor. This covers the npm packages (`bugs`, `funding`, README), the PyPI project URLs, the pub.dev pubspec (`documentation`, `funding`), the winget manifest and the Go launcher.
- Playwright: a `playwright.config.*` that computes `testDir`, `testMatch` or `projects` (from `process.env`, say) no longer makes the whole runner uncertain when `trimtest.toml` states the set in a `[playwright]` table (`test_dir`, `test_match`, `test_ignore`). Only an unreadable config is replaced, an unusable glob keeps it uncertain, and a change to the config file itself still runs everything it configures.
- pub.dev: the launcher tries again, for up to five seconds, when putting the downloaded binary into its cache fails, as it can on Windows while a scanner holds a file. A first run no longer fails for that.
- Rust: `use super::*` inside an inline module of a test file no longer resolves to the crate root (`main.rs` or `lib.rs`). Before, the test depended on the whole crate, so an edit anywhere under `src/` reached it.
- Rust: a test that reaches `cargo` through a library helper with no unit tests (for example `p::run_other()` running `cargo test --test other`) now depends on the integration test files it runs. Before, an edit to such a file could skip the calling test.
- Rust: a test that launches a program named at runtime (for example from an environment variable) now depends on the test files, since that program may be any test binary. Before, an edit to such a test file could skip the calling test.
- Rust: an edit to one integration test file no longer selects every cargo test that starts a process. Such a test depends on a test file only when it can run one: it runs `cargo`, or finds its own binary through `current_exe` or a `target/` path. Changes under `src/` still select every spawning test. An explicit `[[bin]]` under `examples/` or `tests/` is still a binary, so a test that starts it still depends on it.
- Swift on Linux: with SwiftPM 6.4 and later, `--coverage` recording now measures every test target. SwiftPM builds one library per test target and its report describes only one, so tests in the other targets used to record no coverage for their own sources, and edits to those sources selected nothing. The libraries are now exported from the same profile.

## 0.1.8 - 2026-12-11

- trimtest is packaged for pub.dev: `dart pub add --dev trimtest` then `dart run trimtest`, or `dart pub global activate trimtest`. The first run downloads the release binary and checks its SHA-256.
- Releases are set up to publish trimtest to PyPI (`pip install trimtest`, `uvx trimtest`), starting with the next stable release.
- Linux: `install.sh` and, from the next release, `cargo binstall` install the static musl build, so trimtest runs on Debian 12, Ubuntu 22.04 and Alpine. The glibc build they took before needs glibc 2.39. `install.sh` now fails, keeping any earlier install, when the downloaded binary does not run.
- trimtest can be installed with Go: `go install github.com/RabinApps/trimtest/cmd/trimtest@latest`, or `go get -tool github.com/RabinApps/trimtest/cmd/trimtest` and then `go tool trimtest`. The first run downloads the release binary and checks it against `SHA256SUMS`.
- SwiftPM: a test that starts processes no longer pulls in edits to test files or to `.executableTarget` code unless its test code looks for build output (`Bundle(for:)`, `productsDirectory`, `.build/`, `swift run`, its own path as in `ProcessInfo.processInfo.arguments[0]`, a script that does one of these). Since 0.1.7 nearly every test in a package with one widely used spawning file was selected for any Swift edit. Library code is still covered. A test that gets the path of a built binary some other way (an environment variable not named like `*BIN*`) is now selected by name links only. (issue #63)
- Unix: `explain`, `select`, `check`, `detect` and `schema` piped into a reader that stops early (`| head`) no longer panic with `Broken pipe`.
- Homebrew: from the next stable release, `brew install rabinapps/tap/trimtest` on macOS and Linux.
- npm on macOS and Linux: an install script puts the native binary where the `trimtest` command points, so under `nohup` SIGHUP stays ignored. Where the script does not run (`--ignore-scripts`, a blocked script, pnpm, Yarn, Bun) and on Windows, the command stays the JavaScript launcher, which cannot keep it ignored. Neither can `nohup npx trimtest`.
- `record --coverage`: a Python test whose own file only mentions `subprocess` in a comment or docstring is no longer recorded as depending on every project file.

## 0.1.7 - 2026-12-10

- `record --coverage`: a Python test whose own file only mentions `subprocess` in a comment or docstring is no longer recorded as depending on every project file.
- Unix: a SIGINT, SIGTERM or SIGHUP sent to `trimtest` alone no longer leaves the test runners it started running. Their process trees are killed before `trimtest` exits; `verify` still restores the files and exits 130 (now on SIGHUP too). A signal that is ignored when `trimtest` starts, as under `nohup`, stays ignored (`verify` still catches SIGINT and SIGTERM).
- trimtest is packaged for npm as `@trimtest/cli`: `npx @trimtest/cli`, or `npm install --save-dev @trimtest/cli`. Linux uses new static musl
  builds, which are also attached to the GitHub release.
- `record --coverage`: an empty or truncated V8 coverage file (a Node process that died while writing it) no longer
  stops the recording. That test is measured once more, and if the file is still incomplete it is left unrecorded
  and keeps using the static graph.
- `--base`: a pull request merged before its CI job ran no longer selects 0 tests. When the base already contains both parents of the checked-out merge commit, the change is compared with `HEAD^1`, with a warning. When nothing differs because the base already contains a `HEAD` behind its tip, a warning says why. The GitHub Actions guide and example now pass `github.event.pull_request.base.sha` instead of `origin/<base>`. (issue #50)
- Go: a `// comment` after `module` in `go.mod` no longer breaks import edges, and a `go.work` `use` line with a trailing comment, or a bare `use svc`, is read.
- Python: `importlib.import_module("name")`, `__import__("name")` and similar literal loads link to that module, and widen to every Python file when the module cannot be found. pytest `python_files` is read from `pytest.ini`, `.pytest.ini`, `tox.ini`, `setup.cfg` and `pyproject.toml`, and a config that cannot be read runs the whole suite.
- JavaScript: Jest `testRegex` is read, a computed `testMatch` or `testRegex` runs the full suite, and Vite `resolve.alias`, Jest `moduleNameMapper` and `modulePaths` are followed. An alias map that cannot be read widens selection for the specifiers it might cover.
- Zig: `@embedFile("path")` and `@cInclude("header.h")` link the file to the embedding source, and a computed path widens selection.
- Kotlin: Kotest specs (`FunSpec`, `StringSpec`, `DescribeSpec`, `WordSpec`, `FreeSpec`, `BehaviorSpec` and others) are recognised as test files.
- A static selection now selects a test that spawns a process running a changed file, or that imports a file which spawns one, as recorded selection already did. The link covers the files the test's own adapter owns, so a Jest test that spawns a Python script does not answer a change to that script.
- Jest: a `testRegex` file is Jest's test even when a Mocha, Cypress, Wdio, NodeTest, Bun or Deno config also names it, so a change it covers runs it.
- Dart and Maestro: a fixture or flow path with interpolation (`'test/fixtures/$name.json'`, `flows/${LANG}.yaml`) links the literal directory before the first `$`, and widens to every file when there is none.
- PHP: phpunit `<directory suffix>` and `<file>` entries name the test files, an unreadable suite widens, and any runtime Composer dependency counts as a framework. `bootstrap` is read with either quote style.
- Elixir: `apply/3`, `Kernel.apply` and `function_exported?` widen to every file, and `alias __MODULE__.Sub` resolves to the enclosing module's child.
- .NET: `Activator.CreateInstance("Ns.Type")` and `Type.GetType` widen to every file.
- Java and Kotlin (Spring): a `@Qualifier`, `@Named`, `@Resource(name=...)` or `@Bean` name selects every file the adapter owns. XML can declare the same qualifier or bean name on another bean, and no Java or Kotlin file declares that one, so no source declaration settles the link. A `@SpringBootTest` or test slice such as `@WebMvcTest` or `@DataJpaTest` depends on every non-test file the adapter owns; it adds no edge to another test file.
- Zig: an `@import` of a non-`.zig` file such as `config.zon` is read as a data file, as `@embedFile` is.
- Go: an absolute `use` path in `go.work` inside the repository is read as repository-relative. One outside it widens every unmatched import to every file.
- `verify`: Ruby runs get an empty bootsnap cache before every command, so a stale compiled file cannot make a mutation look caught or survived.
- Go: a `go.work` member is a nested module, so the full run also names its packages (`./components/service/...`), and the longest matching module path owns an import.
- Java and Kotlin (Spring): a `@Named` on a field or parameter is an injection point and no longer declares a bean. Only a class-header `@Named` does.
- Kotlin: a Kotest spec with the `constructor` keyword or a nested default in its primary constructor is still recognised.
- SwiftPM: a test linked to a file only by a runtime lookup (`NSClassFromString(n)`, or a literal lookup that may be any Objective-C class) no longer counts as naming it, so the module fallback still selects the tests that import the module.
- Selection: a process-spawning test no longer counts as naming every changed file, so a SwiftPM source that no test names still falls back to the tests that import its module.
- Recorded tier: a test is recorded as depending on every file when its own file starts processes or it ran code that does, including through a helper. Code it imports but never ran, comments and Python docstrings do not count. A recording made by an earlier version no longer rules out a test that can reach spawning code until it is measured again; the next `record --coverage` does that.
- Selection: a process-spawning test is recorded with one broad marker instead of an edge to every file, so maps stay small on large projects.
- `trimtest.toml`: new `unobserved_exclude = [globs]`. Changed files matching it are acknowledged as not test input (agent skills, examples): they never appear in `unobserved`, so they no longer force a strict full run (`--strict` / `on_unobserved = "full"`) or exit 3 from `select --exit-code`, and deleting one no longer forces a full run. They stay listed in `changed`, and a test that reaches one still runs — unlike `ignore`, tracking is not turned off. (issue #43)
- `select`: a non-code file that a test loads by directory (`transcripts/`), by a path built from a directory and a name, or by a glob (`transcripts/*.json`) is linked to that test; a changed file under a directory that holds test sources selects those tests unless a more specific match applies; a file that still matches nothing stays in `unobserved`. A match that may be chance (a name inside a longer one, a glob with no directory such as `*.json`, or a directory or glob behind a prefix such as `{root}/` or `../`) runs the test but leaves the directory fallback and `unobserved` in place. Links are collected across all projects, so one project's directory fallback never hides another's reference. Patterns made only of wildcards and punctuation, where letters and digits inside `[...]` do not count (`*`, `*/`, `[0-9]*`), are not read as globs, and an unquoted one needs a `/` or `.`. (issue #46)

## 0.1.6 - 2026-12-06

- `select`: a SwiftPM selection that covers at least 90% of a package with 20 or more tests, with no recorded test in it, prints a hint on stderr that `trimtest record --coverage` narrows it. Stdout is unchanged. Single large targets (one library holding most of the code) select most tests statically; recording with coverage selected 14 of 482 for a one-line edit that statically selected 476 (issue #34).

## 0.1.5 - 2026-12-06

- `trimtest verify`: the full suite is now judged project by project against the same run on the unmodified tree. A project that already fails there (a missing fixture, a broken toolchain) no longer turns a mutation nothing can catch into a MISS. While one fails, a new failure in it would be hidden, so a survivor is INCONCLUSIVE and the note names the project, rather than SURVIVED. Failures in other projects still count, and a timeout only blocks a MISS in the project that timed out.
- SwiftPM: `NSClassFromString("Name")` and `objc_getClass("Name")` (called by its bare name: `Foundation.NSClassFromString` and `NSSelectorFromString` still link everything) with a literal `Name` or `Module.Name` (not a mangled `_Tt` one), in a file the Swift grammar reads, link only
  the Swift files that declare or extend that class, instead of every file in the package. A name given by `@objc(Name)` is found too, as are Objective-C classes. Every Objective-C
  file that implements a class is also linked, because a build setting can rename a class, or write one with a macro, where no source shows it.
- SwiftPM: a file the Swift grammar cannot read inside a function body keeps ordinary declaration rules, instead of
  exposing every property and word. Repair is attempted only for a file that fails to parse, and it can fail too (an unterminated string, or `#/` or `\/` anywhere in the file); that file is then read word by word.
- SwiftPM: files outside every target (scripts beside the package) no longer link to files in targets, when every
  target is readable and its directory exists. A target at the package root, or with `.` or `..` inside its path,
  turns this off.
- SwiftPM: a target `path:` that is computed rather than written out, an `#if` in `Package.swift`, or a path or
  name set after a target is declared, no longer restricts any links.
- SwiftPM selection follows `Package.swift`: a file only reaches by name its own target and the targets it depends on,
  so a change in an executable no longer selects the tests of the libraries it uses. A target whose dependencies are
  computed rather than written out is not restricted; if dependencies are added after declaration, or a target's name
  is computed, no target is.
- SwiftPM: `private` and `fileprivate` declarations, and function locals in files that do not parse, no longer link
  other files by name.
- SwiftPM: a member added by an extension of a project class, struct, enum or actor is reached through that type, not
  by the member's name alone.

## 0.1.4 - 2026-12-04

- SwiftPM `record --coverage`: with several test targets, files executed by a `swift test` measurement could be left
  out, so later changes to them selected nothing. Every test bundle is now read. Existing Swift recordings are
  discarded; record again.
- SwiftPM `record --coverage` on macOS builds once and launches the test bundle for XCTest files, several times faster.
- SwiftPM selection now follows the names a file declares and uses instead of whole modules, so changing one type no
  longer selects every test that imports its module, and test files no longer depend on each other. A changed file no
  test reaches by name is still traced module by module, and `--base` also links the users of removed declarations.
- SwiftPM: a selection of every test runs one bare `swift test`; a partial one is a single command.
- SwiftPM: `[runner] swift` replaces `swift test` (for `--parallel`, `--build-system`, ...).
- SwiftPM and Xcode: `--filter` / `-only-testing` could skip tests in a file with a top-level `@Test` function, or in an
  `enum`, `actor` or extension suite beside a class or struct.
- `explain --hubs` lists the changed files that select the most tests, with the chain that does it.
- `init` suggests an `ignore` line for projects under sample, example, template or demo directories.
- Vitest: `coverage.include` and similar source globs were read as test globs, so source files were listed as tests.
  `include`, `exclude` and `projects` are now read from the config's `test` block.
- Playwright: configs in workspace packages were ignored when the root only depended on `@playwright/test`. Each
  config, including `playwright.<name>.config.*`, is now its own adapter. A config whose tests cannot be seen is
  reported and run in full.
- Playwright: a config in a directory without its own `package.json` is now discovered.
- `node:test`: no longer claims other runners' test files, and a full run names its files.
- A changed file reached by one project's tests was still "unobserved" if another project tracking it had no test
  for it, so strict mode ran everything.
- The strict-mode reason names the files that caused it; a report redirected into the checkout is not a change;
  `install.sh` adds itself to `GITHUB_PATH`.
- A Vitest config that cannot be read now runs its whole suite on any change it tracks, and cached test
  classification is discarded when discovery rules change.
- A config changed through an alias or destructuring, or shadowed inside a config function, is treated as
  unreadable. A `testMatch` `*` no longer takes nested files from Jest or Vitest, quoted `node --test` paths may
  contain spaces, and a changed Playwright rule reclassifies cached files.
- `verify` runs the same commands as `run`. A shell redirect in a `node --test` script no longer hides its test files,
  a config changed through a member argument, callback or loop is treated as unreadable, and `?(..)` in a Vitest
  `include` or `exclude` is read.
- Config writes through conditionals, containers or objects handed to a function are noticed; empty arguments and
  joined redirects in `node --test` scripts are read; `verify` runs the full suite whenever any adapter was only partly
  selected.
- A change in a CI folder such as `.github/workflows/` now runs every project, not only the ones at the repository
  root.
- Strict mode also runs the remaining adapters when one is already running in full.

## 0.1.3 - 2026-12-03

- Shared baseline cache. `trimtest cache save`, `cache restore` and `cache key` store the recorded map under a key
  naming its commit, trimtest version and map format, in a directory (NFS, mounted bucket, `actions/cache`) or at an
  `http(s)://` URL via `curl` (bearer token from `--token-env`, never in argv or the URL). `restore` takes the exact
  commit or the nearest ancestor within 50 commits, validates the file before installing it, keeps an existing local map
  unless `--force`, and on any doubt leaves `.trimtest/` untouched so selection falls back to a full run. `save`
  refuses a dirty tree, a map not recorded at `HEAD` and a map with absolute paths, and uploads only the map. See
  [shared baseline cache](/guides/shared-baseline-cache/).
- Flaky-test handling. `trimtest run --retries N` (or `[flaky] retries`) re-runs a failing test unit alone up to `N`
  times; one that passes is reported as FLAKY, counts as passed, and is recorded in `.trimtest/history.json`. `[flaky]
  quarantine = [globs]` lets named tests keep running while their failures stop failing the run (printed as QUARANTINED
  FAILURE), and `quarantine_after` suggests candidates. Off by default, so exit codes are unchanged unless you opt in;
  flaky handling never changes which tests are selected, and `verify` ignores it. See [flaky tests](/guides/flaky-tests/).
- `record --coverage` now records Ruby (RSpec, Minitest; Ruby's `Coverage`), PHP (PHPUnit, Pest; files loaded by each
  PHP process), .NET (coverlet collector, Cobertura), Bun and Deno (lcov), file-level. Files a coverage report cannot
  prove used (data files, inlined constants, the test project's helpers, TypeScript under Deno's type-check) stay
  dependencies, and a run that cannot be traced falls back to every project file. See
  [static vs recorded](/concepts/tiers/).
- Config and dependency changes no longer select nothing. A built-in cross-cutting trigger list (CI config such as
  `.github/workflows/**` and `.gitlab-ci.yml`, `Dockerfile*`, `docker-compose*`, `.env*`, `Makefile`, `tox.ini`,
  lockfiles and manifests such as `package.json`, `go.mod`, `Gemfile.lock`) now forces a full run for every language
  (previously such a file was only listed as unobserved unless a test mentioned its name). Opt out with
  `[full_run] defaults = false` or `exclude = [...]`. Ordinary unowned files still only warn.
- Recorded tier: adding a method that overrides one a test ran (a new `Child.run` next to an executed `Base.run`) now
  selects that test; before, a new function was assumed never to have run. Interface and trait changes otherwise
  already select conservatively: a changed class, trait or interface header with no named members counts as
  module-level code, and changed names propagate to executed code that mentions them.
- Renamed or moved files keep their baseline edges and recordings when the move is provable (identical, unique content
  fingerprint; unchanged importers that still resolve to it; no dynamic loads, run-time reads or scope files). A renamed
  test file no longer forces a full run because its old path "was deleted", and `record` no longer re-measures it;
  `explain` shows `renamed from X (recording carried over)`. Ambiguous or unprovable moves behave as before. The map
  format is unchanged.
- `trimtest explain` answers more: a function-level pick names the changed unit and file, a header shows the baseline
  and changed files and the kind of edge (recorded coverage or static import chain), `--json` prints it for scripts, and
  `--base <ref>` recomputes against a git ref. For a test that was not selected it says what it can establish (a valid
  recording that never ran the changed code, no import path from a change, or that `--tier static` would select it) and
  says "cannot tell" for an unrecognised test or when changed files no test reaches are unaccounted for. `select --json`
  gains `files` and `units` on selected tests; `.trimtest/last-selection.json` gains `baseline_id`, `base_ref` and `tier`.
- `--shard i/n` balances by recorded duration. `record --coverage` now stores each test's wall time (`dur`, in
  milliseconds; a recording carried over unchanged keeps its old one). Every timed test in the map is packed
  longest-first onto the lightest shard into a fixed table, and a selected test takes its slot there; a test without
  a duration keeps the stable hash split. A test's shard depends only on the map, its name and `n`, never on the
  rest of the selection, so every test lands on exactly one shard. The map format is unchanged: `dur` is an
  optional field, so existing maps load as before and select exactly what they did. Every shard job must use the same
  map. See [Sharding](/guides/sharding/).

## 0.1.2 - 2026-12-02

- The documentation moved to https://trimtest.dev. `trimtest init` now writes `#:schema https://trimtest.dev/schema/trimtest.schema.json`
  (the old `trimtest.rabinapps.com` schema URL in config files made by 0.1.1 keeps working only while that domain redirects;
  replace it with the new one). `robots.txt` names the AI crawlers and agents it allows.
- vitest: a test file at the project root whose name starts with `-` was silently skipped when other test files were selected with it (the run passed without running it); selected alone, vitest reported no test files. Fixed.
- `node:test`: a test file at the project root whose name starts with `-` (such as `-x.test.js`) was run as
  `node --test ./-x.test.js`, which Node read as the option `-x.test.js` (`bad option`) and the run failed. Such a
  file is now passed by its absolute path (still glob-escaped), so a selective run works; a full run (bare
  `node --test`) still fails on it, so rename the file or move it into a directory.

## 0.1.1 - 2026-12-02

- Release assets: the per-archive `.sha256` files that `install.sh` and `install.ps1` download were never uploaded,
  so both installers failed on 0.1.0, and `SHA256SUMS` was missing the newline after each Windows entry. Both are
  fixed, and the release workflow now verifies `SHA256SUMS` before publishing (also on manual dry runs). The code is
  identical to 0.1.0; use 0.1.1.

## 0.1.0 - 2026-12-01

First release.

- Xcode: test runs pass `-collect-test-diagnostics never`. On an iOS Simulator a failing test made `xcodebuild` collect
  diagnostics for up to ten minutes (a 6 s failing run took 200 s or more, which looked like a hang); `TRIMTEST_XCODE_DIAGNOSTICS`
  overrides it. Bench: a guarded runner (`attempt_timeout`) is reset and retried once, and a run it gives up on is
  reported as inconclusive instead of caught.
- Bench: `xcodeshop`, a bundled Xcode project (two frameworks, a host app, three test bundles, one Objective-C test
  class; macOS only) with zero misses, static and recorded. Repos can now declare a required `tool` and `macos`, and
  are skipped with a reason when the machine lacks them.
- New adapter: Xcode projects (`*.xcodeproj`). `project.pbxproj` is read for targets, the files each builds (build
  phases and Xcode 16 synchronised folders with their exceptions), target dependencies, test hosts and test bundles; a
  test depends on every target it is built after, hosted by or links, and an edit reaches the tests of those bundles.
  Tests run with `xcodebuild test -scheme S -destination D -only-testing:Bundle/Class` through a shared scheme or test
  plan (a test no scheme runs is reported unrunnable); `TRIMTEST_XCODE_DESTINATION` picks the destination and
  `[runner] xcode` prefixes the command. `record --coverage` uses `-enableCodeCoverage` and `xccov`: function-level for
  Swift, file-level for Objective-C. `project.pbxproj`, xcconfig, test plans, schemes, `Info.plist`, entitlements,
  `Podfile.lock`, `Package.resolved` and local Swift packages run everything. Verified against real `xcodebuild`
  (Xcode 27, macOS app with a hosted test bundle); iOS simulators, UI tests and CocoaPods were not run.
- Objective-C beside Swift in SwiftPM packages (same `swiftpm` adapter). XCTest classes written in `.m`/`.mm` are
  recognised as tests; `@import`, `#import <Module/Header.h>`, `#import "path.h"` (by directory and by header-path
  suffix) and `Module-Swift.h` become edges between targets, so an Objective-C-only target that uses another target is no
  longer invisible to selection; `.modulemap`, `.hh`, `.cxx` and `.hxx` are tracked. C-family files now have a
  comment-aware fingerprint (they were hashed byte for byte): comments and formatting select nothing, while strings,
  macros and the line structure of preprocessor directives count. Test runs filter by `@implementation` class and
  `record --coverage` records Objective-C tests (file-level). Static tests only: no Swift toolchain was available, so
  `swift test` on Objective-C targets has not been run, and Xcode projects are supported by their own adapter (see the entry above).
- New adapter: SQL / PostgreSQL. pgTAP scripts run with `pg_prove`, plain scripts with
  `psql -X -v ON_ERROR_STOP=1 -f`, against the database the `PG*` variables describe (trimtest never creates one).
  Static tier only: a file provides the objects it creates, alters or writes to and depends on every name it mentions,
  so `alter table users` selects the tests that reference `users`; `\i`/`\ir` includes are file edges; `EXECUTE`,
  `\gexec` and `\i :variable` make a file depend on every non-test file. Comments and whitespace do not count,
  dollar-quoted bodies, strings and psql meta-commands do. Migrations, `sqitch.plan` and `schema.sql` run everything.
  `[[project]] kind = "sql"` forces a project; `[runner] sql = "..."` prefixes the commands (`docker compose exec -T db`). Verified against real `psql` and `pg_prove`
  (PostgreSQL 16, pgTAP 1.3.2); a `begin; .. rollback;` test provides nothing, so pgTAP tests that all create the
  extension do not select one another.
- A file an adapter owns can now also be declared shared data (`Adapter::shares_data`, true for `.sql`), so other
  projects' tests that name it (a Python test loading `db/seed.sql`) are still selected by the "mentions this file" rule.
- Fix: `[runner]` keys for Ruby and PHP were reported as unused by `trimtest check`.

- Fix: a test that loads code through a computed path was not traced in Jest, Vitest, Playwright, pytest, Java/Kotlin
  and Go, so editing the loaded file could select nothing. Such a test now depends on every non-test file of its
  project (one shared rule in `select::scan`, spec `trimtest:any`); literal loads stay precise. `require('./x/' + n)`
  and template literals with `${}` count as computed, as do `jest.requireActual`/`jest.mock`/`vi.mock` and
  `require.context`.
- Fix (found by benching jshttp/negotiator and ai/nanoid): in the JS runners `require('..')` / `import '..'` of the
  project root resolved to nothing, so a source file reached only through the package entry was "unobserved" and
  selected no test; it now resolves to `index.*` (or, for a directory with a `package.json` and no index, to every
  file below it). A JS test that starts child processes (`child_process`, `execa`, workers, ...) now depends on every
  non-test file in the static tier, as the recorded tier already did, because the script it runs is not in the import
  graph.
- New runners, all static unless noted: Flutter Patrol (`patrol test --target`, separate from `flutter test`),
  Maestro, Detox and Android instrumented (`androidTest`, no longer handed to `gradle test`); Mocha and `node:test`
  (recorded through V8 coverage), Bun, Deno, Cypress and WebdriverIO; Python unittest, nose2 and behave (recorded
  through coverage.py); Ruby (RSpec, Minitest), PHP (PHPUnit, Pest), .NET (xUnit, NUnit, MSTest via `dotnet test`)
  and Elixir (ExUnit via `mix test`). Config, lock files and native projects run everything; dynamic loading makes a
  test depend on every project file, so more tests run, never fewer. New `[[project]] kind` values: `patrol`,
  `maestro`, `detox`, `android-instrumented`, `dotnet`, `elixir`, `ruby`, `php`.
- `bin/`, `obj/` (next to a `.csproj`) and `_build/`, `deps/` (next to `mix.exs`) are skipped as build output.
- Recorded tier for Playwright (`record --coverage`, Chromium), file-level. A hook loaded into the Playwright worker
  collects Chromium JS coverage for every page, and trimtest maps the scripts to repository files through source
  maps (inline, `.map` files, `webpack://`, `/@fs/`, `?t=` URLs). It only adds to the static graph and `[map]`:
  editing a script the page never loaded selects nothing, editing one it ran selects the spec, and backend, CSS,
  HTML, config and spec-imported code keep their static edges. Untraceable first-party scripts and web/service
  workers make the spec depend on every project file; non-Chromium specs and specs that never open a page stay on
  the static graph.
- Fix: `include` globs under `optimizeDeps`, `coverage` and similar keys of `vite.config.*` / `vitest.config.*` were
  read as Vitest test files, so every source file became a "test" and failed when run alone under `record --coverage`.
- Flutter: edits to assets, fonts and shaders declared in `pubspec.yaml`, and to any `.arb` file, now run every
  test of the package instead of being reported as unobserved. Goldens and fixtures a Dart source names by string
  literal select the tests that use them.
- A test with a recording that ran a file reading a changed data file (`include_str!`, `go:embed`, a Dart
  `File('x.csv')`) is now selected; before, the recording replaced the static edge and the edit was skipped.
- Flutter recorded tier: files outside `lib/` that the coverage report never lists (fakes under `testing/`) now count as
  executed by every test that depends on them; before, an edit to one selected nothing.
- Dart/Flutter is verified against real `flutter test` with `testWidgets`, and benchmarked on `compass_app`
  (`bench/bench.py compass`); the bench no longer mutates `integration_test/`.
- Recorded tier for Go (`record --coverage` via `go test -coverprofile`), file-level.
- Recorded tier for Dart (`dart test --coverage`) and Flutter (`flutter test --coverage`), file-level.
- Recorded tier for Swift (`record --coverage` via `swift test --enable-code-coverage`), file-level.
- Function-level selection for Go: an edit to a function or method no test ran no longer selects that test. Types
  (fields, embedded types, the declared method set), `var`/`const`/`import`, every `init`, functions with no
  statements and added or removed methods still do. Files with build constraints, `//line` directives or cgo stay
  at file level.
- Function-level selection for Swift: an edit to a function, initializer, subscript or computed property no test
  ran no longer selects that test. Stored properties and observers, enum cases, imports, top-level declarations
  and added or removed members still do. Files with `#if` stay at file level.
- `bench/bench.py --test-timeout SECONDS`: kill a mutant that loops forever instead of waiting out the run.
- Function-level selection for Rust: an edit to a function or method no test ran no longer selects that test.
  Constants, structs, macros, `use`/`mod` lines and added or removed methods still do.
- Function-level selection for Dart and Flutter: an edit to a function or method no test ran no longer selects
  that test. Fields, constants, imports and added or removed members still do.
- Function-level selection for Java: an edit to a method no test ran no longer selects that test. Field,
  initializer, signature and import changes still do.
- Function-level selection for Kotlin (Gradle, Maven, JaCoCo): an edit to a function, secondary constructor or
  custom property accessor no test ran no longer selects that test, default arguments and expression bodies
  included. Property initializers, `init` blocks, primary-constructor parameters, supertypes, enum entries,
  imports, top-level properties, added or removed members and every `inline`/`reified` function (JaCoCo credits
  inlined code to the caller) still do. Files that do not parse, including classes whose body starts on the
  same line as the declaration, stay at file level.
- Maven projects that already run the JaCoCo agent in their own build, or inherit it from a parent pom
  (commons-codec), are now measured. A
  second injected agent crashed the JVM, so every test unit silently fell back to the static graph.
- Fixed Java fingerprints: a `/*` inside a comment (for example `'/*'` in Javadoc) was read as a nested comment
  and hid every later edit in the file, so those edits selected nothing. Kotlin still nests comments.
- Fixed a panic fingerprinting Java, Kotlin, Rust, Go or Zig files with non-ASCII text inside a block comment.

- Static selection for Python (pytest), JS/TS (Jest, Vitest, Playwright), Rust, Go, Dart/Flutter,
  Java/Kotlin (Gradle, Maven), Swift (SwiftPM) and Zig, from a semantic-fingerprint baseline or `--base <ref>`.
- Recorded tier (`record --coverage`) for Python (function-level), Jest/Vitest (function-level), Rust
  (`cargo llvm-cov`) and Java/Kotlin (JaCoCo).
- Safety rules: full runs for lockfile/build-config changes, untraceable changes, deleted files nothing
  depends on, and `--strict`; failed tests always rerun.
- `run --timeout` and `--total-timeout` (kills the runner and everything it started), `--shard`,
  `--project`, `--format github`, `explain`, `check`, exit codes 0/1/2/3.
- Soundness bench over real projects: zero misses on both tiers (`bench/RESULTS.md`).
- Linux and macOS (x86_64, arm64) and Windows 10/11 (x86_64, arm64): native process-tree
  kill, `.cmd`/`.bat` shim and `python`/`py` resolution, CRLF-insensitive fingerprints, Windows path mapping for
  every coverage tool, a PowerShell installer, and zip releases (also via cargo-binstall; Scoop and winget manifests
  are in `packaging/`).
