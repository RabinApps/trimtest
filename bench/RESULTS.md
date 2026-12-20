# Benchmark results

Mutation-based soundness check (`bench/bench.py`). For each repo it records a baseline, injects one
small fault at a time (operator swaps such as `==`/`!=`, `+`/`-`, `true`/`false`, `&&`/`||`) into a
non-test source file, and compares `trimtest run --full` with `trimtest run` (the selected subset).
A **miss** is a fault the full suite catches and the subset does not. Faults the full suite does not
catch say nothing about selection and are reported as "survived".

Run it yourself: `python3 bench/bench.py <chi|semver|click|ufo|logrus|collection|dargs|dpath|pathe|aho|codec|jinja|dryinf|fastroute|markdown|xcodeshop|xcodeshopios|phoenixshop|uvworkspace|pnpmworkspace|dartmonorepo|springshop|railsengine|phpunitshop|dotnetshop> [--coverage] [--mutations N] [--seed S]`
(needs the toolchain for the repo; clones go to `bench/work/`, which is git-ignored).

## Runs of 2026-12-11 (current branch)

Made with `python3 bench/bench.py <repo> --mutations 12 --seed 1`, plus `--coverage` for the recorded tier. The logs
are not kept in the repository; the numbers below are copied from them. Every completed run had zero misses.

| Repo | Tier | Faults caught by the full suite | Misses | Miss-rate 95% Wilson interval | Mean selected |
|---|---|---|---|---|---|
| go-chi/chi | static | 5 | 0 | 0–43% | 77.1% |
| pallets/click | static | 7 | 0 | 0–35% | 100.0% |
| pallets/click | recorded | 7 | 0 | 0–35% | 39.0% |
| sirupsen/logrus | static | 7 | 0 | 0–35% | 79.8% |
| unjs/pathe | static | 12 | 0 | 0–24% | 79.2% |
| unjs/pathe | recorded | 12 | 0 | 0–24% | 70.8% |
| dart-lang/core (collection) | static | 6 | 0 | 0–39% | 55.6% |
| pallets/jinja | static | 7 | 0 | 0–35% | 92.0% |
| pallets/jinja | recorded | 7 | 0 | 0–35% | 43.1% |
| dtolnay/semver | static | 9 | 0 | 0–30% | 86.1% |
| unjs/ufo | recorded | 12 | 0 | 0–24% | 40.4% |

- **unjs/ufo static did not run:** `npm install` returned a registry 404 for `eslint-scope@9.1.3`, and the cause is not
  known. The recorded run passed the same install, so this is unexplained.
- **Fixture `extstate`** (two tests, shared state): 8 faults, 0 misses, mean selected 100%. Too small to test the
  shared-state case it models.
- **Sample size:** runs catch 5–12 faults, and mutations repeat source lines, so the distinct-fault count is lower. A
  miss-rate claim of 5% needs about 60 independent faults; 1% needs about 300.

Earlier runs follow. They were made on older code and are not re-checked against this branch.

## Evidence fixtures (Phase 5 of the architecture review, 2026-12-13)

Eight small bundled projects, each built to exercise one edge the review found untested, run with
`python3 bench/bench.py <key> [--coverage] --faults operator,delete,rename,config`. Unlike the repositories above, each fixture
lists **named edits** (`edits=` in `bench/bench.py`): one mutation per edge, because a router, a template, a manifest or a
`spec/dummy` file has no operator for the random mutators to flip. One machine (macOS arm64; Elixir 1.20, Gradle 9.9 with
JDK 17, Ruby 2.6 with Rails 6.1, PHP 8.6 with PHPUnit 11, .NET SDK 11, Dart 3.14, uv 0.13, pnpm 11). A repo whose tool is
missing is skipped with a message. **Two things are not covered:** the Flutter variant (no `flutter` on this machine, so the
Dart monorepo is plain Dart) and a Kotlin Android module (no Android SDK here; not attempted).

Misses are listed first because they are the point. Each is a fault the full suite catches and the selected subset does not.
Nothing was fixed here; the fixes belong to the adapter sessions.

| # | Fixture / tier | Mutation that exposed it | Selected | What it shows |
|---|---|---|---|---|
| 1 | `uvworkspace`, static | `packages/core/src/acme_core/labels.py`: `item(s)` -> `item(z)` (function used only by `acme_app`, no core test asserts it) | 0 of 3 | Imports across uv workspace members are not traced by the static tier. The recorded tier selects 2 of 3 and catches it, so the gap is static-only |
| 2 | `dartmonorepo`, static | `packages/legacy/lib/legacy.dart`: `total(prices, 0.2)` -> `0.3` | 0 of 5 | A nested pubspec that is not in `workspace:` or `melos.yaml` is not treated as a test project at all: its own test is never selected |
| 3 | `dartmonorepo`, static | `packages/core/lib/src/money.dart` (3 edits: `+` -> `-`, `isEmpty`, `labels.dart`) | 3 of 5 | The same unlisted `legacy` package path-depends on `acme_core`; a core change never selects `legacy_test.dart`. Not counted as a miss by the harness (other selected tests fail too), but legacy's test is reached and not selected |
| 4 | `dartmonorepo`, full run | `trimtest run --full` at the workspace root | n/a | Runs `dart test` at the root only. With no root `test/` it fails ("No test files were passed"); with one, it passes while running none of the members' tests (1 of 5). `--full` is not the full suite in a pub workspace. The fixture needs a root smoke test for the baseline to be green, and the bench compares against an `oracle` (every package's `dart test`) instead of `run --full` |
| 5 | `springshop`, recorded | rename `src/main/java/com/acme/shop/config/ShopConfig.java` -> `renamed_ShopConfig.java` | 0 of 3 | The `@Configuration` class defining the `TaxPolicy` bean (no import anywhere) is renamed; the bean disappears, context tests fail, and nothing is selected. Pattern D: a rename after recording has no edge |

Misses 3 and 4 are findings from reading the selection output and the full-run command, not harness-counted misses.

| Fixture | Edge it models | Tier | Edits | Faults caught by full suite | Misses | Mean selected |
|---|---|---|---|---|---|---|
| `phoenixshop` | router `scope` alias prefix, controller -> view -> `.heex`, `defimpl` of `String.Chars` and `Phoenix.HTML.Safe` | static (Elixir has no recorded tier) | 8 + delete + rename | 9 | 0 | 50.0% |
| `uvworkspace` | sibling-member imports, transitive member | static | 3 of 5 ran (the run stopped on a bad edit pattern, since fixed) | 3 | 1 (miss 1) | 33.3% |
| `uvworkspace` | same | recorded | 5 + delete + rename + config | 7 | 0 | 60.0% |
| `pnpmworkspace` | `workspace:*` packages, `exports` subpaths | recorded | 5 + delete + rename + config | 7 | 0 | 73.3% |
| `dartmonorepo` | pub workspace, transitive path deps, unlisted nested package | static | 6 + delete + rename + config | 9 | 1 (miss 2) | 40.0% |
| `springshop` | abstract `@SpringBootTest` base, constructor injection, `@Configuration` bean | recorded (JaCoCo) | 4 + delete + rename | 6 | 1 (miss 5) | 58.3% |
| `railsengine` | engine routes, Zeitwerk autoload, `spec/dummy` initializer and routes | static | 6 + delete + rename | 8 | 0 | **100%** |
| `phpunitshop` | interface-constant-only class, `autoload.files`, `require`d config, project base test class | recorded (include log) | 5 + delete + rename | 7 | 0 | **100%** |
| `dotnetshop` | constant-only class, record, attribute class, `InternalsVisibleTo` | recorded (coverlet) | 5 + delete + rename | 6 | 0 | 53.3% |

