---
title: Shared baseline cache
description: Save the recorded map once and restore it in CI and on other machines instead of re-recording.
---

`trimtest select` and `run` compare your working tree against a recorded baseline, `.trimtest/map.json`. `trimtest cache`
lets one job record it and every other job or developer reuse it, the way a remote build cache works.

```bash
trimtest record                      # on main, once per commit
trimtest cache save --to /mnt/ci-cache/trimtest

trimtest cache restore --from /mnt/ci-cache/trimtest   # anywhere else
trimtest run                                           # selects against the restored map
```

## Why an older map is safe

Selection compares file contents, not git history. A map recorded at an older commit just sees more files as changed, so
it selects more tests, never fewer. That is why `restore` walks back through ancestors when the exact commit has no entry.

If anything about a cached map is in doubt, trimtest refuses it and leaves your local map alone. With no map, `select`
and `run` run everything, which is the sound default.

## GitHub Actions (caching `.trimtest/`)

Use `actions/cache` with the key `trimtest cache key` prints. The map is small and repo-relative, so one cache entry
per commit is enough.

```yaml
- uses: actions/cache@v4
  with:
    path: .trimtest
    key: ${{ steps.key.outputs.key }}
    restore-keys: trimtest-map-v${{ env.MAP_FORMAT }}-
- run: trimtest cache restore --from /tmp/trimtest-cache || true
```

Record the map on the default branch in a scheduled job, then let pull-request jobs restore it. An older map is safe:
it selects more tests, never fewer, so a cache miss never hides a failure.

## Merge queue and nightly full run (safety net)

- A merge-queue job must run `trimtest run --full` (or rely on the nightly full run) before merging, because a green
  subset is not a green suite.
- Keep a nightly `trimtest run --full` even when every pull request passes its selection: it is the only check that
  catches changes trimtest cannot trace.
- Pin the trimtest version in CI so the cache key stays stable; the format and version are part of the key, so an
  upgrade simply misses the cache and re-records.

## Commands

| Command | What it does |
|---|---|
| `trimtest cache save [--to <dest>]` | Uploads `.trimtest/map.json` under a key naming its commit. |
| `trimtest cache restore [--from <src>] [--commit <sha> \| --base <ref>]` | Installs the map for the commit, else for the nearest ancestor (up to 50 commits back) that has one. |
| `trimtest cache key [--commit <sha>]` | Prints the key, for use as a CI cache key. |

The location comes from `--to` / `--from`, or from the `TRIMTEST_CACHE` environment variable. Flags are listed in the
[CLI reference](/reference/cli/).

### Keys

`trimtest-map-v<map format>-<trimtest version>-<commit sha>.json`. With `--namespace <name>` (letters, digits, `.`, `_`,
`-`) the name is added after `trimtest-map`, so monorepo packages or long-lived branches can share one location. The
format and trimtest version are part of the key, so an upgrade never picks up a map written by another version.

### What is uploaded

Only the map. `lastfailed.json`, `last-selection.json` and `history.json` belong to one machine and branch and are never
read or uploaded.

`save` refuses when:

- there is no map, or it is corrupt or from another format (`trimtest record` first);
- the working tree has uncommitted changes, or the map was recorded at a commit other than `HEAD`: a map keyed by a
  commit must describe that commit. `--allow-dirty` overrides this; the map is then stored under the commit it
  recorded;
- the map contains an absolute path, or the absolute path of this repository. Map paths are repo-relative, so this only
  happens with a damaged map; record again.

### What `restore` checks

Before anything is written, the cached file must parse, have this map format and trimtest version, name exactly the
commit its key says, have a non-empty snapshot, and contain only repo-relative paths. A bad candidate is skipped with a
warning and the next ancestor is tried. If none qualifies, or the location cannot be read, `restore` prints why and exits
`2` without touching `.trimtest/`. The map is installed with an atomic rename.

An existing local map is always kept (and `restore` says so and exits `0`); pass `--force` to replace it.

Restore needs the history it walks: with a shallow clone (`fetch-depth: 1`) fewer ancestors exist, so use
`fetch-depth: 0` (see [GitHub Actions](/guides/github-actions/)).

## Backends

**A directory** (a local or shared path): works with NFS, a mounted bucket (S3, GCS via FUSE) and the directory
`actions/cache` restores. Files are written with an atomic rename.

**An `https://` or `http://` URL**, speaking plain `PUT` (save) and `GET` (restore) on `<url>/<key>`. This runs your
system `curl` as a separate process; there is no shell and no extra dependency, and `curl` must be on `PATH`. Rules:

- Pass a bearer token with `--token-env NAME`, the name of an environment variable. The token is handed to curl on its
  standard input, so it is not in the command line or in the URL. If the variable is unset the command fails rather than
  sending the request unauthenticated.
- A URL with `user:password@`, a query string or a fragment is refused.
- A token is never sent over plain `http://`, except to `localhost`, `127.0.0.1` or `::1`.
- Redirects are not followed. A `404` or `403` for a key is treated as "not cached"; any other failure stops the
  restore.

```bash
export CACHE_TOKEN=...   # from your CI's secret store
trimtest cache save    --to https://cache.example.com/trimtest --token-env CACHE_TOKEN
trimtest cache restore --from https://cache.example.com/trimtest --token-env CACHE_TOKEN
```

The server is yours to run (any object store or WebDAV-style endpoint that accepts `PUT` and `GET` on a path works). Cache
entries hold repo-relative file names and content fingerprints, not source, but treat the location as private to the
repository.

## Exit codes

`cache` uses the existing codes: `0` on success (including "kept the existing local map"), `2` for every failure. See
[exit codes](/reference/exit-codes/).

## Example

On `main`, after your normal run, record and save once per commit; on pull requests, restore and select:

```bash
# main
trimtest record && trimtest cache save --to "$CACHE_DIR"
# pull request
trimtest cache restore --from "$CACHE_DIR" || true   # no entry: select runs everything
trimtest run
```

The `|| true` is optional: a failed restore leaves no map, and `trimtest run` then runs the full suite. A GitHub Actions
version is in the [GitHub Actions guide](/guides/github-actions/#reusing-the-recorded-map-between-runs).

## Skipping units that already passed (opt-in)

`trimtest run` can also skip a test unit that already passed under the same inputs. It is off by default. Turn it on
with `[cache] reuse_results = true` in `trimtest.toml`, or with `trimtest run --reuse-results` for one run:

```toml
[cache]
reuse_results = true
```

A skipped unit still appears in the selection, reported as `cached (same inputs passed at <commit>)`. Its key is a hash
of the test file, every file the recording says it executed, every file the static graph reaches from those, and its
runner command. Passes are kept in `.trimtest/results.json` (at most 5000 entries; the oldest go first).

The safety rules:

- Only a test selected by its own recording is keyed: a test that a `[map]` rule, a directory or name rule, or a static
  edge also picked always runs, because its selection depends on files outside its recorded closure. A unit with no recording, a recording made by another coverage tool version, a
  recording that did not check for spawned processes, or one that may have missed build-output files always runs.
- Any unknown input runs the unit: a changed, deleted, renamed or unreadable file in its closure changes or voids the key.
- Failures are never stored and never skipped. A unit that failed in the last run always runs, and a failing batch
  forgets the keys of the units in it.
- `--full`, `--dry-run` and `--tier static` never skip. A missing, corrupt or other-version results file means nothing
  is skipped; it is never an error.
- Selection itself is unchanged: `trimtest select` output does not depend on this setting.
