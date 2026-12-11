---
title: trimtest and pytest-testmon
description: "How to run only the pytest tests affected by a change: trimtest compared with pytest-testmon and pytest-impacted, and when each is the better choice."
head:
  - tag: title
    content: "pytest: run only affected tests (testmon alternatives)"
---

Three open-source ways to run only the pytest tests a change affects. Checked against each project's documentation
in December 2026.

| | trimtest | [pytest-testmon](https://testmon.org/) | [pytest-impacted](https://pypi.org/project/pytest-impacted/) |
|---|---|---|---|
| Selects from | import graph, plus optional coverage recordings | coverage of each test | import graph and the git diff |
| Needs a first recording run | no (with `--base`) | yes | no |
| Granularity | test file; function-level with recordings | individual tests, from the blocks they executed | module |
| Other languages | yes | no | no |
| How you run it | a separate command, `trimtest run` | `pytest --testmon` | `pytest --impacted` |

## When pytest-testmon is the better choice

Your project is only Python and you want to deselect individual tests from what they actually executed, inside
pytest. trimtest picks test files, then pytest runs each one.

## When pytest-impacted is the better choice

Your project is only Python and you want a pytest plugin that works from the import graph, with no stored coverage
database. Its documentation covers [what it does with other files](https://promptromp.github.io/pytest-impacted/usage/).

## When trimtest is the better choice

- Your repository has Python and other languages, and you want one command for all of them.
- You want selection with no earlier run, and the option to record coverage later.
- You want lockfile, build and CI changes to run everything without configuring it, and a printed reason for every
  selected test (`trimtest explain`).

## Try it next to what you have

```bash
trimtest select --base main   # lists tests and reasons; runs nothing
```

See [Python (pytest)](/languages/python/) and the [limits](/trust/limits/).
