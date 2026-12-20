---
title: Exit codes
description: What each trimtest exit code means and what a script or agent should do with it.
---

| Code | Meaning | What to do |
|---|---|---|
| 0 | everything selected ran and passed, or nothing was selected | proceed |
| 1 | a test failed (for `select --exit-code`: something was selected) | fix the failing tests |
| 2 | trimtest itself failed: bad config, no project found, git error | read the message; run `trimtest check` |
| 3 | selection is uncertain: a selected test cannot be run by the runner (for `select --exit-code`, and for a passing `run`: also a changed file no test is known to reach; under `--project`, a file a non-selected project reaches or owns does not count) | run the full suite: `trimtest run --full` |
| 4 | `trimtest verify` only: a mutation was caught by the full suite but not by the selected tests (a MISS) | report it; see [verify](/guides/verify/) |

`verify` exits `3` when no mutation was a miss but some were unstable or inconclusive (timed out), and `2` when the
selected tests already fail on the unmodified tree.

`trimtest cache` uses `0` (including when `restore` keeps an existing local map) and `2` for every failure: nothing
cached, an entry that failed validation, a dirty tree on `save`, an unreachable location. A failed `restore` never
modifies `.trimtest/`. See [shared baseline cache](/guides/shared-baseline-cache/).

Precedence: `1` outranks `3`. A run where a test failed exits `1` even if another selected test could not run, and
`select --exit-code` exits `1` whenever something is selected.

With [`[flaky]`](/guides/flaky-tests/) configured, a test that fails and then passes on a retry, and a failure of a
quarantined test, do not make a run exit `1`; both are always printed and counted in a summary line. Without that
configuration nothing changes. `verify` never applies either.

A runner command killed by [`--timeout`](/guides/timeouts/) counts as a test failure, so it exits `1`.

## `select --exit-code`

`trimtest select --exit-code` does not run tests, so use it to gate a step. It exits:

- `1` when something is selected (even if the selection is also uncertain);
- `3` when nothing is selected but the selection is uncertain: a selected test cannot be run, or a changed file is
  not known to affect any test (see [`on_unobserved`](/reference/config/));
- `0` when nothing is selected and nothing is in doubt.

```bash
trimtest select --base origin/main --exit-code >/dev/null
case $? in
  0) echo "no tests affected" ;;
  1) echo "tests are affected" ;;
  3) echo "cannot tell: run everything" ;;
  *) echo "trimtest failed" ;;
esac
```

`select --json` always carries `uncertain` (a boolean) and `uncertain_reasons` (a list of strings), whatever the
exit code. In text and `--paths` output the reasons go to stderr as `trimtest: uncertain: ...`.
