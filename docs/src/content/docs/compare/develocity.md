---
title: trimtest and Develocity Predictive Test Selection
description: "Develocity Predictive Test Selection runs a model-chosen subset of tests with Conservative, Standard and Fast profiles. How it compares with trimtest, and where each can miss a failure."
head:
  - tag: title
    content: "Develocity test selection alternative: trimtest"
---

Develocity Predictive Test Selection (PTS) uses a machine-learning model to choose the tests most relevant to a change,
so a build can run a subset first and the rest later. trimtest chooses tests from the code a change touches. Checked
on 2026-12-11 against the [Develocity PTS manual](https://docs.develocity.ai/2026.2/using-develocity/predictive-test-selection/).

| | trimtest | [Develocity PTS](https://docs.develocity.ai/2026.2/using-develocity/predictive-test-selection/) |
|---|---|---|
| Selects from | the import graph, plus optional coverage recordings | a model trained on Build Scan data and on test executions across many projects |
| Chooses by | which tests can reach the change | a profile: Conservative, Standard (default) or Fast |
| Build tools | any language trimtest supports | the docs describe the guide as covering Gradle and Maven |
| Licensing | open source, local | an extension, enabled through Develocity support; the docs give no pricing |

## The trade-off in trimtest's terms

Develocity's own docs state the risk directly: with the Fast profile, "confidence in catching all failures is lower
than Standard." Conservative selects more tests and saves less time. So a profile is a choice of how many failures
the model might miss against how much time it saves. Develocity's Simulator replays your history to estimate those
figures for your own build data.

trimtest does not use a profile. For a change it can trace, it runs the tests that reach it. For a change it cannot
trace, such as a lockfile, a build file or a CI configuration, it runs more tests, never fewer. Its `trimtest run --budget`
mode can drop tests to fit a time budget, so it can miss failures. It is opt-in and off by default.

## When Develocity PTS is the better choice

- You already use Develocity and Build Scans, and you want a model to rank tests from that history.
- You build with Gradle or Maven, and you accept a model-chosen subset with a scheduled full run.

## When trimtest is the better choice

- You want the reason for each selected test: `trimtest explain` prints it.
- You want a local, open source tool with no Build Scan service to connect.
- You want a change trimtest cannot trace to make it run more tests, with no profile to tune.

## Try it next to what you have

```bash
trimtest select --base main   # lists tests and reasons; runs nothing
```

See the [limits](/trust/limits/) for what trimtest cannot trace, and [What is test impact analysis?](/compare/test-impact-analysis/)
for the two kinds of evidence.
