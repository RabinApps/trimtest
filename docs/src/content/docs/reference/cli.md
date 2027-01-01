---
title: CLI reference
description: Every trimtest command and flag, generated from the binary's own --help output.
---

This page is generated from `trimtest --help` (version 0.1.17).
See also [exit codes](/reference/exit-codes/) and [`trimtest.toml`](/reference/config/).

## trimtest

```text
Run only the tests a change can reach, across languages.

Usage: trimtest [OPTIONS] <COMMAND>

Commands:
  check    Validate trimtest.toml and report what would be detected
  init     Create trimtest.toml and ignore .trimtest/
  schema   Print the JSON Schema of trimtest.toml (for editors and agents)
  detect   List detected test projects and how many tests each tracks
  record   Record the current tree as the baseline (optionally after a full green run)
  select   Print the tests affected by the current changes
  run      Select, then run the affected tests with each project's native runner
  verify   Mutate the changed code and check that the selected tests catch it (needs a baseline, like `select`)
  cache    Share the recorded baseline between machines: save it to, or restore it from, a directory or http(s) URL
  explain  Say why a test was (or was not) selected in the last run
  help     Print this message or the help of the given subcommand(s)

Options:
      --root <ROOT>  Repository root (default: current directory)
      --verbose      Print more: the changed files and per-test timing
      --quiet        Print less: only the summary lines
  -h, --help         Print help
  -V, --version      Print version
```

## trimtest check

```text
Validate trimtest.toml and report what would be detected

Usage: trimtest check [OPTIONS]

Options:
      --root <ROOT>  Repository root (default: current directory)
      --verbose      Print more: the changed files and per-test timing
      --quiet        Print less: only the summary lines
  -h, --help         Print help
```

## trimtest init

```text
Create trimtest.toml and ignore .trimtest/

Usage: trimtest init [OPTIONS]

Options:
      --root <ROOT>  Repository root (default: current directory)
      --verbose      Print more: the changed files and per-test timing
      --quiet        Print less: only the summary lines
  -h, --help         Print help
```

## trimtest schema

```text
Print the JSON Schema of trimtest.toml (for editors and agents)

Usage: trimtest schema [OPTIONS]

Options:
      --root <ROOT>  Repository root (default: current directory)
      --verbose      Print more: the changed files and per-test timing
      --quiet        Print less: only the summary lines
  -h, --help         Print help
```

## trimtest detect

```text
List detected test projects and how many tests each tracks

Usage: trimtest detect [OPTIONS]

Options:
      --root <ROOT>  Repository root (default: current directory)
      --verbose      Print more: the changed files and per-test timing
      --quiet        Print less: only the summary lines
  -h, --help         Print help
```

## trimtest record

```text
Record the current tree as the baseline (optionally after a full green run)

Usage: trimtest record [OPTIONS]

Options:
      --root <ROOT>        Repository root (default: current directory)
      --run                Run the full test suites first and only record when they pass
      --coverage           Also measure what each test executes (per-test coverage) for precise selection. Implies running every test unit individually; fails if any test fails
      --verbose            Print more: the changed files and per-test timing
      --lenient            With --coverage: keep going when a test unit fails when run alone (order-dependent tests, for example). Those units are not measured and keep using the static graph. Still an error when every unit of a runner fails and none is measured
      --quiet              Print less: only the summary lines
      --remeasure          Measure every test again instead of keeping recordings that are still valid
      --update-if-green    Run the affected tests first and re-record only if they all pass
      --timeout <SECONDS>  Kill a runner command (and everything it started) after this many seconds. A test whose measurement times out is not recorded and keeps using the static graph. Overrides `timeout` in trimtest.toml; 0 means no limit
      --jobs <N>           With --coverage: measure up to N test units at once (default 1). For runners whose measurements cannot disturb each other (Jest, Vitest, Mocha, node:test, pytest, Go, shell tests); the others still go one at a time. Only use it when the tests themselves can run at the same time: no shared port, database or file [default: 1]
  -h, --help               Print help
```

## trimtest select

