---
title: Timeouts
description: Kill a hung test runner and everything it started with --timeout and --total-timeout.
---

A hung runner can stall CI for hours, and some runners start children in their own session (`swift test` starts
`xctest` that way). trimtest kills the runner **and every descendant**, not just the process it started.

## Per command

```bash
trimtest run --timeout 600
```

```toml
# trimtest.toml
timeout = 600
```

A runner command that runs longer than 600 seconds is killed with everything it started. Its tests count as
failed, are remembered, and run first next time. The flag overrides the config key; `0` or unset means no limit.

## Whole run

```bash
trimtest run --total-timeout 1800
```

```toml
total_timeout = 1800
```

After 1800 seconds in total the command in flight is killed and the remaining commands are **not started**; their
tests count as failed too. Each command gets whichever limit is smaller: the per-command `timeout` or what is left of
the whole-run budget. The flag overrides the config key; `0` or unset means no limit.

## Exit code

A timeout is a test failure, so the run exits `1` and prints which command was killed.

## `record`

`trimtest record --timeout <secs>` (or `timeout` in `trimtest.toml`) applies the same limit to every command that
`record` runs, including the per-test measurements of `--coverage`. A measurement that times out is killed with
everything it started and is not recorded: that test keeps using the static graph (which selects at least as much),
and `record` carries on.

## Time budget (opt-in, unsound)

```bash
trimtest run --budget 10m
```

`--budget` runs the selected tests best-ranked first (failed last run, then changed or new, then affected) and stops
once the recorded time of the tests that would run exceeds the budget. Every test after that point is **dropped and
not run**. Durations come from `trimtest record --coverage`. A selected test without one is costed at the average of
the others, and the run says so.

This mode is **not sound**. A dropped test that would have failed is never seen, so a clean run does not mean the
change is clean. The default `trimtest run` never drops a traced test. Budget mode is only used when you pass the
flag: config keys never enable it.

- The run prints `NOT SOUND: N traced test(s) dropped to fit the budget of 10m` and the dropped names before the
  runner starts.
- Failed-last-run tests are never dropped, even over budget.
- A run that drops tests never exits `0`. It exits `1` if a test that ran failed, and `3` (uncertain) otherwise.
- Under CI (`CI=true`) `--budget` is refused with exit `2` unless you also pass `--budget-ack`.
- It needs recorded durations: with none, `--budget` is an error (exit `2`) and nothing runs.
