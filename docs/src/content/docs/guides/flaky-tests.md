---
title: Flaky tests
description: Retry failing tests, record flakiness, and quarantine known-flaky tests without hiding real failures.
head:
  - tag: title
    content: "Retry and quarantine flaky tests | trimtest"
---

A test that sometimes fails for no reason makes a selected run look like a regression. trimtest can retry a failing
test, remember how often it needed that, and keep known-flaky tests from failing the run. All of it is **off by
default**, and none of it ever changes **which tests are selected**: it only changes how a failure of a selected test
is judged.

Failures are tracked per test unit as the adapter defines it (usually a test file). trimtest does not read individual
test cases out of runner output.

## Retries

```bash
trimtest run --retries 2
```

```toml
[flaky]
retries = 2
```

When a run fails, each test unit of the failed command is re-run alone, up to `retries` times:

- It passes on a retry: reported as `FLAKY: <test> failed, then passed on retry k of N`. It counts as passed for the
  exit code, because you turned retries on. It is always printed and recorded.
- It fails every attempt: a real failure, exit `1`.
- A command that timed out or could not start is never retried.

A runner command has one exit status, so when several units ran in one command, all of them are re-run alone and every
one that then passes is reported flaky, even if it was not the one that failed. A retry only counts as a pass when the
adapter can also show the test really ran.

## History

Every `run` records per test unit how many times it ran, passed, failed and passed only after a retry in
`.trimtest/history.json`. A missing, corrupt or old-version file is an empty history, never an error. The file is
bounded: tests whose file is gone are dropped, and the least recently run beyond 5000 are pruned. It is not read to
choose which tests run. It orders them: the selected tests run with recent and frequent failures first (see
[how it works](/concepts/how-it-works/#order-within-a-selection)). It never adds or drops a test.

## Quarantine

```toml
[flaky]
quarantine = ["e2e/checkout.spec.ts", "legacy/**"]
quarantine_after = 3
```

A quarantined test is **still selected and still runs**. If it fails, trimtest prints `QUARANTINED FAILURE: <test>`,
counts it in the summary line, and does not fail the run. Quarantined tests run in commands of their own so their
failures cannot be blamed on, or hide, other tests. In a full run (`--full`, or when a runner can only run the whole
suite) the failing unit is unknown unless `--retries` is on, so a failure there is treated as real.

Only a plain non-zero exit is quarantined; a timeout or a runner that cannot start still fails the run. A bad glob is
a config error (exit `2`).

`quarantine_after = N` prints `consider quarantining <test>` once a test has passed only after a retry `N` times. It
never edits your config.

`trimtest verify` ignores `[flaky]` entirely, so a retry or quarantine can never turn a missed mutation into a pass.

See [exit codes](/reference/exit-codes/) and the [`[flaky]` config keys](/reference/config/).
