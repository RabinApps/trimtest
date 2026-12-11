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

## Related tools

- [pytest-testmon and pytest-impacted](/compare/pytest/)
- [`jest --changedSince` and `vitest --changed`](/compare/jest-vitest/)
- [Nx and Turborepo](/compare/monorepo-tools/)
- [testtrim](https://codeberg.org/testtrim/testtrim) is a separate project with a similar name. It is a Rust tool
  that selects tests from per-test coverage, and is not related to trimtest.
- Hosted services such as
  [Datadog Test Impact Analysis](https://docs.datadoghq.com/tests/test_impact_analysis/) do selection as part of a
  paid CI platform. trimtest is a local, open-source command line tool.
