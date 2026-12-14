---
title: Why tests matter
description: Why automated tests matter, the main types of tests and what each one costs, and where trimtest fits when a suite gets too slow to run on every change.
head:
  - tag: title
    content: "Why tests matter, the types of tests, and why trimtest"
---

Automated tests are code that checks other code. You run them after every change, and a failure tells you that
something you relied on stopped working, before a user finds out.

## Why tests matter

- **They catch regressions.** A change in one place breaks behaviour somewhere else. A test that covered that
  behaviour fails the same day, while the change is still fresh in your head.
- **They make refactoring safe.** You can restructure code, upgrade a dependency or port a module when a suite will
  tell you if behaviour changed. Without one, people stop touching code they do not trust.
- **They document behaviour.** A test shows what a function is meant to return for a given input, and unlike a
  comment it fails when it goes out of date.
- **They let you ship often.** Small, frequent releases are only low-risk when each one is checked automatically.
- **They shorten debugging.** A failing test points at a small area. A bug report from production does not.

## Types of tests

Tests differ in how much of the system they run at once. Wider tests prove more, and cost more to run and to keep
working.

| Type | What it checks | Speed | Typical tools |
|---|---|---|---|
| Unit | One function or class, with its collaborators faked | milliseconds | pytest, Jest, `cargo test`, JUnit |
| Integration | Several parts together: code with a database, a queue or another service | seconds | pytest, Testcontainers, pgTAP |
| End-to-end (UI) | A whole user journey through the real interface | seconds to minutes | Playwright, Cypress, Patrol |
| Contract / API | That a service keeps the request and response shape its callers expect | seconds | Pact, schema checks |
| Snapshot | That output (markup, a rendered view, a serialised value) did not change unexpectedly | milliseconds | Jest, insta |
| Property-based | That a rule holds for many generated inputs, not a few chosen ones | seconds | Hypothesis, proptest |
| Smoke | That a build starts and its most important paths work | seconds | a script, a short end-to-end test |
| Performance / load | That speed and resource use stay within a budget | minutes | k6, JMH, benchmarks |

Teams usually describe the mix as a **test pyramid**: many fast unit tests at the base, fewer integration tests in
the middle, and a small number of end-to-end tests at the top. The shape keeps feedback fast, because the slow tests
are the few you cannot avoid.

## The problem: suites outgrow the change

A healthy project keeps adding tests, so the suite only grows. A pull request that touches three files still runs
every test, and the wait grows with the project. The usual outcomes are all bad:

- developers stop running the suite locally and wait for CI;
- CI queues up, and people merge without waiting or rerun until it goes green;
- tests get skipped or deleted to claw back time, and the safety they gave goes with them.

Most of that time is wasted. A change to a pricing module cannot break a test of the login page, yet both run.

## Where trimtest helps

trimtest reads your code, builds a dependency graph from every test to the files it uses, and runs only the tests a
change can reach. A pull request that edits three files runs the tests that depend on them.

- **Faster feedback.** The answer to "did I break something?" arrives in the time it takes to run the affected tests,
  not the whole suite.
- **Less CI spend.** Fewer tests means fewer minutes on shared runners, and it makes [sharding](/guides/sharding/)
  go further when you still need it.
- **It keeps your runner.** trimtest hands the selected tests to pytest, Jest, `cargo test`, Gradle and the other
  [native runners](/reference/support-matrix/), so you do not rewrite a test.
- **It fails safe.** A change trimtest cannot trace, such as a lockfile or a CI configuration, runs the
  [whole suite](/concepts/safety-rules/). A selection never trades away a test that reaches the change. See
  [soundness](/trust/soundness/).
- **It shows its work.** `trimtest explain` prints why each test was selected, so a skipped test is never a mystery.

```bash
trimtest run --base origin/main   # run only the tests this branch can affect
trimtest run --full               # run everything, for a scheduled build
```

## How the types of tests fare

Selection follows code, so how well it works depends on how visible the connection between a test and the code is.

| Type | How trimtest sees it |
|---|---|
| Unit, snapshot, property-based | Imports show exactly what the test touches. Selection is precise. |
| Integration | Usually traced through imports. Dependencies that only appear at run time (dependency injection, reflection) are better covered by [recordings](/concepts/tiers/). |
| End-to-end and UI | They exercise a lot through a running app, so a static graph sees little. Recordings, or running them on a schedule, covers them. |
| Contract, performance | Treat these as scheduled or release-time checks. |

Whatever your mix, keep a scheduled full run as a safety net. See the [limits](/trust/limits/) for what trimtest
cannot see.

## Next steps

- [Quick start](/start/quick-start/): select and run your first affected tests.
- [How it works](/concepts/how-it-works/): fingerprints, the reverse graph and the reasons a test is selected.
- [What is test impact analysis?](/compare/test-impact-analysis/): the idea in general, and where it goes wrong.
- [GitHub Actions](/guides/github-actions/): run only the affected tests on every pull request.
