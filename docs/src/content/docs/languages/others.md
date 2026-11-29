---
title: Go, Swift, Dart and Zig
description: How trimtest selects tests for Go, SwiftPM, Dart/Flutter and Zig projects.
---

The static tier selects tests here from the import graph, and the [safety rules](/concepts/safety-rules/) still
apply. Go, Swift and Dart/Flutter also have a recorded tier (`record --coverage`); Zig does not.

## Go

Runner: `go test`. A package is its directory, and imports are resolved against the module path, including
`go.work` workspaces and `replace` directives. Go resolves imports at compile time, so the static graph is exact.
With `record --coverage` (`go test -coverprofile`), selection is function-level: an edit to a function or method
the test never ran selects nothing. Types, `var`/`const`/`import`, `init` and added or removed methods always count.
Verified end to end against real `go test`.

## Swift

Runner: `swift test` (SwiftPM). Static selection is module-level, from the SwiftPM target layout. With
`record --coverage`, each test file runs with `swift test --enable-code-coverage` and is selected by the functions
it executed. Xcode-only projects
without a `Package.swift` are not supported. Verified end to end against real `swift test`; a runner that hangs is
killed by [`--timeout`](/guides/timeouts/) along with the `xctest` it started in its own session.

## Dart and Flutter

Runners: `flutter test` or `dart test`. Edges come from `import`, `export` and `part` directives and `package:`
URIs, including `package:` imports of path dependencies and pub workspace members. Plain `integration_test/` files are
not run by trimtest. Files calling `patrolTest(` (or in `patrol_test/`) are Patrol tests, run with
`patrol test --target <file>` on a device and selected from the static graph only; `android/`, `ios/`, `macos/`,
`linux/`, `windows/`, `web/` and `.patrol.env` run everything. `[[project]] kind` accepts `patrol`, `maestro`,
`detox`, `android-instrumented`, `dotnet`, `elixir`, `ruby`, `php` and `sql` to force these adapters.

With `record --coverage` (`flutter test --coverage`, `dart test --coverage`) selection is function-level: a
`testWidgets` test that never builds a widget or calls a method is not selected when that code changes. Files
with `part`/`part of` (including generated `.g.dart` and `.freezed.dart`) stay file-level.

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

Runner: `zig build test`. Edges come from `@import("x.zig")`, and inline `test` blocks count as tests. Named
modules are not followed, so those changes are conservative. Covered by unit tests and `--dry-run` so far.
