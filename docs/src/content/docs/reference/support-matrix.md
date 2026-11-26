---
title: Supported and unsupported
description: Which languages and runners trimtest supports on which tier, and what is not supported.
---

| | static | recorded (`--coverage`) | function-level |
|---|---|---|---|
| Python (pytest) | yes | yes | yes |
| JS/TS (Jest, Vitest) | yes | yes | yes (by function name) |
| Playwright | yes (`[map]` for E2E) | yes (Chromium JS coverage; only adds to the static graph) | no |
| Rust | yes | yes (`cargo llvm-cov`) | yes |
| Java (Gradle, Maven) | yes | yes (JaCoCo) | yes (by method signature) |
| Kotlin (Gradle, Maven) | yes | yes (JaCoCo) | yes (by function signature) |
| Go | yes | yes (`go test -coverprofile`) | yes |
| Dart, Flutter | yes | yes (`dart test --coverage`, `flutter test --coverage`) | yes |
| Swift (SwiftPM) | yes | yes (`swift test --enable-code-coverage`) | yes |
| Zig | yes | no | no |

## Verified against real tools

`go test`, `swift test`, pytest with coverage.py, Jest 29, Vitest, Playwright (real Chromium), `cargo test` with
`cargo llvm-cov`, Gradle 8 and Maven 3 with JaCoCo, and Dart 3 and Flutter 3 (static and recorded). Zig is
covered by unit tests and `--dry-run` so far.

## Platforms

Linux, macOS and Windows 10/11 (x86_64 and arm64) are supported. The test suite runs on all three in CI on every
push, and the soundness bench reports zero misses on each, over a smaller set of repositories on Windows. See the
[Windows guide](/guides/windows/).

## Not supported

- Xcode-only Swift projects without a `Package.swift`.
- Android-specific test runners and Android Gradle modules (they fall back to the static graph).
- Recorded tier for Zig, and for Playwright projects that run Firefox or WebKit (Chromium only).

Recordings are tied to the coverage tool version and the commit they were made at; against another `--base`
they are ignored with a warning.
