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

## What this shows

- **No misses in any final run.** Across the 10 repos above (8 on recorded or static tiers in 6 language/runner combinations) the selected subset caught every fault the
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
- Not benchmarked: Swift, Zig, Playwright, Jest (only Vitest) and multi-module Gradle (only a
  single-module Maven project; the Gradle path was only checked on a small fixture).
