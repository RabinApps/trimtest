---
title: Benchmarks
description: Published soundness and selection numbers from the mutation-based bench harness.
---

trimtest publishes its soundness numbers instead of asserting them. The bench harness in `bench/bench.py` records a
baseline, injects small faults into non-test source files, and compares `trimtest run --full` with `trimtest run`
(the selected subset). A **miss** is a fault the full suite catches and the subset does not. Faults the full suite
does not catch say nothing about selection and are reported as "survived".

Run it yourself:

```sh
python3 bench/bench.py <repo> [--coverage] [--mutations N] [--seed S]
```

The clones go to `bench/work/` (git-ignored). Every completed run in `bench/RESULTS.md` had zero misses.

## Latest published runs (2026-12-11)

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

Notes:

- `unjs/ufo` static did not run: `npm install` returned a registry 404 for `eslint-scope@9.1.3`. The recorded run
  passed the same install, so the cause is unexplained.
- Fixture `extstate` (two tests, shared state): 8 faults, 0 misses, mean selected 100%. Too small to test the
  shared-state case it models.
- Sample size: runs catch 5–12 faults, and mutations repeat source lines, so the distinct-fault count is lower. A
  miss-rate claim of 5% needs about 60 independent faults; 1% needs about 300.

## Evidence fixtures

Eight small bundled projects exercise edges the architecture review found untested, run with
`python3 bench/bench.py <key> [--coverage] --faults operator,delete,rename,config`. Each lists named edits
(`edits=` in `bench/bench.py`): one mutation per edge. Two things are not covered: the Flutter variant (no
`flutter` on this machine) and a Kotlin Android module (no Android SDK).

## What the numbers do not prove

- Zero misses on 5–12 faults is not a 0% miss rate; see the Wilson intervals.
- The bench mutates non-test source files only; it does not exercise runtime file reads, reflection, or
  data files. Those remain in [limits](/trust/limits/).
- A green subset is not a green suite: keep the scheduled full run.