Read the zero-miss rows with these caveats:

- **`railsengine` and `phpunitshop` selected every test for every change** (100%). Zero misses there is the static fallback
  behaviour, not evidence the tracing is right. For PHP the recorded tier did produce recordings (12 recorded selections) yet the
  unrelated test was still selected every time, which is over-selection worth looking at (the project's own base class or
  the framework heuristics are the likely cause; not investigated).
- **`railsengine`** needed `[runner] ruby = "bundle exec"` in its `trimtest.toml`: by default trimtest runs bare `rspec` and the
  baseline fails ("failed to start rspec") in a Bundler project with a vendored path. That is a usability finding, not a miss.
- Edits are few (4 to 8 each) and deterministic, so the intervals are wide (upper bound about 30 to 40%). This is a check that
  each edge is exercised, not a miss-rate estimate.
- `rename` and `config` faults sometimes "survived" (the full suite also passed), for example renaming `lib/shop/money.ex` in
  Phoenix or breaking `package.json` in the pnpm fixture. Those are not selection results.
- The Phoenix `defimpl`, router `scope`, and `.heex` edits all selected correctly (1 to 2 of 3 tests), so the Elixir gaps the
  review suspected did not reproduce with these edits. Phoenix `scope`-less nested aliases and LiveView were not tried.
- Recorded-tier PHPUnit and .NET ran against the real tools; the Dart and Rails runs have no recorded tier in this bench.

## Results (single machine, small samples)

| Repo | Language / runner | Tier | Mutations | Caught by full suite | **Misses** | Mean tests selected |
|---|---|---|---|---|---|---|
| go-chi/chi | Go | static | 12 | 8 | 0 | 100% of library mutations (35/35 test units) |
| dtolnay/semver | Rust (cargo) | static | 12 | 9 | 0 | about 75% (3 of 4 units) |
| unjs/ufo | TS / Vitest | static | 12 | 12 | 0 | about 92% (12 of 13) |
| pallets/click | Python / pytest | static | 15 | 12 | 0 | 100% (43/43; every `src/click` file is reached through `click/__init__.py`) |
| unjs/ufo | TS / Vitest | recorded + function-level | 12, plus 5 more seeds x 15 | about 10 of 12 per run | 0 | 42% (seed 1) |
| pallets/click | Python / pytest | recorded + function-level | 15 | 12 | 0 | 59% (2026-11-27, click 08b803c) |
| sirupsen/logrus | Go | static | 12 | 6 | 0 | 65% |
| dart-lang/core (collection) | Dart (`dart test`) | static | 12 | 10 | 0 | 79% |
| unjs/pathe | TS / Vitest | recorded + function-level | 12 | 11 | 0 | 65% |
| BurntSushi/aho-corasick | Rust (cargo) | recorded (cargo-llvm-cov) | 12 | 7 | 0 | 59% |
| apache/commons-codec | Java / Maven | recorded (JaCoCo) | 10 | 9 | 0 | **12%** (87 test classes) |
| pallets/jinja | Python / pytest | recorded + function-level | 15 | 10 | 0 | 35% |
| kentcdodds/kcd-scripts | JS / Jest | recorded + function-level | 12 | 3 | 0 | 33% |
| apple/swift-algorithms | Swift (SwiftPM) | static | 8 | 8 | 0 | 100% (module-level granularity) |
| FasterXML/jackson-module-kotlin | Kotlin / Maven | recorded (JaCoCo) + function-level | 12 | 7 | 0 | **36%** (133 test classes; static 99%) |


### click static tier: why 87% became 100% (2026-11-27)

Rerun on click 08b803c (43 test units), static 15 mutations: 0 misses, 100% selected; recorded
(`--coverage`) 15 mutations: 0 misses, 58.6% selected. Not a trimtest regression: the very first
commit's binary also selects 43/43 for an edit to any `src/click/*.py` (checked), and so do 8.1.8 and
8.2.0 clones (20/20). Every test imports `click`, whose `__init__.py` imports every module, so each
source file is a transitive dependency of every test; this is required for soundness, not an
over-approximation. Edits to `docs/conf.py` and `examples/*` select 0 tests. The old 87% most likely
came from a seeded sample that included such files (13/15 = 87%); that is inferred from those
numbers, the old run's mutation list was not kept. The current sampler picks only `src/click` files
for this clone, hence 100%. The old 32% recorded figure was likewise a different sample/click version
(later recorded reruns gave 56%, 47%).

## What this shows

- **No misses in the earlier runs below.** Across the 15 rows above (13 distinct repositories; ufo and click appear on both tiers: Go, Rust, Python, TS/Vitest, JS/Jest, Java/Maven, Kotlin/Maven, Dart, Swift) the selected subset caught every fault the
  full suite caught.
- **The static tier is sound but gives little saving on tightly coupled code** (chi, click, ufo all
  select 75-100%): one hub module imports everything, so most changes reach most tests.
- **Recording is where the savings come from**: click drops from 87% to 32% selected and ufo from
  92% to 42%, with the same zero misses. The best case is commons-codec (many small, independent
  classes): 12% of tests selected on average. Recording that class-by-class took 11 minutes for 87
  test classes under Maven + JaCoCo, a one-time baseline cost.

## Caveats

- **Registry and counts.** `bench/bench.py` registers 24 open-source repositories (26 entries: three `dart-lang/core`
  packages share one repository) and 3 bundled fixtures (`sqlshop`, `xcodeshop`, `xcodeshopios`). Each of the 24 appears in
  this file. The `extstate` fixture (a competitor-equivalent scenario, see `bench/fixtures/extstate/README.md`) is not
  counted: it has no recorded run here yet.
- **Interval.** With 12 faults and no misses, the 95% Wilson interval for the miss rate is 0 to 24%. Each run prints the
  interval and the pooled figure over its repos (`bench/bench.py`, `wilson_interval`). A miss rate from a few dozen faults
  says little more than that.
- A first jinja run was invalid: `trio` (needed by its `conftest.py`) was not installed, so the full
  suite failed on every mutation and `record --coverage --lenient` tolerated it. The harness now
  requires the full suite to pass on the unmodified tree before injecting faults. The numbers above
  are from the corrected rerun.
- Samples are small (12-15 faults per repo; one repo per tier per language). Zero misses is
  encouraging, not a proof. Simple operator mutations also under-represent faults that only show in
  rarely-run paths.
- One early recorded-tier run on ufo reported 3 misses. The identical faults were caught in all
  seven later runs, and I could not reproduce the miss. I suspect an unstable test-runner state after
  rapid same-file edits, not a selection fault, but I did not confirm it. The harness now re-runs any
  miss once and reports a flip as `UNSTABLE` instead of a miss.
- Spurious subset failures (tests that only fail when run alone, like click's `test_echo_via_pager.py`,
  which depends on another test importing a module first) can make a fault look "caught". They cannot
  hide a miss. `record --coverage --lenient` skips measuring such units.
