---
title: Soundness and the bench
description: How trimtest measures whether selection ever misses a failure, and the zero-miss results on real open-source projects.
---

A selection tool is only useful if it never hides a failure the full suite would catch. The bench
(`bench/bench.py`) checks that on real projects.

## Method

For each repository it records a baseline, then injects **one small fault at a time** into a non-test source file
(operator swaps such as `==`/`!=`, `+`/`-`, `true`/`false`, `&&`/`||`) and compares `trimtest run --full` with
`trimtest run` (the selected subset). It also injects structural faults: a deleted file, a renamed file, a broken
config and a changed build directory.

- A **miss** is a fault the full suite catches and the subset does not.
- Faults the full suite does not catch say nothing about selection and are reported as *survived*.
- A miss is re-run once; a result that flips is reported as `UNSTABLE`, not a miss.
- The harness requires the full suite to pass on the unmodified tree before injecting anything.

You can run the same check on your own change, without Python, with [`trimtest verify`](/guides/verify/): it mutates
the changed lines and reports `CAUGHT`, `SURVIVED` or `MISS` for each.

Run the bench yourself:

```bash
python3 bench/bench.py <chi|semver|click|ufo|logrus|collection|pathe|aho|codec|jinja|compass> [--coverage] [--mutations N] [--seed S]
```

## Results

The runs below were made on 2026-12-11 with `bench/bench.py <repo> --mutations 12 --seed 1` (with `--coverage` for the
recorded tier), except go-chi and the extstate fixture, which ran 8 mutations. **Every completed run had zero misses.**
The runs were made before the exit-code change for an untraced change (exit `3` on a passing run). That change does not
alter which tests run, so these verdicts stand; a re-run of go-chi and extstate after it also had zero misses. The sample in each run is small, as the Caveats explain.
Older runs, and the repositories not repeated here (commons-codec, kcd-scripts, aho-corasick, the Xcode and Flutter
fixtures), are in [`bench/RESULTS.md`](https://github.com/RabinApps/trimtest/blob/main/bench/RESULTS.md) and are not
re-checked against this branch.

| Repo | Language / runner | Tier | Faults caught by the full suite | Misses | Mean tests selected |
|---|---|---|---|---|---|
| go-chi/chi | Go | static | 5 | 0 | 77% |
| pallets/click | Python / pytest | static | 7 | 0 | 100% |
| pallets/click | Python / pytest | recorded | 7 | 0 | 39% |
| sirupsen/logrus | Go | static | 7 | 0 | 80% |
| unjs/pathe | TS / Vitest | static | 12 | 0 | 79% |
| unjs/pathe | TS / Vitest | recorded | 12 | 0 | 71% |
| dart-lang/core (collection) | Dart | static | 6 | 0 | 56% |
| pallets/jinja | Python / pytest | static | 7 | 0 | 92% |
| pallets/jinja | Python / pytest | recorded | 7 | 0 | 43% |
| dtolnay/semver | Rust (cargo) | static | 9 | 0 | 86% |
| unjs/ufo | TS / Vitest | recorded | 12 | 0 | 40% |

ufo's static run did not complete: its `npm install` failed on a registry 404 for `eslint-scope@9.1.3`, and the cause is
not yet known. The fixture `extstate` (two tests, shared state) ran 8 faults with 0 misses, but it is too small to show
the shared-state case it models.

Recording is where the savings come from: click falls from 100% to 39% selected and jinja from 92% to 43%, with no misses
in either run.

## Caveats

- **The samples are small.** A run caught 5 to 12 faults. Zero misses in 12 faults leaves a 95% Wilson interval of 0 to
  24% for the miss rate; zero in 5 leaves 0 to 43%. `bench.py` prints the interval for each run.
- **Faults are not independent.** Several mutations hit the same source line, so the number of distinct faults is lower
  than the number of runs. To support a claim of a 5% miss rate, roughly 60 independent faults would be needed; for 1%,
  roughly 300, across several repositories and both tiers.
- Simple operator mutations under-represent faults that only show in rarely run paths.
- **The default does not run the full suite for an untraced change.** With the default `on_unobserved = "warn"`, a changed
  file that no test is known to reach runs only the selected tests. A passing run then exits `3`, so a CI job does not
  go green on it, but a test that reads that file through a computed path can still be left out. `--strict`, or
  `on_unobserved = "full"`, runs the whole suite in that case. The bench does not cover this case.

- Single machine; selection percentages vary by seed.
- The full write-up, including every fix the bench led to, is in
  [`bench/RESULTS.md`](https://github.com/RabinApps/trimtest/blob/main/bench/RESULTS.md).

