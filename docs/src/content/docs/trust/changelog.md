---
title: Changelog
description: "trimtest release notes: new language and runner support, selection and soundness fixes, and changes to CI behaviour in each version."
---

## Unreleased

- Builds from `develop` report `0.1.10-dev`.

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
