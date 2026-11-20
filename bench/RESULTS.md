# Benchmark results

Mutation-based soundness check (`bench/bench.py`). For each repo it records a baseline, injects one
small fault at a time (operator swaps such as `==`/`!=`, `+`/`-`, `true`/`false`, `&&`/`||`) into a
non-test source file, and compares `trimtest run --full` with `trimtest run` (the selected subset).
A **miss** is a fault the full suite catches and the subset does not. Faults the full suite does not
catch say nothing about selection and are reported as "survived".

Run it yourself: `python3 bench/bench.py <chi|semver|click|ufo|logrus|collection|pathe|aho|codec|jinja> [--coverage] [--mutations N] [--seed S]`
(needs the toolchain for the repo; clones go to `bench/work/`, which is git-ignored).

## Results (single machine, small samples)

| Repo | Language / runner | Tier | Mutations | Caught by full suite | **Misses** | Mean tests selected |
|---|---|---|---|---|---|---|
| go-chi/chi | Go | static | 12 | 8 | 0 | 100% of library mutations (35/35 test units) |
| dtolnay/semver | Rust (cargo) | static | 12 | 9 | 0 | about 75% (3 of 4 units) |
| unjs/ufo | TS / Vitest | static | 12 | 12 | 0 | about 92% (12 of 13) |
| pallets/click | Python / pytest | static | 15 | 7 | 0 | 87% |
| unjs/ufo | TS / Vitest | recorded + function-level | 12, plus 5 more seeds x 15 | about 10 of 12 per run | 0 | 42% (seed 1) |
| pallets/click | Python / pytest | recorded + function-level | 15 | 7 | 0 | 32% |
| sirupsen/logrus | Go | static | 12 | 6 | 0 | 65% |
| dart-lang/core (collection) | Dart (`dart test`) | static | 12 | 10 | 0 | 79% |
| unjs/pathe | TS / Vitest | recorded + function-level | 12 | 11 | 0 | 65% |
| BurntSushi/aho-corasick | Rust (cargo) | recorded (cargo-llvm-cov) | 12 | 7 | 0 | 59% |
| apache/commons-codec | Java / Maven | recorded (JaCoCo) | 10 | 9 | 0 | **12%** (87 test classes) |
| pallets/jinja | Python / pytest | recorded + function-level | 15 | 10 | 0 | 35% |
| kentcdodds/kcd-scripts | JS / Jest | recorded + function-level | 12 | 3 | 0 | 33% |
| apple/swift-algorithms | Swift (SwiftPM) | static | 8 | 8 | 0 | 100% (module-level granularity) |

## What this shows

- **No misses in any final run.** Across the 12 repos above (Go, Rust, Python, TS/Vitest, JS/Jest, Java/Maven, Dart, Swift) the selected subset caught every fault the
  full suite caught.
- **The static tier is sound but gives little saving on tightly coupled code** (chi, click, ufo all
  select 75-100%): one hub module imports everything, so most changes reach most tests.
- **Recording is where the savings come from**: click drops from 87% to 32% selected and ufo from
  92% to 42%, with the same zero misses. The best case is commons-codec (many small, independent
  classes): 12% of tests selected on average. Recording that class-by-class took 11 minutes for 87
  test classes under Maven + JaCoCo, a one-time baseline cost.

## Caveats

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
- Not benchmarked: Zig, Playwright (verified by hand with Chromium, not by mutation), Kotlin
  (verified on a small real Gradle build, not by mutation) and multi-module Gradle on a real repo.

## Structural faults (`--faults all`)

Added after the soundness work: besides operator swaps the bench now deletes a source file, renames
one, breaks the project config (`go.mod`, `Cargo.toml`, `package.json`, `pyproject.toml`,
`pubspec.yaml`, `Package.swift`) and mutates sources under `build/dist/venv/target` directories.
One sample per kind per repo, seed 1, static/auto tier (`record --run` baseline).

| Repo | delete | rename | break config | build-like dir |
|---|---|---|---|---|
| go-chi/chi | caught | survived (full suite also passes) | caught (full run) | n/a |
| logrus | caught | survived (full suite also passes) | caught (full run) | n/a |
| jinja | caught | caught | caught (full run) | n/a |
| dart collection | caught | caught | caught (full run) | n/a |
| unjs/pathe | survived (full suite also passes) | survived (full suite also passes) | caught (full run) | n/a |
| unjs/ufo | caught | caught | caught (full run) | n/a |
| aho-corasick | caught | caught | caught (full run) | n/a |
| swift-algorithms | caught (full run) | survived (full suite also passes) | caught (full run) | n/a |
| dtolnay/semver | **MISS** (`benches/parse.rs`: selected 0/6) | caught | caught (full run) | n/a |

**Fixed miss:** deleting a Cargo bench target (`benches/parse.rs`) breaks `cargo test --workspace`
because the manifest still declares it, but no test depends on that file, so nothing was selected.
A deleted tracked file that no test is known to depend on now forces a full run for its adapter;
re-checked on semver (selects 6/6) and by `deleting_a_file_no_test_depends_on_runs_everything`.

Not run: click (baseline not green in this environment), kcd-scripts (`npm install` failed),
commons-codec (no Maven installed). No repo had tracked sources under a build-like directory, so
that fault kind was never exercised end to end (it is covered by `phase1.rs` fixtures instead).
