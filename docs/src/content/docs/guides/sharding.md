---
title: Sharding
description: Split the affected tests across CI jobs with --shard, or fan out per-command with the GitHub matrix output.
---

## `--shard i/n`

`--shard 2/4` runs shard 2 of 4. The shards together cover every selected test exactly once, and a shard with
nothing to run exits 0. How tests are split depends on what trimtest knows about them:

- **Duration-weighted.** When every selected test of a project has a recorded duration, trimtest packs them
  longest-first, each onto the currently lightest shard (ties go to the lowest shard number, then by test name). The
  shards finish at about the same time even when a few tests dominate.
- **Hash split.** Otherwise that project's tests go to a shard by a stable hash of their path: roughly equal in
  count, not in time. It is all or nothing per project, because a mix would make the shards disagree about who owns
  a test. One selected test without a duration (a new test, one the coverage run could not measure) is enough.

Durations come from `trimtest record --coverage`, which runs each test alone and stores its wall time in the map
(`.trimtest/map.json`); a recording carried over unchanged keeps the duration it was measured with. A plain
`trimtest record` stores none, so it only ever gives the hash split.

Every shard works out the whole split itself and keeps its part, with no coordination. That is only consistent when
each shard sees the same inputs: the same commit and `--base`, and the same map and failed-test record. In CI, each job
starts from a fresh checkout of the same commit with the same cached map, so this holds. If jobs use different maps,
or one machine carries leftover failures from an earlier run, the durations or the selection can differ and the shards
no longer fit together exactly; use the same map everywhere.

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
      - run: ~/.local/bin/trimtest run --base origin/${{ github.base_ref }} --shard ${{ matrix.shard }}/4
```

## Narrowing by project

`--project pytest@api` (repeatable; alias `--only`) runs only projects whose name contains that text. Names look
like `<adapter>@<dir>`; `trimtest detect` lists them.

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
