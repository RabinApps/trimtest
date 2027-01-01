---
title: Go, Swift, Dart, Zig, .NET, Elixir, Ruby and PHP
description: How trimtest selects tests for Go, SwiftPM, Xcode, Dart/Flutter, Zig, Elixir, Ruby, PHP, .NET, Python runners and JS runners.
head:
  - tag: title
    content: "Affected tests for Go, Swift, Dart, Zig, .NET, Elixir, Ruby and PHP | trimtest"
---

The static tier selects tests here from the import graph, and the [safety rules](/concepts/safety-rules/) still
apply. Go, Swift and Dart/Flutter also have a function-level recorded tier (`record --coverage`); Ruby, PHP, .NET, Bun and
Deno have a file-level one; Zig and Elixir have none.

## Go

Runner: `go test`. A package is its directory, and imports are resolved against the module path, including
`go.work` workspaces and `replace` directives. The static graph is directory-level: a package is all the
`.go` files in its directory, and an import reaches the whole package. It does not evaluate build constraints
(`//go:build` lines, `_linux`/`_windows`/`_amd64` file suffixes), so it over-approximates which files are in a build,
and it does not see files that `go:generate` writes, or `testdata` directories (which Go ignores and trimtest skips).
It is sound for plain imports but not exact.
With `record --coverage` (`go test -coverprofile`), selection is function-level: an edit to a function or method
the test never ran selects nothing. Types, `var`/`const`/`import`, `init` and added or removed methods always count.
Verified end to end against real `go test`.

Install it as a Go tool, which needs Go 1.24 or newer: `go get -tool github.com/RabinApps/trimtest/cmd/trimtest@v0.1.17`,
then `go tool trimtest`. With an older Go, use `go install github.com/RabinApps/trimtest/cmd/trimtest@v0.1.17`. The first
run downloads the binary. See [Install](/start/install/).

## Swift

Runner: `swift test` (SwiftPM). Static selection is module-level, from the SwiftPM target layout. With
`record --coverage`, each test file runs with `swift test --enable-code-coverage` and is selected by the functions
it executed. Xcode projects (`*.xcodeproj`) are a separate adapter, described below.

A package with a single large target (one library holding most of the code) gets little from the static
graph: a change to any file can select nearly every test. Measured on a 1,191-file target with 477 tests, the same
one-line edit selected 476 tests statically and 14 with `record --coverage`. Record coverage for that case.

Top-level and type-body `#if` branches are split into their own functions and types, so an edit inside an active branch is function-level with a recording. Changing a condition or branch marker selects every test that ran the file. Nested conditionals, unknown directives and files that do not parse stay at file level.

**Objective-C** sits beside Swift in the same adapter: the `.m`, `.mm`, `.h`, `.c`, `.cpp`, `.hpp` and `.modulemap`
files of a SwiftPM target are tracked, and an XCTest class written in Objective-C is a test when it is in a test target
and has a `- (void)testX` method (or is a `*Tests : XCTestCase` class). Edges come from `@import Module;`,
`#import <Module/Header.h>` (the module), `#import "path.h"` (the including file's directory, then any owned header
that ends in that path, which is how a dependency's public headers are found) and `#import "Module-Swift.h"` (the
Swift half of a module). A Swift file that imports an Objective-C target already reaches all of its files. Comments and
formatting do not count as a change; strings, macros and the line structure of preprocessor directives do (joining the
next line onto a `#define` is a change). A test run uses `--filter Target.Class` for each `@implementation`. With
`record --coverage`, Objective-C tests are recorded like Swift ones but tracked per file, not per function. Not covered:
bridging headers of SwiftPM app targets, and Carthage layouts. Verified end to end against real `swift test`; a runner that hangs is
killed by [`--timeout`](/guides/timeouts/) along with the `xctest` it started in its own session.

### Xcode projects

Runner: `xcodebuild test`. Each `Foo.xcodeproj` is its own project (`xcode@Foo.xcodeproj`), read from
`project.pbxproj`: the targets, the files each one builds (build phases, resources, and Xcode 16 synchronised
folders with their exception lists), and how targets relate. A unit or UI test bundle (`bundle.unit-test`,
`bundle.ui-testing`) holds the tests; XCTest and Swift Testing in Swift and XCTest in Objective-C are recognised the
same way as in SwiftPM.