- Swift is module-level: every `Sources/Algorithms` change selects all 27 test units (sound, no
  saving). `swift-argument-parser` could not be used: its own suite fails on a clean tree here
  (tests look for a built `generate-manual` executable at a path the new SwiftPM layout does not
  produce), so the bench refused to start.
- Jest was benchmarked only on kcd-scripts (9 test files; 3 of 12 faults were caught by the suite).
- Not benchmarked by mutation (later sections add Kotlin on Maven and Playwright): Zig, Playwright (verified by hand with Chromium, not by mutation), Kotlin
  (verified on a small real Gradle build, not by mutation) and multi-module Gradle on a real repo.

## Rerun after the soundness work (`--faults all`)

Full rerun on a build with all fixes (including "a deleted file no test depends on forces a full
run"). Per repo: 12 operator mutations plus one fault each of: delete a source file, rename one,
break the project config (`go.mod`, `Cargo.toml`, `pyproject.toml`, `pubspec.yaml`,
`Package.swift`, `package.json`). Seed 1, auto tier, baseline from `record --run`, one machine.
"Caught" = the full suite failed on the fault; "survived" = the full suite also passed, which says
nothing about selection. **Misses: 0 on every repo; unstable flips: 0.**

| Repo | Operator mutations (caught by full suite) | Misses | Mean tests selected | delete | rename | break config |
|---|---|---|---|---|---|---|
| go-chi/chi | 12 (8) | 0 | 73% | caught | survived | caught (full run) |
| dtolnay/semver | 12 (9) | 0 | 83% | caught (full run) | caught (full run) | caught (full run) |
| pallets/jinja | 12 (7) | 0 | 92% | caught | caught | caught (full run) |
| sirupsen/logrus | 12 (7) | 0 | 79% | caught | survived | caught (full run) |
| BurntSushi/aho-corasick | 12 (7) | 0 | 67% | caught | caught | caught (full run) |
| dart-lang/core (collection) | 12 (7) | 0 | 56% | caught | survived | caught (full run) |
| apple/swift-algorithms | 12 (12) | 0 | 100% | caught | survived | caught (full run) |
| unjs/ufo | 12 (10) | 0 | 92% | survived | caught | caught (full run) |

The earlier semver miss (deleting the declared Cargo bench target `benches/parse.rs`) is fixed: a
deleted tracked file that no test is known to depend on now forces a full run for its adapter, and
semver selects 6/6. It is also covered by `deleting_a_file_no_test_depends_on_runs_everything`.

Not measured in this rerun:
- **pallets/click**: baseline not green here. **unjs/pathe**: the full suite failed on the unmodified
  tree this time (it passed in the earlier results above, so treat this as an environment problem).
  **kcd-scripts**: `npm install` failed. **commons-codec**: no Maven installed. The earlier results
  for these repos stand, but they were not rerun against the latest build.
- **Build-directory fault** (source under `build/dist/venv/target`): no repo had tracked sources
  there, so it was never exercised end to end; the `phase1.rs` fixtures cover that case.
- Only the static/auto tier from `record --run` was rerun, not `record --coverage` (the recorded tier).
- One sample per structural fault kind per repo, so the structural columns are spot checks.

## Rerun with `--coverage` (recorded tier)

Same faults and seed as the rerun above, but the baseline is `record --coverage --lenient`, so
selection uses measured execution wherever a recorder exists (Python, Jest/Vitest, Rust; Go, Dart
and Swift have none and use the static graph). **Misses: 0 on every repo; unstable flips: 0.**

| Repo | Recorder | Operator mutations (caught by full suite) | Misses | Mean tests selected | delete | rename | break config |
|---|---|---|---|---|---|---|---|
| go-chi/chi | none (static) | 12 (8) | 0 | 73% | caught | survived | caught (full run) |
| dtolnay/semver | cargo-llvm-cov | 12 (9) | 0 | 75% | caught (full run) | caught (full run) | caught (full run) |
| pallets/jinja | coverage.py | 12 (7) | 0 | 92% | caught | caught | caught (full run) |
| unjs/pathe | V8 | 12 (12) | 0 | 67% | survived | caught (full run) | caught (full run) |
| sirupsen/logrus | none (static) | 12 (7) | 0 | 79% | caught | survived | caught (full run) |
| BurntSushi/aho-corasick | cargo-llvm-cov | 12 (7) | 0 | 67% | caught (6 of 14 selected) | caught | caught (full run) |
| dart-lang/core (collection) | none (static) | 12 (7) | 0 | 56% | caught | survived | caught (full run) |
| apple/swift-algorithms | none (static) | 12 (12) | 0 | 100% | caught | survived | caught (full run) |
| unjs/ufo | V8 | 12 (10) | 0 | 42% | survived | caught (full run) | caught (full run) |

What the run found and fixed along the way:
- **Recording abort (fixed):** `record --coverage` stopped measuring a whole adapter when its first
  test unit had nothing to measure (a doctest-only Rust file). The Rust repos recorded nothing in
  the first attempt. Fixed in `94038de` with `unmeasurable_units_do_not_abort_recording_of_the_rest`.
- **Bench harness (fixed):** a mutant that makes a test loop forever could hang the run, because the
  timeout killed only the direct child. Timeouts now kill the process group. Swift's `xctest` runs in
  its own session, so for the one swift mutant that loops (`Permutations.swift`) the stuck `xctest`
  processes were killed by hand; the fault counts as caught (a hang is a failed run).

Caveats:
- Baselines for jinja, pathe and ufo reused recordings from earlier runs that were still valid
  (same test and dependency fingerprints), so those were not re-measured from scratch this time.
- Not run: click (full suite not green on the clean tree here), kcd-scripts (setup failed),
  commons-codec (no Maven). No repo had sources under `build/dist/venv/target`, so that fault kind
  is still only covered by fixtures.
- swift-algorithms was run on its own, after the main run skipped it because I had stopped an
  earlier attempt mid-mutation and left a mutant in its work tree. It was restored before the rerun.
- One sample per structural fault kind per repo; these are spot checks, not statistics.

## Follow-up: the three repos that did not run, and a precision fix

Recorded tier (`--coverage`), same faults and seed. **Misses: 0, unstable flips: 0 on every repo.**

| Repo | Recorder | Operator mutations (caught by full suite) | Misses | Mean tests selected | delete | rename | break config | source under `build/` |
|---|---|---|---|---|---|---|---|---|
| pallets/click | coverage.py | 12 (9) | 0 | 56% | caught | caught | caught (full run) | n/a |
| pallets/jinja | coverage.py | 12 (7) | 0 | 43% | caught | caught | caught (full run) | n/a |
| kentcdodds/kcd-scripts | V8 (Jest) | 12 (3) | 0 | 79% | survived | caught (full run) | caught (full run) | survived (6 of 9 selected) |
| unjs/pathe | V8 (Vitest) | 12 (12) | 0 | 67% | survived | caught (full run) | caught (full run) | n/a |

What changed:
- **click** previously did not run: its `examples/*` subprojects each got their own pytest adapter with
  zero tests, and a full run executed pytest for them ("no tests ran" is a nonzero exit). An adapter
  with no tests now runs no commands (`projects_without_tests_run_no_commands`).
- **kcd-scripts** previously failed at `npm install` because of a permissions problem in the shared
  npm cache on this machine; it was installed with a private cache. It is the first repo where the
  build-directory fault ran: a mutation in `src/scripts/build/rollup.js` selected 6 of 9 tests, which
  confirms that sources under a directory named `build` are no longer skipped.
- **pathe** passed on rerun; the one earlier "not green on the clean tree" was transient.
- **Precision fix:** click selected 100% of tests (jinja 92%) because a `conftest.py`-style scope rule
  applied even to tests with a valid recording. The rule now defers to the recording
  (`conftest_scope_rule_defers_to_a_valid_recording`). Rerun: click 56%, jinja 43%, still 0 misses.
  (Earlier runs of these two selected 32% and 35%; those used different recorded tests and are not
  directly comparable.)

Not exercised at the time of this run (later sections cover them: Maven Java/Kotlin recordings and Jest by mutation; Gradle and Playwright by hand
were run through their real runners afterwards): Gradle, Maven, Playwright and Jest (only Vitest,
pytest, `cargo llvm-cov`, `go test`, `swift test` and Dart were run end to end), and the recorded tier
for Java/Kotlin on a real project.

## Windows (`windows-latest`, x86_64)

The same harness on a GitHub-hosted Windows runner (Python 3.12, Node 20, Go stable, `cargo-llvm-cov`,
pnpm and uv on `PATH`), 10 mutations per repo, recorded tier where a recorder exists. Nine repos in
one run, `44984071733` at commit `a6fabba`; the two Python rows were re-confirmed by run
`45024165105` at commit `97906e4`, which records through the project's own `.venv` interpreter (see
below). **Misses: 0 on every repo; unstable flips: 0.** Reproduce with
`gh workflow run bench-windows.yml`.

