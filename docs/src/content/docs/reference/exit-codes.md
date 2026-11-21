---
title: Exit codes
description: What each trimtest exit code means and what a script or agent should do with it.
---

| Code | Meaning | What to do |
|---|---|---|
| 0 | everything selected ran and passed, or nothing was selected | proceed |
| 1 | a test failed (for `select --exit-code`: something was selected) | fix the failing tests |
| 2 | trimtest itself failed: bad config, no project found, git error | read the message; run `trimtest check` |
| 3 | selection is uncertain: a selected test cannot be run by the runner | run the full suite: `trimtest run --full` |

A runner command killed by [`--timeout`](/guides/timeouts/) counts as a test failure, so it exits `1`.

## `select --exit-code`

`trimtest select --exit-code` exits `1` when something is selected and `0` when nothing is. It does not run
tests, so use it to gate a step:

```bash
if ! trimtest select --base origin/main --exit-code >/dev/null; then
  echo "tests are affected"
fi
```