Selection is target-level, like SwiftPM's. A test file depends on every file of its own target and of everything that
target is built after, hosted by (`TEST_HOST`, `BUNDLE_LOADER`), drives (`TEST_TARGET_NAME`) or links, so an edit to
any of those selects the test bundle's tests. A source file reaches the tests through the modules and headers it is
imported from. A source file that no target builds selects nothing. Headers (`.h`) and property lists that a target
reaches only through a build setting (a bridging header in `SWIFT_OBJC_BRIDGING_HEADER`, an `INFOPLIST_FILE`, a
prefix header) are not followed from the build settings, so an edit to one may be reported as unobserved instead of
selecting tests; `Info.plist` edits run the whole project (below). Comments and formatting do not
count; the Swift and Objective-C fingerprints are the SwiftPM ones.

These run the whole project, because they change how targets build and cannot be traced to a file: `project.pbxproj`
(adding a file to a target is such a change), `*.xcconfig`, `*.xctestplan`, `*.xcscheme`, `Info.plist`,
`*.entitlements`, `Podfile.lock`, `Package.resolved`, and anything inside a local Swift package the project uses.

A test is run through a shared scheme whose test action (or test plan) lists its bundle, as
`xcodebuild test -project Foo.xcodeproj -scheme S -destination ... -only-testing:Bundle/Class`, one command per
scheme. A test that no shared scheme runs is reported as unrunnable instead of being dropped: share the scheme
(Product > Scheme > Manage Schemes > Shared). With a CocoaPods `Podfile` and a workspace of the same name, the
workspace is built instead. The destination is this Mac for macOS targets and the newest installed simulator (a booted
one first) for iOS, tvOS, watchOS and visionOS; set `TRIMTEST_XCODE_DESTINATION` (for example
`platform=iOS Simulator,name=iPhone 16`) to choose one. `[runner] xcode = "..."` prefixes the command. Runs pass `-collect-test-diagnostics never`: after a failing test `xcodebuild` otherwise spends up to ten minutes collecting simulator diagnostics (`simctl diagnose`), and a failing test is the normal result of a run that found a change's effect. Set `TRIMTEST_XCODE_DIAGNOSTICS=on-failure` to restore it, or empty to pass nothing.

With `record --coverage` each test file runs with `-enableCodeCoverage YES` and the result bundle is read with
`xccov`: selection is function-level for Swift and file-level for Objective-C. Verified end to end against real
`xcodebuild` (Xcode 27) on a macOS app with a hosted test bundle; iOS simulator destinations, UI tests and CocoaPods
workspaces are built from the same code but were not run here. The bundled `xcodeshop` bench project (2 frameworks, a host app, 3 test bundles) had zero misses over 12 mutations, a delete, a rename and a broken `project.pbxproj`, static and recorded. Not covered: cross-project references (a target
that depends on another `.xcodeproj`), XCFramework or binary targets, and run-script phases that generate sources.

## Dart and Flutter

Install it from pub.dev: `dart pub add --dev trimtest`, then `dart run trimtest`. The first run downloads the binary.
See [Install](/start/install/).

Runners: `flutter test` or `dart test`. Edges come from `import`, `export` and `part` directives and `package:`
URIs, including `package:` imports of path dependencies and pub workspace members. Plain `integration_test/` files are
not run by trimtest. Files calling `patrolTest(` (or in `patrol_test/`) are Patrol tests, run with
`patrol test --target <file>` on a device and selected from the static graph only; `android/`, `ios/`, `macos/`,
`linux/`, `windows/`, `web/` and `.patrol.env` run everything. `[[project]] kind` accepts `patrol`, `maestro`,
`detox`, `android-instrumented`, `dotnet`, `elixir`, `ruby`, `php` and `sql` to force these adapters.