| Repo | Language / runner | Tier | Mutations | Caught by full suite | **Misses** | Mean tests selected |
|---|---|---|---|---|---|---|
| go-chi/chi | Go | static | 10 | 6 | 0 | 70% |
| sirupsen/logrus | Go | static | 10 | 5 | 0 | 83% |
| dtolnay/semver | Rust (`cargo llvm-cov`) | recorded | 10 | 7 | 0 | 70% |
| BurntSushi/aho-corasick | Rust (`cargo llvm-cov`) | recorded | 10 | 6 | 0 | 70% |
| unjs/pathe | TS / Vitest (V8) | recorded + function-level | 10 | 10 | 0 | 68% |
| unjs/ufo | TS / Vitest (V8) | recorded + function-level | 10 | 9 | 0 | 92% |
| kentcdodds/kcd-scripts | JS / Jest (V8) | recorded + function-level | 10 | 0 | 0 | 81% |
| pallets/click | Python / pytest (coverage.py) | recorded + function-level | 10 | 7 | 0 | 47% |
| pallets/jinja | Python / pytest (coverage.py) | recorded + function-level | 10 | 7 | 0 | 39% |

What this run exercised that Linux and macOS do not: drive-letter and backslash paths mapped back to
repo-relative files (from `cargo llvm-cov` and from V8), `npx`/`pnpm`/`npm` resolved through `.cmd`
shims, a CRLF working tree (`windows-latest` configures git with `core.autocrlf=true`) fingerprinted
as the LF one is, and deep `node_modules`/`target` trees that need `core.longpaths`.

Fixed along the way: click and jinja recorded **nothing** in the first Windows run (both selected every
test, 100% and 90%). They ship a `uv.lock`, so the runner is `uv run pytest`, but the recorded tier
measured with a bare `python3` — and a Windows venv has `python.exe` and no `python3.exe`, so that
name resolved outside the environment, where `coverage` is not installed. The coverage commands now
go through the runner prefix (`uv run python -m coverage ...`), the bench installs coverage into that
same uv environment and sets `UV_NO_SYNC` so `uv run` does not re-sync it away, and the log prints
whether each interpreter can see coverage. With the fix the two repos select 47% and 39% of their
tests with the same zero misses.

That fix still paid for two `uv run` wrapper spawns per measured test unit. A project that keeps its
environment in `.venv` is now measured through that interpreter directly - or through the environment
`UV_PROJECT_ENVIRONMENT` names, since uv prefers it over a possibly stale `.venv`; a configured
environment with no interpreter falls back to `uv run python`, never to `.venv`. Checked by hand on
`bench/work/click`: with `UV_PROJECT_ENVIRONMENT` pointing at a second environment carrying
coverage 7.6.0 beside a `.venv` carrying 7.17.4, `record --coverage` wrote 42 recordings stamped
`Coverage.py, version 7.6.0` with every coverage command going through that interpreter, and `select`
read 14 of 43 tests from the recording; without the variable it probed `.venv` instead, found the
recordings stale and fell back to the static graph, selecting all 43.

### `--uv-env`: the same branch on Windows

`bench.py --uv-env` automates that check: it builds a second environment with coverage pinned to
7.6.0 against the `.venv`'s latest, leaves `.venv` on `PATH` and in `VIRTUAL_ENV` so the stale
environment is still there to be picked by mistake, and names the second one with a **relative**
`UV_PROJECT_ENVIRONMENT` - the form uv resolves against the project root, whose Windows join is the
part macOS cannot exercise. Every recording has to be stamped by that second environment's coverage
or the run stops, so a `.venv` measurement cannot pass as success. Run `45062018959` at commit
`361d233`, 10 mutations per repo:

| Repo | Recordings stamped by `../<repo>-uv-alt` | Selections from the recorded tier | Caught by full suite | **Misses** | Mean tests selected |
|---|---|---|---|---|---|
| pallets/click | 43 of 43 test units | 201 | 7 | 0 | 47% |
| pallets/jinja | 21 of 24 test units | 67 | 7 | 0 | 39% |

The full-suite failures were caught by the subset in both repos, and the recorded tier was consulted
for every one of those selections rather than silently falling back to the static graph. The savings
match the plain recorded rows above (click 47%, jinja 39%) because the second environment sits
*beside* the clone, as `../<repo>-uv-alt`: an earlier run kept it at `envs/uv-alt` inside the clone,
where pytest collected its installed packages as project tests (jinja 24 -> 83 test units, click
43 -> 48) and the savings were computed against inflated totals.

The workflow now writes `bench/results-<repo>.json` per repo; it used one output path for every
invocation, so only the last repo's JSON reached the artifact.

Caveats:
- **kcd-scripts contributed no evidence here**: none of its 10 faults failed the full suite, so there
  was no fault for the subset to miss (the same was true on Linux and macOS).
- One machine, one seed, 10 faults per repo: the same small-sample caveat as the sections above.

### The static-fallback guard

A recorded run whose recordings exist but that reads none of them is not a zero-miss result: the
static graph selected everything, so the misses say nothing about the recordings. Every `--coverage`
run now counts recorded-tier selections and, when that count is zero, fails the bench (exit 1, a
bordered `FAIL` block) and writes `"static_fallback": true`; the workflow's guard step reads those
flags and turns the job red. Silence there means the recordings were used.

