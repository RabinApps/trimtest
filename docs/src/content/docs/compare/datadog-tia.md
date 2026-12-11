---
title: trimtest and Datadog Test Impact Analysis
description: "Datadog Test Impact Analysis skips tests using per-test coverage stored against commits. How it compares with trimtest's local selection, and where each can miss a failure."
head:
  - tag: title
    content: "Datadog Test Impact Analysis alternative: trimtest"
---

Datadog Test Impact Analysis records per-test coverage, stores it against each commit, and skips a test when an earlier
run of it passed with the same covered files. trimtest selects tests on your machine from the import graph, with
optional coverage recordings you make yourself. Checked on 2026-12-11 against the
[Datadog documentation](https://docs.datadoghq.com/tests/test_impact_analysis/how_it_works/).

| | trimtest | [Datadog Test Impact Analysis](https://docs.datadoghq.com/tests/test_impact_analysis/how_it_works/) |
|---|---|---|
| Selects from | the import graph, plus optional coverage recordings you keep | per-test coverage uploaded to Datadog and keyed to commits |
| Skips a test when | no changed file can reach it | an earlier run passed and the covered and tracked files match the current commit |
| Always runs | tests matching `unskippable` globs in `trimtest.toml` | tests marked unskippable in source, and tests with no matching passing run |
| Default branch | no special case | excluded by default, per the docs |
| Where it runs | a local command line tool, open source | a hosted Datadog product |

## The trade-off in trimtest's terms

Datadog's approach rests on stored results. A test with no earlier passing run that matches the current files runs, so
the stored data is what allows a skip. trimtest keeps no service-side history. Its static graph works from the
code of a single change, and it runs more tests when a change cannot be traced. The [limits](/trust/limits/) page
lists what trimtest cannot see, such as a file that is read at run time without an import.

Datadog's docs list supported languages (.NET, Java, JavaScript, Swift, Python, Ruby and Go). trimtest's
[Python](/languages/python/) and [JVM](/languages/jvm/) pages, among others, list what it supports.

## When Datadog Test Impact Analysis is the better choice

- You already run tests and monitor CI in Datadog, and you want selection and results in one place.
- Your languages are among those the Datadog docs list, and you accept a hosted service that stores coverage
  for your tests.

## When trimtest is the better choice

- You want selection that runs on your machine, with no coverage uploaded to a service.
- You want the reason for each selected test (`trimtest explain`), and a changed file no test is known to reach to make
  trimtest run more tests.

## Try it next to what you have

```bash
trimtest select --base main   # lists tests and reasons; runs nothing
```

See [What is test impact analysis?](/compare/test-impact-analysis/) for the two kinds of evidence.
