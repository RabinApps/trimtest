---
title: Sharding
description: Split the affected tests across CI jobs with --shard, or fan out per-command with the GitHub matrix output.
---

## `--shard i/n`

`--shard 2/4` runs shard 2 of 4. The shards together cover every selected test exactly once, and a shard with
nothing to run exits 0. A test's shard depends only on the recorded map, the test's name and `n`, never on which
other tests were selected, so every job agrees on who owns a test even when selections differ (a leftover failure
record, another `--base`, `--project`).

- **Duration-weighted.** Every test with a recorded duration in the map is packed longest-first onto the currently
  lightest shard (ties go to the lowest shard number, then by test name). This fixed table covers all timed tests,
  not just the selected ones, so a selection that happens to be small can still be uneven, but the shards stay
  balanced over time.
- **Hash split.** A selected test with no recorded duration (a new test, or one the coverage run could not measure)
  goes to a shard by a stable hash of its path.

Durations come from `trimtest record --coverage`, which runs each test alone and stores its wall time in the map
(`.trimtest/map.json`); a recording carried over unchanged keeps the duration it was measured with. A plain
`trimtest record` stores none, so every test hashes.

The one input that can still change the split is the map file. Every shard job must use the same map: restore one
shared recorded map (or run on the same checkout) in every job. If you cannot guarantee that, leave durations out
(`trimtest record` without `--coverage`) and every shard uses the hash split, which needs no shared state.

```yaml
  test:
    runs-on: ubuntu-latest
    strategy:
      fail-fast: false
      matrix:
        shard: [1, 2, 3, 4]
    steps:
      - uses: actions/checkout@v6
        with: { fetch-depth: 0 }
      - run: curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/main/install.sh | sh
      - run: ~/.local/bin/trimtest run --base ${{ github.event.pull_request.base.sha }} --shard ${{ matrix.shard }}/4
```

To install it from your project's package manager instead of the script, see
[Installing with your language's package manager](/guides/github-actions/#installing-with-your-languages-package-manager).

## Narrowing by project

`--project pytest@api` (repeatable; alias `--only`) runs only projects whose name contains that text. Names look
like `<adapter>@<dir>`; `trimtest detect` lists them. A changed file that no selected project reaches is not
reported as unobserved (exit `3`) if a project you did not select reaches or owns it; a file no project owns or
reaches still is.

## Failures from the other shards

A narrowed run (`--shard` or `--project`) only knows about its own part, so it keeps the failures recorded for the
rest and does not clear them.

## Matrix of commands

`trimtest select --format github` writes a `matrix` output of `{adapter, cwd, command}` entries, one per runner
command, so a job can fan out over the exact commands trimtest would run:

```yaml
    strategy:
      matrix: ${{ fromJSON(needs.select.outputs.matrix) }}
    steps:
      - run: ${{ matrix.command }}
        working-directory: ${{ matrix.cwd }}
```
