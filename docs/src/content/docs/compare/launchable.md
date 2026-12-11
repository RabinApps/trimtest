---
title: trimtest and Launchable
description: "Launchable Predictive Test Selection runs a model-chosen subset of tests. How it compares with trimtest's change-based selection, and where each can miss a failure."
head:
  - tag: title
    content: "Launchable alternative: trimtest test selection"
---

Launchable, now named CloudBees Smart Tests, has a Predictive Test Selection feature. It uses a machine-learning model,
trained on test execution history and change characteristics, to choose a subset of tests for each build. trimtest chooses tests from the code a change
touches, using no model and no size target. Checked on 2026-12-11 against
[Launchable's documentation](https://help.launchableinc.com/features/predictive-test-selection/how-launchable-selects-tests/).

| | trimtest | [Launchable Predictive Test Selection](https://help.launchableinc.com/features/predictive-test-selection/how-launchable-selects-tests/) |
|---|---|---|
| Selects from | the import graph, plus optional coverage recordings | a model trained on test results, change metadata and file and test name similarity |
| Chooses by | which tests can reach the change | a target size for the subset, as a share of the estimated full-suite duration |
| Tests outside the subset | not selected only when no changed file can reach them | the list is cut into the subset and a remainder; the docs do not say whether the remainder runs in a later build |
| Where it runs | a local command line tool, open source | a service; the pages checked do not say where it is hosted |

## The trade-off in trimtest's terms

A subset sized by a target can leave out a test that would have failed. Because the subset is a prediction, a miss is
possible. trimtest works from what a change can reach. A change to a lockfile, a build config or a CI file runs the
full suite. A changed file that nothing is known to depend on is reported, and runs the full suite only with
`--strict` or `on_unobserved = "full"`. The cost is that trimtest may run more
tests than a budget would allow.

trimtest also has `trimtest run --budget`. It is opt-in, and it drops tests to fit a time budget, so it can miss
failures. It is off by default. Do not turn it on where you need the full guarantee.

## When Launchable is the better choice

- You already send your results to Launchable, and you want a model to rank tests for a fixed time per build.
- Your suite is large, you accept a subset per build, and you keep a scheduled full run.

## When trimtest is the better choice

- You want to know why each test was selected: `trimtest explain` gives the reason.
- You want selection that runs locally, with no service to connect and no history to collect first.
- You want a switch that runs every test when a change cannot be traced: `--strict`, or `on_unobserved = "full"` in `trimtest.toml`.

## Try it next to what you have

```bash
trimtest select --base main   # lists tests and reasons; runs nothing
```

See the [limits](/trust/limits/) for what trimtest cannot trace, and [What is test impact analysis?](/compare/test-impact-analysis/)
for the two kinds of evidence.
