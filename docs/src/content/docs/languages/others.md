---
title: Go, Swift, Dart and Zig
description: How trimtest selects tests for Go, SwiftPM, Dart/Flutter and Zig projects using the static graph.
---

These ecosystems use the [static tier](/concepts/tiers/) only. They do not run every test: the import graph decides,
and the [safety rules](/concepts/safety-rules/) still apply.

## Go

Runner: `go test`. A package is its directory, and imports are resolved against the module path, including
`go.work` workspaces and `replace` directives. Go resolves imports at compile time, so the static graph is exact.
Verified end to end against real `go test`.

## Swift

Runner: `swift test` (SwiftPM). Selection is module-level, from the SwiftPM target layout. Xcode-only projects
without a `Package.swift` are not supported. Verified end to end against real `swift test`; a runner that hangs is
killed by [`--timeout`](/guides/timeouts/) along with the `xctest` it started in its own session.

## Dart and Flutter

Runners: `flutter test` or `dart test`. Edges come from `import`, `export` and `part` directives and `package:`
URIs. Covered by unit tests and `--dry-run` so far.

## Zig

Runner: `zig build test`. Edges come from `@import("x.zig")`, and inline `test` blocks count as tests. Named
modules are not followed, so those changes are conservative. Covered by unit tests and `--dry-run` so far.
