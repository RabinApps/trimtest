// How each language is traced (static tier) and measured (recorded tier). Mirrors the table in
// reference/support-matrix.md; keep the two in step.
export type Level = 'function' | 'file' | 'none';

export interface Tracing {
  id: string;
  name: string;
  runners: string;
  /** How the static graph links a test to the code it uses. */
  traced: string;
  /** What `record --coverage` measures with, or null where there is no recorded tier. */
  measured: string | null;
  /** Why there is no recording, or a caveat on it. */
  note?: string;
  level: Level;
  /** Wording for the granularity box when it is more precise than "function" or "file". */
  levelText?: string;
}

export const tracing: Tracing[] = [
  { id: 'python', name: 'Python', runners: 'pytest, unittest, nose2, behave', traced: 'import graph', measured: 'coverage.py', level: 'function' },
  { id: 'js', name: 'JavaScript and TypeScript', runners: 'Jest, Vitest, Mocha, node:test', traced: 'import graph', measured: 'V8 coverage', level: 'function', levelText: 'function (by name)' },
  { id: 'bun-deno', name: 'Bun and Deno', runners: 'bun test, deno test', traced: 'import graph', measured: 'lcov from bun test --coverage / deno coverage', level: 'file' },
  { id: 'playwright', name: 'Playwright', runners: 'Playwright (Chromium)', traced: 'import graph plus the [map] section for E2E', measured: 'Chromium and test worker JS coverage', note: 'A recording only adds to the static graph, never removes from it.', level: 'file' },
  { id: 'cypress', name: 'Cypress and WebdriverIO', runners: 'Cypress, WebdriverIO', traced: 'import graph plus the [map] section for E2E', measured: null, note: 'No recorded tier: the static graph decides.', level: 'none' },
  { id: 'rust', name: 'Rust', runners: 'cargo test', traced: 'import graph', measured: 'cargo llvm-cov', level: 'function' },
  { id: 'java', name: 'Java', runners: 'Gradle, Maven', traced: 'import graph', measured: 'JaCoCo', level: 'function', levelText: 'function (by method signature)' },
  { id: 'kotlin', name: 'Kotlin', runners: 'Gradle, Maven', traced: 'import graph', measured: 'JaCoCo', level: 'function', levelText: 'function (by function signature)' },
  { id: 'go', name: 'Go', runners: 'go test', traced: 'import graph, exact at compile time', measured: 'go test -coverprofile', level: 'function' },
  { id: 'dart', name: 'Dart and Flutter', runners: 'dart test, flutter test', traced: 'import graph, exact at compile time', measured: 'dart test --coverage, flutter test --coverage', level: 'function' },
  { id: 'swiftpm', name: 'Swift (SwiftPM)', runners: 'swift test', traced: 'names a file declares or uses, limited to the targets in Package.swift', measured: 'swift test --enable-code-coverage', level: 'function' },
  { id: 'xcode', name: 'Swift and Objective-C (Xcode)', runners: 'xcodebuild test', traced: 'module-level links', measured: 'xcodebuild -enableCodeCoverage, xccov', level: 'function' },
  { id: 'objc', name: 'Objective-C (SwiftPM targets)', runners: 'swift test', traced: 'module-level links', measured: 'swift test --enable-code-coverage', level: 'file' },
  { id: 'ruby', name: 'Ruby', runners: 'RSpec, Minitest', traced: 'static graph', measured: "Ruby's own Coverage module (loaded files)", level: 'file' },
  { id: 'php', name: 'PHP', runners: 'PHPUnit, Pest', traced: 'static graph', measured: 'log of files each PHP process loaded', level: 'file' },
  { id: 'dotnet', name: '.NET', runners: 'xUnit, NUnit, MSTest', traced: 'static graph', measured: 'coverlet collector (Cobertura)', level: 'file' },
  { id: 'meson', name: 'C and C++ (Meson)', runners: 'meson test', traced: 'sources and libraries in meson.build, #include lines', measured: null, note: 'No recorded tier: the static graph decides.', level: 'none' },
  { id: 'zig', name: 'Zig', runners: 'zig test', traced: 'static graph, conservative around named modules', measured: null, note: 'No recorded tier: the static graph decides.', level: 'none' },
  { id: 'elixir', name: 'Elixir', runners: 'ExUnit', traced: 'static graph', measured: null, note: 'No recorded tier: the static graph decides.', level: 'none' },
  { id: 'sql', name: 'SQL / PostgreSQL', runners: 'pgTAP, psql scripts', traced: 'static graph', measured: null, note: 'No recorded tier: the static graph decides.', level: 'none' },
  { id: 'shell', name: 'Shell scripts', runners: 'bats, shunit2, plain test scripts', traced: 'scripts they source or run, files they name', measured: 'strace (every file a test opens)', note: 'Recorded on Linux only; elsewhere the static graph decides.', level: 'file' },
  { id: 'cpp', name: 'C and C++ (CMake)', runners: 'CTest', traced: 'what CMake links into each test program, plus #include', measured: null, note: 'No recorded tier: the static graph decides.', level: 'none' },
  { id: 'device', name: 'Device and E2E runners', runners: 'Flutter Patrol, Maestro, Detox, Android instrumented', traced: 'static graph', measured: null, note: 'Not recorded: they need a device.', level: 'none' },
];
