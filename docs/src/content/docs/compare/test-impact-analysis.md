---
title: What is test impact analysis?
description: "Test impact analysis runs only the tests a code change can affect. How static and coverage-based selection work, where they miss, and how to use it safely in CI."
---

Test impact analysis (also called affected-test or regression test selection) answers one question: given this
change, which tests could now fail? The rest are skipped, so a pull request gets its answer sooner.

## Two kinds of evidence

- **Static analysis** reads the code and follows imports from each test to the files it depends on. It needs no
  earlier run. It cannot see what only happens at run time: reflection, `eval`, dependency injection.
- **Coverage recording** runs each test once under a coverage tool and remembers what it executed. It catches many
  run-time dependencies, but a recording goes stale, and coverage does not see a data file being read.

trimtest uses the [static graph by default and recordings when you make them](/concepts/tiers/).

## Where selection goes wrong

Any selector can miss a test. Ask of each tool what it does with a change it cannot trace: a lockfile, a CI
configuration, a fixture, a deleted file. trimtest [runs the whole suite](/concepts/safety-rules/) for lockfiles,
build and CI files and other cases it knows it cannot trace. A changed file that no test is known to reach only
produces a warning unless you pass `--strict`. Its [limits](/trust/limits/) lists what it cannot see.

Whatever you use, keep a scheduled full run.

## Using it in CI

```bash
trimtest run --base "$BASE_SHA"   # the commit your change started from; needs no recording
```

See the [GitHub Actions guide](/guides/github-actions/).

## Hosted CI features

Harness and CircleCI both offer selection inside their CI products. Harness Test Intelligence uses a call graph that its
Test Runner Agent uploads after tests run, and selects the tests linked to the changed classes and methods. Its docs
say a change to a build file such as `build.gradle` or `pom.xml` can cause it to select every test, and that Test
Intelligence applies to unit testing only. CircleCI Test Impact Analysis records per-file coverage on the default
branch and selects tests on feature branches. Its docs describe a `doctor` command that validates the
`test-suites.yml` setup. CircleCI's docs list it under its Cloud plans and say impact data is sent to CircleCI; the
Harness page does not say whether it is SaaS or self-managed. Checked on 2026-12-11 against the
[Harness](https://developer.harness.io/continuous-integration/use-harness-ci/use-harness-ci/run-tests/ti-overview) and
[CircleCI](https://circleci.com/docs/guides/test/set-up-test-impact-analysis) documentation. Neither page gives an
accuracy rate or a time saving, so none is cited.

## Related tools

- [pytest-testmon and pytest-impacted](/compare/pytest/)
- [`jest --changedSince` and `vitest --changed`](/compare/jest-vitest/)
- [Nx and Turborepo](/compare/monorepo-tools/)
- [testtrim](https://codeberg.org/testtrim/testtrim) is a separate project with a similar name. It is a Rust tool
  that selects tests from per-test coverage, and is not related to trimtest.
- Hosted services such as
  [Datadog Test Impact Analysis](https://docs.datadoghq.com/tests/test_impact_analysis/) store coverage data in
  Datadog and do selection there. trimtest is a local, open-source command line tool.