With `record --coverage` (`flutter test --coverage`, `dart test --coverage`) selection is function-level: a
`testWidgets` test that never builds a widget or calls a method is not selected when that code changes. Files
with `part`/`part of` (including generated `.g.dart` and `.freezed.dart`) stay file-level.
`flutter test --coverage` measures only the package's own `lib/`. A change in a helper under `test/`, or in a local package
that the test imports, therefore selects every test that uses the file.

Non-Dart inputs are handled conservatively:

- Assets, fonts and shaders declared under `flutter:` in `pubspec.yaml`, any `.arb` file, `pubspec.yaml`,
  `pubspec.lock`, `build.yaml`, `l10n.yaml`, `dart_test.yaml` and `analysis_options.yaml` run every test of the
  package when they change, because Flutter loads them by name at run time.
- A file a Dart source names with a string literal (a golden given to `matchesGoldenFile`, a fixture opened with
  `File('test/fixtures/in.json')`) selects the tests that import that source, and a recorded test that ran it.
  A golden named by an expression selects the test that uses it for any change beside it.

Verified end to end against real `flutter test` and `dart test` (Flutter 3.50 / Dart 3.14), and benchmarked on
the Flutter team's `compass_app` (see [soundness](/trust/soundness/)).

## Zig

Runner: `zig build test`; inline `test` blocks count as tests. Covered by unit tests and `--dry-run` so far.
Edges come from `@import("x.zig")`, `@embedFile` and `@cInclude`, and a computed `@import`/`@embedFile` path makes
the file depend on everything. trimtest always runs `zig build test` as one command, whatever tests were selected.
Named modules (`@import("mylib")` backed by `build.zig`) are not files and are
not followed: only a `build.zig` change forces a full run, so a change to code reached only by a named module may
select nothing. See [Limits](/trust/limits/).

## Elixir

Runner: `mix test` (ExUnit), static tier only, with umbrella apps supported. Modules are the unit: a file provides every
`defmodule`, `defprotocol` and `defimpl` it declares and depends on every module name it writes, with `alias`
(including `alias A.{B, C}`) expanded. A protocol call depends on every `defimpl` of the protocol, `Application.get_env`
on every module `config/` names, and `Code.eval_*`, `Module.concat` and `String.to_atom` on every file. `mix.exs`,
`mix.lock`, `config/*.exs`, `test_helper.exs` and migrations run everything. The one benchmark selected every
test on every mutation, so it shows soundness on a small project, not precision. Phoenix wiring that names modules
indirectly (router `scope` aliases, templates) may not be linked (reported by review, not reproduced); see [Limits](/trust/limits/).

## Bazel

Experimental. In a directory with a `MODULE.bazel`, `WORKSPACE` or `WORKSPACE.bazel`, trimtest finds the source files of test
rules: `cc_test`, `py_test`, `go_test`, `sh_test` and every other rule or macro that is named as a test. It runs them with
`bazel test -- //package:target ...`.

- What a test depends on is read from the `BUILD` and `.bzl` files. Bazel itself is not started. A change to a source file, a
  `BUILD` file or a `.bzl` file selects the tests that it reaches. A change to `MODULE.bazel`, `WORKSPACE` or `.bazelrc` selects
  all of them.
- The unit is a whole target, as it is for Bazel. In a project whose targets depend on a few very large ones, most changes still
  select many tests: in TensorFlow a change in the C++ or Python code often selects between 1,500 and 2,700 of 3,469 test files.
- A test that another runner already has, such as a `go test` or pytest file, stays with that runner. The script of an `sh_test` is run by
  Bazel only, as it needs the folder that Bazel makes for it, unless `tests` in `trimtest.toml` names it. A script that a rule
  such as `shellcheck_test` only checks is still run by its shell.
- Tests tagged `manual` and tests in vendored directories such as `third_party` are left out.
- A target whose name is computed by a macro can't be called by name, so the whole package is run as `//package:all`.
- Files that `MODULE.bazel`, `WORKSPACE` or `.bazelrc` point at (toolchains, lock files, patches) also run everything.
- Tests in a repository inside this one (`local_repository`, `local_path_override`) run as `@name//package:target`. A
  workspace in a directory that `.bazelignore` names is a project of its own, unless it is declared as such a repository.