```text
Print the tests affected by the current changes

Usage: trimtest select [OPTIONS]

Options:
      --base <BASE>
          Compare against a git ref instead of the recorded map

      --root <ROOT>
          Repository root (default: current directory)

      --full
          Select everything

      --verbose
          Print more: the changed files and per-test timing

      --json
          

      --quiet
          Print less: only the summary lines

      --paths
          Print only test paths, one per line (for scripting)

      --tier <TIER>
          Possible values:
          - auto:   Use recorded coverage where a valid recording exists, else the static graph
          - static: Ignore recordings; import graph only
          
          [default: auto]

      --format <FORMAT>
          Possible values:
          - text
          - json
          - github: Append `any`, `count` and a `matrix` of {adapter, cwd, command} to `$GITHUB_OUTPUT` (and print the text form)
          
          [default: text]

      --estimate
          Also print how much recorded test time the selection skips (needs a recording with durations)

      --exit-code
          Exit 1 when any test is selected; else 3 when the selection is uncertain (a selected test cannot be run, or a changed file is not known to affect any test); else 0. Like `git diff --exit-code`

      --project <PROJECT>
          Only these projects (substring of the name shown by `detect`, e.g. `pytest@api`); repeatable

      --shard <SHARD>
          Run only shard `i` of `n` (e.g. `2/4`): tests with a recorded duration (`record --coverage`) are balanced by it, the rest split by a stable hash of their path; every shard job must use the same map

      --strict
          Run everything when a changed file is not known to affect any test (also `on_unobserved = "full"`)

  -h, --help
          Print help (see a summary with '-h')
```

## trimtest run

```text
Select, then run the affected tests with each project's native runner

Usage: trimtest run [OPTIONS]

Options:
      --base <BASE>
          

      --root <ROOT>
          Repository root (default: current directory)

      --full
          

      --verbose
          Print more: the changed files and per-test timing

      --dry-run
          Print the commands without running them

      --quiet
          Print less: only the summary lines

      --timeout <SECONDS>
          Kill a runner command after this many seconds, with everything it started; its tests count as failed. Overrides `timeout` in trimtest.toml; 0 means no limit

      --total-timeout <SECONDS>
          Stop the whole run after this many seconds: the command in flight is killed, the rest are not started, and their tests count as failed. Overrides `total_timeout`; 0 means no limit

      --retries <N>
          Re-run a failing test unit alone up to this many times; one that then passes is reported as FLAKY and counts as passed, one that fails every attempt is a real failure. Overrides `[flaky] retries`; 0 = off

      --jobs <N>
          Run up to N independent test batches at once (default 1: one at a time, as before). Each batch's output is held and printed in the usual order, and the selection and exit code do not change. Runners that share one build directory may still wait for each other
          
          [default: 1]

      --junit <PATH>
          Write a JUnit XML report of the run to this path: one testsuite per adapter, one testcase per selected test (a failure carries the exit status and the end of the output), for CI dashboards

      --reuse-results
          Skip a test unit that already passed under the same recorded inputs (its test file, every file it executed, and its runner command), and was selected only by that recording. A test also picked by a `[map]` rule, a directory or name rule, or a static edge always runs. Reported as cached. Failures are never skipped. Also set by `[cache] reuse_results` in trimtest.toml. Has no effect with --full, --dry-run or --tier static

      --budget <DURATION>
          OPT-IN AND UNSOUND: run the best-ranked selected tests that fit this recorded time (`10m`, `90s`, or a bare number of seconds) and drop the rest. Dropped tests are not run; the run prints NOT SOUND (and writes it to the JUnit report) and never exits 0 because of them. Rank 0 and unskippable tests always run. Needs recorded durations (`record --coverage`)

      --budget-ack
          Acknowledge an unsound budgeted run under CI (`CI=true`), which `--budget` otherwise refuses

      --tier <TIER>
          Possible values:
          - auto:   Use recorded coverage where a valid recording exists, else the static graph
          - static: Ignore recordings; import graph only
          
          [default: auto]

      --project <PROJECT>
          Only these projects (substring of the name shown by `detect`, e.g. `pytest@api`); repeatable

      --shard <SHARD>
          Run only shard `i` of `n` (e.g. `2/4`): tests with a recorded duration (`record --coverage`) are balanced by it, the rest split by a stable hash of their path; every shard job must use the same map

      --strict
          Run everything when a changed file is not known to affect any test (also `on_unobserved = "full"`)

  -h, --help
          Print help (see a summary with '-h')
```

## trimtest verify

```text
Mutate the changed code and check that the selected tests catch it (needs a baseline, like `select`)

Usage: trimtest verify [OPTIONS]

Options:
      --base <BASE>
          Compare against a git ref instead of the recorded map

      --root <ROOT>
          Repository root (default: current directory)

      --mutations <N>
          How many mutations to try, picked at random from the changed lines of changed source files
          
          [default: 10]

      --verbose
          Print more: the changed files and per-test timing

      --quiet
          Print less: only the summary lines

      --seed <SEED>
          Seed for picking mutations; the same seed on the same change picks the same ones
          
          [default: 0]

      --timeout <SECONDS>
          Kill a runner command (and everything it started) after this many seconds; that mutation is reported INCONCLUSIVE. Overrides `timeout` in trimtest.toml; default 600; 0 means no limit

      --json
          Print the result as JSON

      --tier <TIER>
          Possible values:
          - auto:   Use recorded coverage where a valid recording exists, else the static graph
          - static: Ignore recordings; import graph only
          
          [default: auto]

      --project <PROJECT>
          Only these projects (substring of the name shown by `detect`, e.g. `pytest@api`); repeatable

      --shard <SHARD>
          Run only shard `i` of `n` (e.g. `2/4`): tests with a recorded duration (`record --coverage`) are balanced by it, the rest split by a stable hash of their path; every shard job must use the same map

      --strict
          Run everything when a changed file is not known to affect any test (also `on_unobserved = "full"`)

  -h, --help
          Print help (see a summary with '-h')
```

