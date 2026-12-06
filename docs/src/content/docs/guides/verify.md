---
title: Verify a selection
description: Mutate your changed code and check that the tests trimtest selected catch it, with trimtest verify.
---

`trimtest verify` turns "trust the selection" into evidence on your own change. It injects small faults into the
code you changed and checks that the tests trimtest selected fail on them, the same method the
[bench](/trust/soundness/) uses on open-source projects.

```bash
trimtest verify                       # the working tree against the recorded map
trimtest verify --base origin/main    # a branch against a git ref
trimtest verify --mutations 20 --seed 7 --timeout 300
trimtest verify --json
```

## What it does

1. Computes the selection exactly as [`select`](/reference/cli/) does, and takes the changed source files.
2. Picks mutations **only on changed lines** of those files (comments, docstrings, string literals, imports and
   test files are skipped). The operators are the bench's: `==`/`!=`, `<`/`>=`, `>`/`<=`, `+`/`-`, `true`/`false`,
   `&&`/`||`, `and`/`or` and `return 0`/`return 1`, per language.
3. Checks that the selected tests pass on the unmodified tree. If they already fail, it stops with exit code 2:
   a red baseline would make every mutation look caught.
4. For each mutation, one at a time: writes it, recomputes the selection on the mutated tree, and runs it.
   The failed-test record is cleared first, so "failed first" ordering cannot mask a miss.
5. Puts the file back.

## Verdicts

| Verdict | Meaning |
|---|---|
| `CAUGHT` | A selected test failed on the mutation. |
| `SURVIVED` | The selected tests passed, and the full suite showed no new failure compared with the unmodified tree. The mutation says something about your suite, nothing about selection. |
| `MISS` | The selected tests passed but the full suite fails. trimtest would have let this fault through. |
| `UNSTABLE` | The selected tests passed once and failed on a re-run (a flaky test or a cache), so it is not counted as a miss. |
| `INCONCLUSIVE` | A runner timed out (`--timeout`, default 600 s, `0` for no limit) or the mutation could not be judged because a project already fails on the unmodified tree: it cannot show what the mutation did to it, and it may depend on the mutated file. The note names the project. |

The full suite is only run when the selected tests pass, and it is the oracle: a `MISS` is a fault the full suite
catches and the selection does not.

## Exit codes

`0` no misses; `4` at least one `MISS`; `3` no miss, but some mutation was `UNSTABLE` or `INCONCLUSIVE`; `2` trimtest
itself failed, including a red baseline. See [exit codes](/reference/exit-codes/).

A `MISS` is a bug in trimtest or a gap in what it can trace (a test reached by a path the import graph cannot see,
a test directory in `ignore`). Please [report it](/project/support/) with the `--json` output.

## Safety

The tree is never left modified. trimtest keeps the original bytes of each file in memory and writes them back after
every mutation, on error, on panic, and on Ctrl-C or `SIGTERM` (Unix), so uncommitted edits survive. It does not
use `git checkout`. Your `.trimtest/lastfailed.json` is put back too. If a restore ever fails, the error names the
file. Avoid editing the changed files in an editor while `verify` runs.

`verify` runs your tests many times: each mutation runs the selection and, if it passes, the full suite. Use
`--mutations` to bound the cost, and a seed to repeat a run.

## JSON

`--json` prints `baseline`, `changed`, a `mutations` list (`file`, `line`, `before`, `after`, `verdict`, `selected`,
`total_tests`) and a `summary` with a count per verdict.
