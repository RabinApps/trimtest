---
title: Supported and unsupported
description: Which languages and runners trimtest supports on which tier, and what is not supported.
---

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
| Swift, Objective-C (Xcode projects) | yes | yes (`xcodebuild -enableCodeCoverage`, `xccov`) | yes |
| C, C++ (Meson) | yes | no | no |
| Zig | yes | no | no |
| Python (unittest, nose2, behave) | yes | yes (coverage.py) | yes |
| Mocha, `node:test` | yes | yes (V8 coverage) | yes (by function name) |
| Plain `node file.js` tests | yes | yes (V8 coverage) | no |
| tape | yes | no | no |
| Bazel test rules (any language) | yes (by target) | no | no |
| PowerShell (Pester) | yes | no | no |
| Claude Code plugins (`claude plugin test`) | yes (by plugin) | no | no |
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

## Maturity

Every row above is covered by tests. How far each was exercised against the real tool differs, so treat the
newest ones with matching care:

| Maturity | Runners |
|---|---|
| Stable: run against the real tool and benchmarked by mutation on several real repositories with zero misses | pytest, Vitest, `go test`, `cargo test`, Maven (Java, Kotlin), `dart test`, `flutter test` (including a real Flutter app) |
| Beta: run against the real tool, with zero misses where benchmarked by mutation, but on one repository, a small suite or few mutations, or verified by hand only | Plain `node file.js` tests (one repository, 508 files: compared with the files each test really loaded), tape (one repository, by hand), Jest (one repository, 9 test files; the suite caught 3 of 12 faults), SwiftPM (one Linux repository), Mocha, `node:test`, Deno, Python unittest, Ruby (RSpec), PHP (PHPUnit), .NET (xUnit). C and C++ with Meson was checked with planted changes on two C repositories; on one of them every change selected every test, so that run says little. Bun was benched on a repository with a single source file, so that run says little. Gradle and Playwright (Chromium) were verified by hand on small real projects, not by mutation. nose2, behave and Minitest ran against the real tool but were not benched |
| Experimental: not run against a real runner here (they need a device or browser, or the runner was unavailable), covered by unit and injected-recording tests only. The exceptions are Pester, run against real Pester 3 to 6 on Linux only, Bazel, whose selection equals the answer of `bazel query` on one small made-up workspace but was not run on a real project, Elixir, run against real `mix test` but with a benchmark that shows no precision, and C and C++ with CMake and shell scripts, which are new | Elixir (ExUnit; the benchmark selected every test on every mutation, so it shows no precision), Bazel, Pester, Claude Code plugins (the command was not run here), Flutter Patrol, Maestro, Detox, Android instrumented, Cypress, WebdriverIO, Pest, NUnit, MSTest, Zig, SQL (pgTAP, psql), shell scripts (run with real bats, bash and zsh: every file that 18 test files of 6 projects opened selects the test that opened it; most other test files of such projects run for every change, unless they are recorded: 164 recorded test files of 7 projects gave the same result after every file outside their recording was spoiled), Objective-C (SwiftPM; needs macOS, not run here), C and C++ with CMake (run against real CMake and CTest on Linux only, with Ninja and Makefiles), Xcode projects (run on macOS only; iOS simulators, UI tests and CocoaPods not run here) |

Experimental runners have the static graph as their floor, and config, lock files and native projects run
everything, but that floor is only as good as the graph. For browser and device runners (Cypress, WebdriverIO,
Patrol, Maestro, Detox, Android instrumented) the graph has no edges from a spec into the application code, so
application changes are not selected unless you link them with `[map]` or set `on_unobserved = "full"`. Do not read
"never trimmed below the static graph" as "sound". What these runners lack is proof against real projects, so
check the selection on your own repository with `trimtest select` and `--dry-run` before relying on it in CI.

The recorded tiers of Ruby, PHP and .NET were exercised against the real tools in tests but have no mutation
benchmark; only their static tier was benchmarked (RSpec, PHPUnit). Treat them as Beta at best.

## Verified against real tools

`go test`, `swift test`, pytest with coverage.py, Jest 29, Vitest, Playwright (real Chromium), `cargo test` with
`cargo llvm-cov`, Gradle 8 and Maven 3 with JaCoCo, Dart 3 and Flutter 3 (static and recorded), Mocha, `node:test`,
Bun, Deno, behave, nose2, RSpec, Minitest, PHPUnit, xUnit, ExUnit and `meson test`.
"Verified" means the real-tool tests ran, not that a benchmark covered them (see Maturity). `patrol_cli` was only checked for how it parses
the arguments trimtest builds. Zig is covered by unit tests and `--dry-run` so far.

## Platforms

Linux, macOS and Windows 10/11 (x86_64 and arm64) are supported. The test suite runs on all three in CI on every
push, and the soundness bench reports zero misses on each, over a smaller set of repositories on Windows. See the
[Windows guide](/guides/windows/).

## Not supported

- Xcode projects that reference targets of another `.xcodeproj`, and binary or XCFramework targets.
- Android-specific test runners and Android Gradle modules (they fall back to the static graph).
- C and C++ projects built with GN, plain Makefiles or Visual Studio, without CMake, Meson or Bazel.
- Recorded tier for Zig, C and C++, and for Playwright pages in Firefox or WebKit (Chromium only).

Recordings are tied to the coverage tool version and the commit they were made at; against another `--base`
they are ignored with a warning.