`--tier static --coverage` is the exception: the static graph is the request, so the bench completes
and the run stays red on purpose through the same flag, rather than always failing by design. The
workflow's new `tier` input (`auto` or `static`) dispatches that path; run `45067587532` at `d5298b2`
shows the bench step succeeding while the guard step failed the job, and the normal run
`45068377529` at the same commit shows the guard green when the recorded tier is read.

The unintended half is exercised on demand by `--stale-recordings` (workflow input
`stale-recordings`): it leaves every recording in the map but restamps it as another interpreter's,
which is what the selector refuses, so a normal `--tier auto` run must end in the failure above.
Run `45077188731` at `18e9679` is that case on Windows: 43 recordings restamped, 0 recorded-tier
selections, the bench step succeeded with its exit status carried by the `FAIL` block and the
`static_fallback` flag, and the guard step failed the job.

## Go recorded tier (`--coverage`)

`go test -coverprofile` recordings (file-level), Linux x86_64, Go 1.24, 12 mutations per repo:

| repo | test units | mutations caught by full suite | misses | mean selected |
|---|---|---|---|---|
| chi | 35 | 8 | 0 | 18.3% |
| logrus | 26 | 7 | 0 | 56.4% |

Both runs used recorded-tier selections (67 for chi, 149 for logrus). Zero misses.

## Go function-level recorded tier (`--coverage`)

Per-line coverage comes from the blocks of the `go test -coverprofile` profile (every line of a block that ran counts
as executed). Linux x86_64, Go 1.24, 12 mutations per repo, `--test-timeout 120`. Zero misses on both.

| repo | caught by full suite | file-level recorded | function-level recorded |
|---|---|---|---|
| chi | 8 | 18.3% selected | **6.9%** (19 recorded selections) |
| logrus | 7 | 56.4% | **43.3%** (108 recorded selections) |

## Java function-level recorded tier (commons-codec, `--coverage`)

Linux x86_64, JDK 21, Maven 3, 12 mutations, `--seed` default. commons-codec inherits the JaCoCo agent from
`commons-parent`, so this run also covers trimtest reusing a build's own agent instead of injecting a second one.

| tier | test units | caught by full suite | misses | mean selected |
|---|---|---|---|---|
| static (recordings unusable, before the agent fix) | 90 | 12 | 0 | 25.1% |
| recorded, function-level | 90 | 12 | 0 | **19.5%** (211 recorded selections) |

Two bugs surfaced while getting this run to work, both fixed with regression tests:

- A `/*` inside a Javadoc comment (`'/*'` in `Rule.java`) was read as a nested comment, so every later edit in
  that file was invisible. The first run of this bench missed a fault in `Rule.java` because of it.
- A second JaCoCo agent made every test unit fail to record, so the recorded tier silently fell back to the
  static graph (0 recorded selections).

## Dart recorded tier (`--coverage`)

`dart test --coverage` recordings (file-level), Linux x86_64, Dart 3.14, dart-lang/core `pkgs/collection`,
12 mutations:

| repo | test units | caught by full suite | misses | mean selected |
|---|---|---|---|---|
| collection | 21 | 7 | 0 | **4.4%** (11 recorded selections) |

All 21 test units were recorded and stamped with the Dart SDK version. The 5 faults the full suite did not catch
are in `benchmark/`, which no test runs. The bench has no Flutter project; Flutter recording is covered by the
real-tool test `flutter_recording_with_real_flutter_test` only.

## Dart function-level recorded tier (`--coverage`)

Executed lines from `dart test --coverage` are matched to function, class-header and statement units, so an edit
to a function no test ran selects nothing. Linux x86_64, Dart 3.14, dart-lang/core packages, 12 mutations each
(same seed for both tiers):

| repo | test units | misses | static tier | file-level recorded | function-level recorded |
|---|---|---|---|---|---|
| collection | 21 | 0 | 55.6% | 4.4% | **3.6%** |
| args (`dargs`) | 10 | 0 | 45.0% | not measured | **20.8%** |
| path (`dpath`) | 9 | 0 | 75.0% | not measured | **46.3%** |

Mean share of test units selected; lower is better. Every fault the full suite missed is in `benchmark/` or
`example/`, which no test runs, so none count as a miss. The file-level figure for `collection` is from the earlier
Dart recorded-tier run. Recordings made before this change carry no function data and stay file-level until
re-recorded; the first function-level run of `collection` reused them and so reproduced the file-level number,
which is why it was recorded again from scratch.

## Rust function-level recorded tier (`--coverage`, `cargo llvm-cov`)

Zero misses on both repos. Only the test units coverage can measure are narrowed; the rest stay on the static graph.

| repo | file-level recorded | function-level recorded |
|---|---|---|
| semver | 75.0% selected | 63.9% |
| aho-corasick | 66.7% | 64.9% |

## Swift recorded tier (`--coverage`, swift-algorithms, Swift 6.4.3 on Linux)

27 test units recorded (baseline 22-44s). All 12 mutations caught, zero misses, mean 21.3% of tests selected
(typically 1/27; Suffix 4/27, Intersperse 3/27; the `while true` in `Rotate.swift` and the `lastIndex` change in
`Permutations.swift` select 27/27 because every test reaches them).

Two of the mutants loop forever. The first attempt stalled on one until the bench's 30-minute limit, so the bench
gained `--test-timeout SECONDS` (passed to `trimtest run --timeout`); this run used `--test-timeout 120`.

## Swift function-level recorded tier (`--coverage`, swift-algorithms)

Per-line coverage comes from the codecov segments `swift test --enable-code-coverage` writes. All 12 mutations
caught, zero misses, mean 21.3% -> 13.0% of tests selected (`Rotate.swift` mutation 27/27 -> 1/27, `Intersperse`
3 -> 2). Baseline recording 54s, 27 test units. The `Permutations.swift` mutation still selects 27/27: the edited
line is reached by every test.

## Kotlin function-level recorded tier (jackson-module-kotlin 2.17.2, Maven, `--coverage`)

