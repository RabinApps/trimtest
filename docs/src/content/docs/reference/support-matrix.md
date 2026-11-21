---
title: Supported and unsupported
description: Which languages and runners trimtest supports on which tier, and what is not supported.
---

| | static | recorded (`--coverage`) | function-level |
|---|---|---|---|
| Python (pytest) | yes | yes | yes |
| JS/TS (Jest, Vitest) | yes | yes | yes (by function name) |
| Playwright | yes (`[map]` for E2E) | no | no |
| Rust | yes | yes (`cargo llvm-cov`) | no |
| Java/Kotlin (Gradle, Maven) | yes | yes (JaCoCo) | no |
| Go, Swift (SwiftPM), Dart/Flutter, Zig | yes | no | no |

## Verified against real tools

`go test`, `swift test`, pytest with coverage.py, Jest 29, Vitest, Playwright (real Chromium), `cargo test` with
`cargo llvm-cov`, and Gradle 8 and Maven 3 with JaCoCo. Flutter/Dart and Zig are covered by unit tests and
`--dry-run` so far.

## Platforms

Linux and macOS (x86_64 and arm64) are fully supported and measured by the bench. **Windows 10 and 11 (x86_64 and
arm64) is experimental**: it runs natively and the test suite runs on it in CI, but the soundness bench has not been
run there. See the [Windows guide](/guides/windows/).

## Not supported

- Xcode-only Swift projects without a `Package.swift`.
- Android-specific test runners and Android Gradle modules (they fall back to the static graph).
- Recorded tier for Go, Swift, Dart, Zig and Playwright.

Recordings are tied to the coverage tool version and the commit they were made at; against another `--base`
they are ignored with a warning.
