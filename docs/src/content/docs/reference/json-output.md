---
title: JSON and machine-readable output
description: The shape of trimtest select --json, --paths and --format github, for scripts and AI agents.
---

## `select --json`

```bash
trimtest select --json
```

```json
{
  "baseline": "map e6161e595f",
  "changed": ["tests/test_a.py", "util.py"],
  "unobserved": [],
  "adapters": [
    {
      "adapter": "pytest",
      "full": null,
      "total_tests": 1,
      "selected": [
        {
          "test": "tests/test_a.py",
          "reason": "test changed",
          "rank": 1,
          "reasons": ["test changed", "util.py -> tests/test_a.py"],
          "tier": "static"
        }
      ]
    }
  ]
}
```

| Field | Meaning |
|---|---|
| `baseline` | what the change was measured against: `map <id>` for a recorded baseline, or the git ref with `--base` |
| `changed` | files that changed since the baseline |
| `unobserved` | changed files no test is known to reach, and those in `partly_reached` |
| `partly_reached` | the `unobserved` files that some test reaches while an end-to-end test that was not selected may use them too; left out when empty |
| `adapters[].adapter` | the runner adapter, such as `pytest`, `vitest`, `cargo`, `maven` |
| `adapters[].full` | `null`, or the reason the whole project was selected |
| `adapters[].total_tests` | how many tests the project tracks |
| `adapters[].selected[].test` | the test file |
| `adapters[].selected[].reason` | the primary reason |
| `adapters[].selected[].reasons` | every reason; `trimtest explain` prints these |
| `adapters[].selected[].rank` | run order; lower runs first (`failed last run` is 0) |
| `adapters[].selected[].tier` | `static`, `recorded`, `rule` or `full` |
| `adapters[].selected[].files` | changed files that pulled the test in (omitted when empty) |
| `adapters[].selected[].units` | for a function-level pick, the keys of the changed units (functions, classes, statements) behind it (omitted when empty) |

Fields may be added in later versions; do not rely on their absence.

## `select --paths`

One selected test path per line, for scripting:

```bash
trimtest select --paths | xargs -n1 echo
```

## `select --format github`

Appends these to `$GITHUB_OUTPUT` (and prints them when it is unset):

```text
any=true
count=1
matrix={"include":[{"adapter":"pytest","command":"python3 -m pytest tests/test_a.py","cwd":"."}]}
```

`any` is `true` when something would run, `count` is the number of tests (the whole project's count for a full
run), and `matrix` has one entry per runner command. Projects with no tests are left out.

## `run --junit`

Writes a JUnit XML report of the run, for CI dashboards and test-report actions:

```bash
trimtest run --junit trimtest-junit.xml
```

- One `testsuite` per adapter (named as in the output, such as `pytest` or `node-test@web`), and one `testcase` per
  selected test, named by its test id (for example `tests/test_a.py::test_add`).
- A test that passed has no children. A test whose batch command failed has a `failure` whose message is the exit
  status and the command, and whose text is the last 40 lines of that command's output.
- A test that could not be run (timed out, could not start, or out of the whole-run limit) is an `error`.
- A test that failed and then passed on a retry (`--retries`) counts as passed, with a `system-out` note saying so.
- A test that failed under `[flaky] quarantine` is a `failure` whose message says it does not fail the run.
- A selected test the adapter cannot run, and a `--dry-run`, are `skipped`.

The root `testsuites` element carries the totals (`tests`, `failures`, `errors`, `skipped`) and the time.

A runner command runs a whole batch of tests at once and has one exit status, so when a batch fails every test in it
is reported as failed with that same message. Tests that were re-run alone (`--retries`) get their own status.

The report is written even when tests fail (the exit code is still `1`). `select` does not write one, since it runs
nothing.

## `explain`

```bash
trimtest explain tests/test_a.py            # from the last select/run
trimtest explain tests/test_a.py --base main  # recompute against a git ref instead
trimtest explain tests/test_a.py --json
```

```text
tests/test_a.py was SELECTED by pytest (recorded evidence):
  baseline: map 1f2e3d4c5b · 1 changed file(s): pkg/util.py [last select/run]
  changed file: pkg/util.py
  changed unit: f
  - executes pkg/util.py::f (function-level)  [recorded coverage edge]
```

For a function-level pick the reason names the changed unit and the changed file. A static pick shows the import
chain (`util.py -> core.py -> tests/test_a.py`).

For a test that was **not** selected, `explain` recomputes the question and says what it can establish: that the
file is not a test trimtest recognises (`cannot tell`), that a valid recording executed none of the changed files
(or executed a changed file but not the changed units), that no changed file is reachable through imports, and,
when the recording is what excluded the test, that `--tier static` **would** select it. It never calls a test safe
to skip without such a reason; changed files that no test is known to reach are listed as caveats.

Pass a source file instead of a test to see which tests it reaches.

`explain` reads `.trimtest/last-selection.json`, which is the `select --json` object plus `baseline_id` (the map
commit or merge-base the run was measured against), `base_ref` (the `--base` given, or `null`) and `tier`
(`auto` or `static`).

### `explain --json`

```json
{
  "test": "tests/test_a.py",
  "selected": true,
  "source": "last select/run",
  "adapter": "pytest",
  "tier": "recorded",
  "reasons": ["executes pkg/util.py::f (function-level)"],
  "edges": [{ "reason": "executes pkg/util.py::f (function-level)", "kind": "recorded_coverage" }],
  "changed_files": ["pkg/util.py"],
  "changed_units": ["f"],
  "baseline": "map 1f2e3d4c5b",
  "baseline_id": "1f2e3d4c5b...",
  "changed": ["pkg/util.py"],
  "unobserved": []
}
```

`edges[].kind` is `recorded_coverage`, `static_import_chain`, `depends_on_all` or `rule`. A `depends_on_all` edge has a
hop no import backs, because a file depends on every project file; the top-level `depends_on_all` array then says why,
with the imports that lead to the cause. When the test was not selected,
`selected` is `false` and the object has a `verdict` instead of `reasons`:

| `verdict` field | Meaning |
|---|---|
| `status` | `not_selected`, `unknown` (not a test trimtest recognises: cannot tell), `selected_now` (recomputing now selects it) or `cannot_tell` |
| `has_recording` | whether a valid recording exists for the test (`null` when not established) |
| `would_select_static` | whether `--tier static` would select it (`null` when not established) |
| `detail` | the reasons, as sentences |
| `caveats` | things that keep the answer from being certain, such as unobserved changed files |

Naming a changed source file instead gives `changed_file: true` and `pulled_in`, a list of `{test, reason}`.