Linux x86_64, JDK 21, Maven 3.9, Kotlin 1.7.22 (the project's own `kotlin-maven-plugin`), 12 mutations, `--seed` 1,
`--test-timeout 300`. 133 test units (one per test class), 23 main Kotlin files. Only the Java/Kotlin line is new:
the repo is `jacksonkt` in `bench/bench.py`, pinned to the `jackson-module-kotlin-2.17.2` tag. The unmodified suite
passes (406 tests, 23 skipped). The baseline recording took 51 minutes (it exceeded the bench's old fixed one-hour
limit once, resumed from its progress file; the bench gained `--baseline-timeout SECONDS`).

| tier | test units | caught by full suite | misses | mean selected |
|---|---|---|---|---|
| static | 133 | 7 | 0 | 99.2% |
| recorded, function-level | 133 | 7 | 0 | **36.0%** (562 recorded selections) |

The static graph is close to useless here: Kotlin top-level declarations are package-wide, so almost every file
is a dependency of almost every test. The recordings narrow single edits to 1-25 tests (`ArgumentBucket.kt`
`containsKey` 25/133, `KotlinBeanDeserializerModifier.kt` 3/133, `KotlinModule.kt` 7/133). The five faults the
full suite did not catch are not misses. Not measured: a recorded file-level Kotlin baseline (it would need a
second 50 minute recording with the previous build), so the function-level gain over file-level recording is not
quantified here.

## Playwright browser-coverage recorded tier (Justified-Gallery 4.0.2, `--coverage`)

Linux x86_64, Node 22.23, `@playwright/test` 1.62.1 driving a Chromium 1243 build (symlinked into the
Playwright browsers directory under the revision name 1234 that 1.62.1 asks for), Vite dev server as the
`webServer` (its root is `test/browser`, so pages are `/html/x.html` and the library is served as `/@fs/<abs>/src/x.ts`
with inline source maps), `CI=1`, 12 mutations, `--seed` 1, `--test-timeout 300`. 31 test units: 19 Playwright
specs and 12 Vitest files. Repo is `jgallery` in `bench/bench.py`. The unmodified suite passes.

| tier | test units | caught by full suite | misses | mean selected |
|---|---|---|---|---|
| recorded (Playwright browser coverage + Vitest V8) | 31 | 8 | **0** | 53.2% (167 recorded selections) |

Baseline recording took 101s. All 8 mutants the full suite caught were in `src/*.ts` and were caught by the selected
subset (20-21 of 31 units; the library is one import tree that every page loads, so every Playwright spec executes
it). The four it did not catch are not misses: two in `scripts/*.mjs` (selected 0), a default option in
`src/defaults.ts` that no test observes (selected 0), and `vitest.config.ts` (a config change, which correctly ran
all 31).

Not measured: a static-only run of the same mutations, so the gain over the static graph is not quantified. The
Playwright specs have no import edge to `src/`, so the static graph alone would only have selected them through `[map]`.
This is the first run with the hook, and it needed two mapper fixes found on this app (Vite maps with bare relative
`sources`, pages served from a sub-root) plus the `vite.config.ts` `optimizeDeps.include` fix.

## Flutter app (`compass_app` from flutter/samples, `bench/bench.py compass`)

Flutter 3.50.1 / Dart 3.14.0 on Linux x86_64, BSD-3-Clause, `compass_app/app`: 25 test units (11 with `testWidgets`),
155 Dart files including committed `freezed`/`json_serializable` output (`*.freezed.dart`, `*.g.dart`), declared assets,
a `testing/` directory of fakes outside `lib/`. The unmodified suite passes (67 tests). 20 mutations, `--seed 1`,
`--test-timeout 300`. `integration_test/` is excluded from the mutated sources.

| tier | test units | caught by full suite | misses | mean selected |
|---|---|---|---|---|
| static | 25 | 10 | 0 | 12.4% |
| recorded, function-level (after the fix below) | 25 | 10 | 0 | **8.6%** |

The other 10 mutations survive the full suite (tests do not assert on them) and are not misses. Baseline recording
took 132s.

The first recorded run had **1 miss** (a mutation of `testing/fakes/repositories/fake_booking_repository.dart`, 0 of 25
selected). `flutter test --coverage` only instruments `lib/`, so a fake under `testing/` never appeared in the report
and the Dart adapter only treated unlisted files under `lib/` as "executed by every dependent". It now scans the whole
package. Regression test: `files_outside_lib_the_report_never_lists_are_opaque` in `dart.rs`.

Also fixed (found by reading, covered by unit tests, not by the bench, which only mutates Dart files): edits to
declared assets, fonts, shaders and `.arb` files were reported as unobserved and selected nothing; they now run every
test of the package. A hand check on the recorded `compass_app`: appending to `assets/destinations.json` selects
25/25; editing the committed `activity.g.dart` (a `part` file, file-level) selects 13/25.

An earlier static run in this session was discarded: a first invocation of the bench had been started twice against
the same work directory and the two runs mutated the same clone, producing spurious misses from `command_test.dart`.
The numbers above are from runs where no other bench shared the directory.
Not measured: goldens (`compass_app` has none), a second Flutter app, `build_runner` regeneration.

## New static adapters (spot checks from the workers, not part of `bench.py`)

Run from a scratch copy of `bench.py` outside the repo, static tier only. Superseded by the committed `dryinf` and
`fastroute` entries and the larger run in the section at the end of this file.

| repo | mutations | caught by full suite | misses | mean selected |
|---|---|---|---|---|
| dry-rb/dry-inflector (Ruby, RSpec) | 8 | 8 | **0** | 100% (every spec depends on every file: `spec_helper` globs `support/**`) |
| nikic/FastRoute (PHP, PHPUnit) | 12 | 9 | **0** | 67.5% |

Not benched: Python unittest/nose2/behave, JS runners, .NET, Elixir, Patrol, Maestro, Detox, Android instrumented,
Rails, Laravel, Pest, Minitest. Real-tool tests ran for node:test, Mocha, Bun, Deno, behave, nose2, patrol_cli
(argument parsing only), RSpec, Minitest, PHPUnit, xUnit and ExUnit.

## Ruby, PHP and Python unittest (static adapters, first bench)

First mutation bench of the adapters added for RSpec, PHPUnit and plain `unittest`. Run on one Linux
machine with Ruby 3.3 / RSpec 3.13, PHP 8.3 / PHPUnit 11.5 (phar) and Python 3.12. `--test-timeout 300`.
Two seeds each: seed 1 operator faults only, seed 2 with `--faults all` (delete, rename and break-config
spot checks). **Misses: 0 and unstable flips: 0 in every run.** Mutations that landed in non-product
code (`benchmark/`, `tools/`, `.zensical/`) are included in the counts; the full suite does not catch
them ("survived"), which says nothing about selection.

| Repo | Language / runner | Tier | Seed | Mutations | Caught by full suite | **Misses** | Mean tests selected |
|---|---|---|---|---|---|---|---|
| dry-rb/dry-inflector | Ruby / RSpec | static | 1 | 15 | 15 | 0 | 100% (16 of 16 units) |
| dry-rb/dry-inflector | Ruby / RSpec | static, `--faults all` | 2 | 15 (+2 structural) | 15 (+1) | 0 | 100% |
| nikic/FastRoute | PHP / PHPUnit | static | 1 | 15 | 11 | 0 | 67% (10 test classes) |
| nikic/FastRoute | PHP / PHPUnit | static, `--faults all` | 2 | 15 (+2 structural) | 14 (+2) | 0 | 69% |
| Python-Markdown/markdown | Python / `unittest discover` | static | 1 | 12 | 9 | 0 | 100% (34 test modules) |
| Python-Markdown/markdown | Python / `unittest discover` | static, `--faults all` | 2 | 12 (+3 structural) | 10 (+2) | 0 | 100% |
| Python-Markdown/markdown | Python / `unittest` + coverage.py | recorded | 1 | 12 | 9 | 0 | 28% (104 selections read a recording) |
| Python-Markdown/markdown | Python / `unittest` + coverage.py | recorded, `--faults all` | 2 | 12 (+3 structural) | 10 (+2) | 0 | 23% (82 selections read a recording) |

Reading the numbers:
- **Static savings are small on these three.** dry-inflector and Python-Markdown have a hub (the
  `Dry::Inflector` class, the `markdown` package) that every test reaches, so every change selects every
  test. That is sound and saves nothing; it is the same shape as chi/click/ufo above. FastRoute's
  library is more modular and the static tier selects about two thirds.
- **Recording is where unittest saves**: Python-Markdown drops from 100% to 23-28% selected with the
  same zero misses. Only the static baseline was benched for Ruby and PHP; their recorded tiers exist now but were not benchmarked.
- The structural spot checks: the Ruby rename of the top-level `lib/dry-inflector.rb` survived the full
  suite (nothing requires it by that name in the specs), so it says nothing about selection.

Setup notes (all in `bench/bench.py`): the Ruby run needs `GEM_HOME` with rspec on `PATH`; FastRoute
installs its runtime dependencies plus `nyholm/psr7` with composer (a full dev install pulls phpstan and
others from source), regenerates the autoloader with `--dev`, and puts a `vendor/bin/phpunit` shim onto
the phpunit phar with the composer autoloader as bootstrap; Python-Markdown needs `pyyaml` for one test
module (without it the full suite has an import error and the bench refuses to start).

Not run: **behave** (no cheap real repo: `behave-http` needs a live Flask test server and
`flaskr-bdd` pins Flask 0.9 and compares bytes to `str`, so neither has a green baseline here;
`behave/behave` itself was not attempted). The Ruby and PHP recorded tiers were not benchmarked. The Ruby/PHP
samples are one repo per language and 15-30 faults, so zero misses is encouraging, not a proof.

## New runners on real repositories (Mocha, node:test, Bun, Deno, xUnit, ExUnit; `bench/bench.py`)

`REPOS` entries: `negotiator`, `nanoid`, `elysiacors`, `oakcommons`, `guardclauses`, `nimbleoptions`. Each was run with
`python3 -u bench/bench.py <repo> [--coverage] --test-timeout 300 --workdir <dir>` and `--seed 1`; the unmodified suite
passes before any mutation. Tools: Node 22 (Mocha 11 from npm), Bun 1.4.4, Deno 2.9.6, .NET SDK 8.0.428, Elixir 1.17.3 on
Erlang/OTP 25. `BENCH_DENO_BIN`, `BENCH_DOTNET_DIR` (also `DOTNET_ROOT`) and `BENCH_EX_BIN` put the tool on `PATH`.
"Test units" is what trimtest selects from: a test file for every runner here except xUnit, where it is a test class.

| repo | runner | tier | test units | mutations | caught by full suite | misses | mean selected |
|---|---|---|---|---|---|---|---|
| jshttp/negotiator | Mocha | static | 4 | 12 | 12 | **0** | 100% |
| jshttp/negotiator | Mocha | recorded | 4 | 12 | 12 | **0** | 56.2% |
| ai/nanoid | node:test | static | 8 | 12 | 12 | **0** | 37.5% |
| ai/nanoid | node:test | recorded | 8 | 12 | 12 | **0** | 30.2% |
| elysiajs/elysia-cors | Bun | static | 8 | 24 | 17 | **0** | 100% |
| oakserver/commons | Deno | static | 11 | 24 | 12 | **0** | 8.0% |
| ardalis/GuardClauses v4.6.0 | xUnit | static | 40 | 12 | 11 | **0** | 100% |
| dashbitco/nimble_options | ExUnit | static | 3 | 24 | 8 | **0** | 100% |

The mutations the full suite does not catch survive in the product code too (tests do not assert on them) and are not
misses. 100% selected means the static graph links every test to every mutated file: negotiator's four specs all load
`index.js`, which loads every `lib/` file; elysia-cors has one source file; GuardClauses' tests share one assembly and
nimble_options' three test files all call the one `NimbleOptions` module. Recorded negotiator and nanoid read a recording
on every selection (27 and 29 selections), so neither fell back to the static graph.

Adaptations the repositories needed (all in the `REPOS` entries, none in trimtest):
- `oakserver/commons`: a current Deno fails to type-check this older code, so the setup adds `--no-check` to the
  project's own `test` task (trimtest reads the permission flags from it). Three test files fail on Deno 2.9 for reasons
  unrelated to the code under test (`cookie_map.test.ts`, `form_data.test.ts`, `server_sent_event.test.ts`) and are
  deleted, so those three source files have no test and their mutations always survive.
- `ai/nanoid`: bare `node --test` (trimtest's full run) also runs `test/demo/index.js`, a Vite page that is not a test, so
  the setup deletes it; `terser` comes from `npm install`.
- `ardalis/GuardClauses`: the newest releases target .NET 10/11, so the last net8.0 release (`v4.6.0`) is used, with
  `ignore = ["**/bin/**", "**/obj/**"]` in `trimtest.toml`.
- `elysia-cors`: `.eslintrc.js` and `build.ts` are no longer mutated (config, not product code).
- `bench.py` also learned: C# and Elixir mutators and source extensions, `*_test.ts`/`*.test.*` test-file detection (the
  old pattern only matched `.test.` at the very end of a path, so `foo.test.ts` files were mutated as sources), restoring
  mutated sources in a reused clone that an interrupted run left dirty, starting every baseline from an empty
  `.trimtest/` (a map recorded by an older binary keeps its cached extraction), and a crash when a mutant was caught
  with nothing selected.

Bugs the bench found, both fixed with regression tests written to fail first:
1. negotiator, first mutation, static: **1 miss, 0 of 4 selected**. The specs `require('..')` (the package root). The
   resolved path was empty, no edge was made, and `lib/accept.js` was reported unobserved. Now `..`, `../`, `.` resolve to
   `index.*`, or to every file under a directory that has a `package.json` and no index file (its `main` is unknown).
   Test: `requiring_the_package_root_resolves_to_its_entry_file` in `js.rs`.
2. nanoid, mutation 5 (`bin/nanoid.js`), static: **1 miss, 0 of 8 selected**. `bin.test.js` runs the script through
   `child_process`, which the import graph cannot see. The recorded tier already made such a test depend on everything;
   the static tier now does too (spec `trimtest:any`). Test: `a_test_that_starts_other_processes_depends_on_every_file`.
   After the fix that mutation selects 1 of 8 (`bin.test.js`).

The final numbers above are from the binary with both fixes (negotiator, nanoid, elysia-cors and oakserver/commons were
all rerun on it; GuardClauses and nimble_options were run before the JS fixes, which do not touch .NET or Elixir).
Earlier runs on binaries without these fixes are discarded.

Not run: Bun and Deno recorded tiers (only Mocha and node:test have one here), Bun against a larger suite (elysiajs/elysia
has 137 test files but two of them fail on this machine's networking, so it could not be used as a green baseline),
Deno against `deno_cache_dir` (needs a wasm build) and `deno_std`, xUnit on the current .NET 10 releases (only SDK 8 was
available), a second xUnit/NUnit/MSTest repo, ExUnit with Ecto or Phoenix (database needed). Each repo has 12 or 24
mutations, so the zero-miss claim is as strong as that sample: the larger suites (GuardClauses 957 tests but one
assembly; nimble_options 160 tests in three files) give selection almost no room to be wrong, and the
Elixir and .NET static adapters selected every test on every mutation.

## Xcode projects (`xcodebuild test`, bundled fixture)

`python3 bench/bench.py xcodeshop` runs `bench/fixtures/xcodeshop`: two frameworks (`Core`; `Inventory`, which uses
`Core` and has an Objective-C file), a host app (`Shop`, which uses `Inventory`) and three unit-test bundles
(`CoreTests`, `InventoryTests` with an Objective-C XCTest class, `ShopTests` hosted by the app): 5 test files, 16 test
methods, one shared scheme. macOS only, so no simulator is needed; the repo is skipped with a message when `xcodebuild`
is missing or the machine is not a Mac. `Shop.xcodeproj` is generated from `project.yml` with `xcodegen generate` and
committed. Swift mutators as for SwiftPM; the tests live under `Tests/` and are never mutated.

| Repo | Runner | Tier | Mutations | Caught by full suite | **Misses** | Mean tests selected | delete | rename | config (`project.pbxproj`) |
|---|---|---|---|---|---|---|---|---|---|
| bench/fixtures/xcodeshop | `xcodebuild test` (Xcode 27.1, macOS) | static | 12 (`--faults all`, seed 1) | 12 | 0 | 60% (1 to 5 of 5) | caught | caught | caught (full run) |
| bench/fixtures/xcodeshop | `xcodebuild test` (Xcode 27.1, macOS) | recorded + function-level | 12 (seed 1) | 12 | 0 | 30% | | | |
| bench/fixtures/xcodeshop-ios | `xcodebuild test` (Xcode 27.1, iOS 27 Simulator) | static | 12 (`--faults all`, seed 1) | 12 | 0 | 60% (1 to 5 of 5) | caught | caught | caught (full run) |
| bench/fixtures/xcodeshop-ios | `xcodebuild test` (Xcode 27.1, iOS 27 Simulator) | recorded + function-level | 12 (`--faults all`, seed 1) | 12 | 0 | 30% (1 to 2 of 5) | caught (full run) | caught (full run) | caught (full run) |

A `Core` edit reaches all three bundles (they all build or link it), an `Inventory` edit two, a `Shop` edit one; the
recorded tier then keeps only the tests that executed the edited function. Read this as a smoke test of the Xcode
adapter on a small project written for it, not as evidence on real apps: iOS simulators, UI tests and CocoaPods are not
covered. A full run took about 10 s per mutation, a selected run well under a second to a few seconds. Re-run after the
unittest and source-map fixes (the macOS rows are unaffected by them): 0 misses on every row, the iOS recorded run with
0 timeouts and 0 inconclusive (101 s of full runs, 10 s of selected runs). With recorded data, deleting or renaming a
source file runs everything; the static tier narrows a delete to the one bundle that built it.

`python3 bench/bench.py xcodeshopios` is the same project built for iOS and run on an iPhone simulator (the host app is
SwiftUI: current iOS SDKs refuse to launch a UIKit app without the scene lifecycle). It needs an installed iPhone
simulator and is skipped otherwise. Two things found by running it:

- After a failing test `xcodebuild` collects simulator diagnostics (`simctl diagnose`, allowed ten minutes), so a
  failing run that takes 6 s took 200 s or more on some runs. That looked like a hung simulator, and a first recorded-tier
  run spent 4160 s in full runs. trimtest now passes `-collect-test-diagnostics never`; the same recorded-tier run then
  needed 82 s of full runs.
- The bench counted a run that timed out as "caught by the full suite", which would hide a miss behind a stall. A repo
  with `attempt_timeout` (the iOS entry) now gets that limit per attempt, a reset of the simulators and one retry, and a
  run it still gives up on is reported as INCONCLUSIVE, neither caught nor a miss. None were inconclusive in the runs above.

## SQL / PostgreSQL (pgTAP and plain `psql` scripts, bundled fixture)

`python3 bench/bench.py sqlshop` runs `bench/fixtures/sqlshop`: four source files (schema, pricing functions, stock
functions, a view) and five test scripts, four plain `psql` scripts and one pgTAP script run by `pg_prove`. They `\ir`
what they need and assert in `DO` blocks or with pgTAP, inside transactions that roll back. It needs a reachable
PostgreSQL through the usual `PG*` variables (`psql` is probed first, and the repo is skipped with a message when it
cannot connect) and, for the pgTAP script, `pg_prove` and the `pgtap` extension. SQL mutators: `=` and `<>` swapped, `<`
and `>` flipped, `+` to `-`, `*` to `/`, `true` to `false`, `AND` to `OR`; `--` comment lines are never mutated.

| Repo | Runner | Tier | Mutations | Caught by full suite | **Misses** | Mean tests selected | delete | rename |
|---|---|---|---|---|---|---|---|---|
| bench/fixtures/sqlshop | `psql` + `pg_prove` (PostgreSQL 16.15, pgTAP 1.3.2, pg_prove 3.36) | static | 24 (`--faults all`, seed 1) | 24 | 0 | 50% (2 to 5 of 5) | caught | caught |

Read this as a harness and soundness smoke test, not as evidence on real projects: the fixture is small and written for
this adapter, and five tests leave selection little room to be wrong. To bench a real open-source SQL project, add a
`REPOS` entry with `url=`, `lang="sql"` and `pg=True`.

Found by running `pg_prove` for real: every pgTAP test starts with `create extension if not exists pgtap`, so each test
"provided" `pgtap` and every other test, which names it, depended on it, chaining all tests together (a change to one
source selected all of them: 84% on the first fixture run, 50% after). A script written as `begin; .. rollback;` now
provides nothing, since nothing it creates outlives it; temp objects are never provided; and a test that does not roll
back still provides what it creates, minus extensions. Regression tests:
`sql_rolled_back_tests_do_not_depend_on_each_other` and `sql_a_test_that_commits_its_objects_still_feeds_the_tests_that_use_them`.

## Rerun on the released 0.1.1 binary (2026-12-02)

Run after the dependency updates (tree-sitter 0.27, tree-sitter-python and -javascript 0.25, quick-xml 0.42) to check that
the parsers and the JaCoCo/JUnit report readers still select soundly. `python3 -u bench/bench.py <repo> [--coverage]
--seed 1 --mutations 6 --test-timeout 300` (4 mutations for codec, whose Maven baseline alone takes about 12 minutes). Tools:
Go, Rust stable, Python 3.12, Node 22, Maven with a JDK; one Linux machine.

| repo | runner | tier | test units | mutations | caught by full suite | misses | mean selected |
|---|---|---|---|---|---|---|---|
| go-chi/chi | Go | static | 35 | 6 | 3 | **0** | 73.8% |
| dtolnay/semver | cargo | static | 6 | 6 | 4 | **0** | 83.3% |
| pallets/click | pytest | static | 43 | 6 | 5 | **0** | 100% |
| pallets/click | pytest | recorded | 43 | 6 | 5 | **0** | 39.5% |
| unjs/ufo | Vitest | static | 13 | 6 | 6 | **0** | 94.9% |
| unjs/ufo | Vitest | recorded | 13 | 6 | 6 | **0** | 37.2% |
| unjs/pathe | Vitest | recorded | 4 | 6 | 6 | **0** | 70.8% |
| pallets/jinja | pytest | recorded | 24 | 6 | 4 | **0** | 30.6% |
| apache/commons-codec | Maven | recorded (JaCoCo) | 90 | 4 | 4 | **0** | 10.0% |

Zero misses in all nine runs. The commons-codec run read 36 recorded selections, so the quick-xml 0.42 JaCoCo path was used.
The mutations the full suite does not catch survive in the product code too and are not misses. These are small samples
(4 to 6 mutations each), a spot check of the upgraded parsers, not a replacement for the larger runs above.
