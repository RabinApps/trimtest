---
title: Shell scripts
description: How trimtest selects bats, shunit2 and plain shell test scripts.
head:
  - tag: title
    content: "Run only affected shell tests (bats, shunit2, sh) | trimtest"
---

trimtest selects shell tests from the static graph only (no recorded tier). The
[safety rules](/concepts/safety-rules/) apply: what it cannot trace runs more tests, never fewer.

## Detection and tests

All shell scripts of a repository (sh, bash, zsh, ksh) are one project, `shell`. It appears when at least one of these is there:

| Test | Runs with |
|---|---|
| `*.bats`, or a script that starts with `#!/usr/bin/env bats` | `bats`; the copy in the repository if there is one; `npx bats` if `package.json` has it |
| A script that loads shunit2 and has `test*` functions | the shell in its first line |
| A script in `test`, `tests`, `spec` or `__tests__` with a test name: `test-x.sh`, `x_test.sh`, `x.test.zsh` | the same |
| A script in such a folder that a test target of a `Makefile` (`test`, `check`, the `TESTS` of Automake) or a test script of `package.json` runs | the same |
| `test-x.sh` in any other folder, if CI, a `Makefile` or `package.json` runs it | the same |

Left out: helpers (`test_helper.sh`, and names like `test_utils.sh` when another script sources them), scripts that run other
tests (`run-tests.sh`), everything in `fixtures`, `vendor` and similar folders, and plain scripts in `lib` or `helpers`. Outside test folders, scripts that start a build or work on another machine are left out too.
Name more with [`tests`](/reference/config/), or leave all of it out with `exclude_projects = ["shell"]`.

Each test file runs on its own, from the top folder of the repository. To set something up first, give a prefix:

```toml
[runner]
shell = "env APP_ENV=test"
bats = "docker compose exec -T app"
```

## What selects a test

A test is selected when a file changes that it uses, directly or through other scripts:

- a script it sources or runs, by path or by name (`PATH="$ROOT/bin:$PATH"; mytool`);
- any other file it names: a template, a fixture, a configuration file. A folder counts with all it holds.

trimtest follows variables (also edited ones: `"${input%.in}.out"`), loops, functions, `eval`, `bash -c` and here-documents. A name it knows in part counts for
everything that fits: `"$ROOT/hooks/$name.sh"` is every `.sh` file below `hooks`.

A test runs for **every** change, apart from documentation it does not name, when it, or a script it uses:

- runs a program of the repository in another language, or one the build makes;
- starts a build or another tool that looks at the whole project (`make`, `./gradlew`, `java`, `cargo`, `npm`, `docker`, `git ls-files`);
- uses a folder of the repository as a whole (`find "$ROOT"`, `cp -r . "$tmp"`) or a file whose name it computes (`"$ROOT/$1"`);
- cannot be read to its end.

Work in a temporary folder does not count, if the script always changes to it first. After `[ -n "$CI" ] && cd "$tmp"` it can
still be in the repository, so it counts. `trimtest explain <test>` says which of these it was.

A change to a copy of bats or to `.gitmodules` runs every shell test. Comments count as changes, because scripts print them as help.

### What to expect

Tests of scripts that are sourced or called one by one gain most. Where one command starts all others (`rbenv`, `git`-like
tools), or the tests run a compiled program, nearly every change runs every test.

## Limits

A test can be missed when it uses a file in a way that no script shows: a path that is read from a data file or built by
a command such as `sed`, or a command of the repository that is installed on the system under another name. The same goes
for a build tool that trimtest does not know, when it is started in the repository without naming a file.

Not supported: recorded coverage and function-level selection, and tests written for ShellSpec, ZUnit, Urchin, the kernel's
kselftest or git's `t/` folder, unless their files match the table above.
