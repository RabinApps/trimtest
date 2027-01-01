---
title: Shell scripts
description: How trimtest selects bats, shunit2 and plain shell test scripts.
head:
  - tag: title
    content: "Run only affected shell tests (bats, shunit2, sh) | trimtest"
---

trimtest selects shell tests from the static graph, or on Linux from a [recording](#record-what-each-test-opens), which
skips far more of them. The
[safety rules](/concepts/safety-rules/) apply: what it cannot trace runs more tests, never fewer.

## Detection and tests

All shell scripts of a repository (sh, bash, zsh, ksh) are one project, `shell`. It appears when at least one of these is there:

| Test | Runs with |
|---|---|
| `*.bats`, or a script that starts with `#!/usr/bin/env bats` | `bats`; the copy in the repository if there is one; `npx bats` if `package.json` has it |
| A `*_test.sh` with `test*` functions that it does not call itself, where the repository uses [bashunit](https://bashunit.com) | `bashunit`; the copy in the repository or in `lib/` if there is one; `npx bashunit` if `package.json` has it |
| A script that loads shunit2 and has `test*` functions | the shell in its first line |
| A script in `test`, `tests`, `spec` or `__tests__` with a test name: `test-x.sh`, `x_test.sh`, `x.test.zsh` | the same |
| A script in such a folder that a test target of a `Makefile` (`test`, `check`, the `TESTS` of Automake) or a test script of `package.json` runs | the same |
| `test-x.sh` in any other folder, if CI, a `Makefile` or `package.json` runs it | the same |

Left out: helpers (`test_helper.sh`, and names like `test_utils.sh` when another script sources them), scripts that run other
tests (`run-tests.sh`), everything in `fixtures`, `vendor` and similar folders, and plain scripts in `lib` or `helpers`. Outside test folders, scripts that start a build or work on another machine are left out too.
Name more with [`tests`](/reference/config/), or leave all of it out with `exclude_projects = ["shell"]`.

Each test file runs on its own, from the top folder of the repository. Where a `Makefile`, `package.json` or CI starts it with
arguments, it runs once without and once with each list of them. Arguments that are computed (`tests/check.sh "$$name"` in a loop)
or that rewrite what a test expects (`--update`) are not used. A script that cannot do without arguments fails then; name it in
[`ignore`](/reference/config/) and run it yourself (a change to it then selects nothing, not
even a test that starts it).

To set something up first, give a prefix:

```toml
[runner]
shell = "env APP_ENV=test"
bats = "docker compose exec -T app"
bashunit = "env APP_ENV=test"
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

## Record what each test opens

```bash
trimtest record --coverage --jobs 4
```

On Linux this runs each shell test under [`strace`](https://strace.io) (5.3 or newer, from your system's packages) and
keeps what the test and every program it starts asked the system for:

- the files they opened, ran or checked, whatever language the program is written in;
- the folders they listed, so a new file there counts;
- the files they looked for and did not find, so creating one counts;
- where the links they met lead.

Only that decides for a recorded test, and the rules above no longer apply to it. Tests that the static graph runs for every change become
skippable. Over 40 files changed one by one, this share of the test files was skipped:

| Project | Static graph | Recorded |
|---|---|---|
| pyenv | 0% | 94% |
| oh-my-zsh | 67% | 92% |
| shunit2 | 15% | 91% |
| rbenv | 9% | 88% |
| bats-core | 14% | 88% |
| agency-agents | 4% | 77% |
| superpowers | 25% | 73% |
| bash-it | 0% | 0% (every test checks the repository out with git) |

A recorded test still runs for every change, documentation included, when its calls do not show which files matter. It:

- asks git about the files (`git ls-files`, `git status`, `git worktree add`);
- uses a file that trimtest does not track, such as build output;
- runs an installed script outside the system folders that has the name of a file or program of the repository but other
  content. A copy with the same content counts as the file it was made from;
- talks to a server on this computer that was already running, such as Docker;
- uses an installed npm package when `package.json` has `file:` packages;
- reads a file that was there before in a temporary or cache folder, or one outside the repository that an earlier test wrote;
- moves a folder of the repository.

`record` names these tests. A test that fails, leaves a process running, or uses `chroot`, `mount` or `sudo` is not recorded and keeps
the static graph. So does one with a `[runner]` prefix other than `env`, `timeout` or `nice`, because it may run in a container. A test that
runs more than once, with other arguments each time, is not recorded either.

The recording belongs to the system it was made on: one made on x86-64 Linux is not used on a Mac or on ARM. Tests take
longer under `strace`, those that start many processes most. `io_uring` is switched off for them.

### What to expect without a recording

Tests of scripts that are sourced or called one by one gain most. Where one command starts all others (`rbenv`, `git`-like
tools), or the tests run a compiled program, nearly every change runs every test.

## Limits

A test can be missed when it uses a file in a way that no script shows: a path that is read from a data file or built by
a command such as `sed`, or a command of the repository that is installed on the system under another name. The same goes
for a build tool that trimtest does not know, when it is started in the repository without naming a file.

A recorded test takes the same way through its scripts until a file it opened changes. What comes from outside the repository (the date, an
environment variable, a server on the internet, an upgraded program) is not followed, as everywhere in trimtest. Neither is a change of only a file's mode (`chmod -x`),
unless you compare with `--base`. A change outside the folder given with `--root` is never seen; `record` warns when a test reads such a file. The same goes for a library that
the installation edits while it copies it, such as one with a version filled in, and for a server
that the test stops and replaces with its own on the same port. A program that
runs a temporary script through its first line (`#!/path/to/program`) is not seen once the script is gone.

Not supported: recordings on macOS and Windows, function-level selection, and tests written for ShellSpec, ZUnit, Urchin, the kernel's
kselftest or git's `t/` folder, unless their files match the table above.