## trimtest cache

```text
Share the recorded baseline between machines: save it to, or restore it from, a directory or http(s) URL

Usage: trimtest cache [OPTIONS] <COMMAND>

Commands:
  save     Upload the recorded map (`.trimtest/map.json`) under a key naming its commit
  restore  Install a cached map: the one for the commit, else for the nearest ancestor that has one
  key      Print the cache key for a commit (HEAD by default), for use as a CI cache key
  help     Print this message or the help of the given subcommand(s)

Options:
      --root <ROOT>  Repository root (default: current directory)
      --verbose      Print more: the changed files and per-test timing
      --quiet        Print less: only the summary lines
  -h, --help         Print help
```

## trimtest cache save

```text
Upload the recorded map (`.trimtest/map.json`) under a key naming its commit

Usage: trimtest cache save [OPTIONS]

Options:
      --root <ROOT>            Repository root (default: current directory)
      --to <DIR|URL>           Directory (local, NFS, mounted bucket) or http(s):// URL to store it in. Default: $TRIMTEST_CACHE
      --namespace <NAMESPACE>  Keep separate maps in one location (monorepo packages, long-lived branches): letters, digits, `.`, `_`, `-`
      --verbose                Print more: the changed files and per-test timing
      --allow-dirty            Save even though the working tree differs from HEAD or the map was recorded at another commit
      --quiet                  Print less: only the summary lines
      --token-env <VAR>        Name of an environment variable holding a bearer token for an http(s):// location (never put it in the URL)
  -h, --help                   Print help
```

## trimtest cache restore

```text
Install a cached map: the one for the commit, else for the nearest ancestor that has one

Usage: trimtest cache restore [OPTIONS]

Options:
      --from <DIR|URL>         Directory or http(s):// URL to read from. Default: $TRIMTEST_CACHE
      --root <ROOT>            Repository root (default: current directory)
      --commit <COMMIT>        Start from this commit instead of HEAD
      --verbose                Print more: the changed files and per-test timing
      --base <BASE>            Start from the merge-base of HEAD and this ref (what `select --base <ref>` compares against)
      --quiet                  Print less: only the summary lines
      --namespace <NAMESPACE>  Same namespace as `save`
      --force                  Replace an existing local map. Without it a local map is always kept
      --token-env <VAR>        Name of an environment variable holding a bearer token for an http(s):// location
  -h, --help                   Print help
```

## trimtest cache key

```text
Print the cache key for a commit (HEAD by default), for use as a CI cache key

Usage: trimtest cache key [OPTIONS]

Options:
      --commit <COMMIT>        Commit to name instead of HEAD
      --root <ROOT>            Repository root (default: current directory)
      --namespace <NAMESPACE>  Same namespace as `save`
      --verbose                Print more: the changed files and per-test timing
      --quiet                  Print less: only the summary lines
  -h, --help                   Print help
```

## trimtest explain

```text
Say why a test was (or was not) selected in the last run

Usage: trimtest explain [OPTIONS] [TEST]

Arguments:
  [TEST]
          A test file (why it was or was not selected) or a changed source file (which tests it pulled in)

Options:
      --hubs [<N>]
          Instead of one test: the changed files that selected the most tests, and the chain that does it

      --root <ROOT>
          Repository root (default: current directory)

      --graph <FORMAT>
          Draw the edges that selected the test (changed files to the test) as a graph: dot, mermaid or html. Capped at 200 nodes

          Possible values:
          - dot:     Graphviz DOT (render with `dot -Tsvg`)
          - mermaid: A Mermaid flowchart, for Markdown and GitHub
          - html:    One self-contained HTML page with an inline SVG. No scripts, no external resources

      --verbose
          Print more: the changed files and per-test timing

      --json
          Machine-readable output

      --quiet
          Print less: only the summary lines

      --base <BASE>
          Recompute against this git ref instead of reading the last `select`/`run`

  -h, --help
          Print help (see a summary with '-h')
```