- Test rules without a source file of their own are not listed. trimtest says how many there are. Run those with `bazel test //...`.
- Put `bazel-*` in `.gitignore`. Bazel leaves links with these names in the workspace, and an untracked link is a change that
  trimtest can't trace, so every test runs.

To start Bazel in another way, such as through `bazelisk`, set the command:

```toml
[runner]
bazel = "bazelisk"
```

## PowerShell (Pester)

Experimental. Every `*.Tests.ps1` file with a `Describe` or `Context` block is a test. All of them are one project, wherever they lie in the
repository, and run with `Invoke-Pester` in `pwsh`. This works with Pester 3 to 6, whichever `pwsh` finds.

- A test depends on the scripts, modules and other files that it names, and on what those scripts name. trimtest follows
  `$PSScriptRoot`, `Join-Path`, `Split-Path`, variables and strings with variables in them.
- A path whose start is only known at run time, such as `Join-Path $Root 'lib\a.ps1'`, means every file that ends like it. One
  whose end is not known means its whole directory.
- A script that gets the top of the repository, or that starts `dotnet`, `npm` or another build tool, may use any file. Its tests
  run for every change except one in the documentation.
- `Get-Thing.Tests.ps1` also depends on `Get-Thing.ps1`.
- A script that no test is known to use is reported when it changes. That also happens to a script that is only built into a module,
  or whose path comes from another script as a parameter.

On a machine with Windows PowerShell only, set the command:

```toml
[runner]
pester = "powershell -NoProfile"
```

## Python runners: unittest, nose2, behave

Beside pytest, trimtest runs plain `unittest`, `nose2` and `behave` projects. `record --coverage` uses coverage.py with the
same function-level rules as [pytest](/languages/python/). unittest is chosen only when no pytest marker exists and
a `TestCase` is present; unittest and nose2 see only `test*.py` files
(unittest also `*_test.py` in a [project without config files](/languages/python/)). unittest was benchmarked on one repository;
nose2 and behave ran against the real tools but were not benched.

## JS runners: Mocha, `node:test`, Bun, Deno

These use the JavaScript static graph. Mocha and `node:test` record with V8 coverage and select by function name
like Jest; Bun and Deno record through lcov and are file-level. Mocha with `spec` in `.mocharc` still runs the whole
configured set. tape, tests started as plain `node file.js` and the tests of Claude Code plugins are found too. See [JavaScript and TypeScript](/languages/javascript/) and the maturity table in the
[support matrix](/reference/support-matrix/).

## Ruby, PHP, .NET, Bun and Deno recorded tier

These start from the static graph. `record --coverage` adds a file-level recorded tier (no function-level
selection) that runs each test file alone and keeps the files it used. See
[static vs recorded](/concepts/tiers/) for the soundness rules; the per-language mechanics:

| | Measured with | Needs |
|---|---|---|
| Ruby (RSpec, Minitest) | A hook loaded through `RUBYOPT` starts Ruby's `Coverage` and writes each process's loaded files. A `fork` is checked to have reported; `system`, `spawn`, `exec`, backticks and `IO.popen` make the test depend on every file. | Nothing to install. Skipped when the project drives simplecov itself. |
| PHP (PHPUnit, Pest) | An `auto_prepend_file` (through `PHP_INI_SCAN_DIR`) logs `get_included_files()` of every PHP process, children included. | Nothing to install; no pcov or xdebug. |
| .NET (xUnit, NUnit, MSTest) | `dotnet test --collect:"XPlat Code Coverage"` and the Cobertura report. | `coverlet.collector` already referenced by the test project. |
| Bun | `bun test --coverage --coverage-reporter=lcov`. | A Bun with the lcov reporter. |
| Deno | `deno test --coverage=DIR` then `deno coverage --lcov`. | Add `--no-check` to the `test` task to let unloaded TypeScript files drop out. |

Bun and Deno leave the test file, inlined constants and every non-script import (JSON, text, CSS) out of their
reports, so those stay dependencies when the test statically reaches them.

