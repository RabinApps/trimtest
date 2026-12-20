---
title: GitHub Actions
description: A copy-paste GitHub Actions workflow that runs only affected tests on pull requests and everything on main and nightly.
head:
  - tag: title
    content: "Run only affected tests in GitHub Actions | trimtest"
---

Pull requests run only the affected tests; `main` and a nightly schedule run everything as the safety net.

```yaml
name: tests
on:
  pull_request:
  push:
    branches: [main]
  schedule:
    - cron: "0 3 * * *"

jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      # The base ref must be in the history, so fetch it all.
      - uses: actions/checkout@v6
        with: { fetch-depth: 0 }

      # Installs the latest release to ~/.local/bin. Pin it with TRIMTEST_VERSION=v0.1.10.
      - name: Install trimtest
        run: |
          curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/main/install.sh | sh
          echo "$HOME/.local/bin" >> "$GITHUB_PATH"

      # ...your toolchain setup here (actions/setup-python, actions/setup-node, ...)...

      - name: Affected tests (pull request)
        if: github.event_name == 'pull_request'
        run: trimtest run --base ${{ github.event.pull_request.base.sha }} --timeout 900

      - name: Full run (main and nightly)
        if: github.event_name != 'pull_request'
        run: trimtest run --full --timeout 1800
```

## Forcing a full run with a pull request label

A label such as `trimtest-full` lets a reviewer force the whole suite on one pull request without a config change. The
workflow checks the label and passes the existing `--full` flag, so no new trimtest option is involved. Add the label
events to the trigger: GitHub starts a pull request run for `opened`, `synchronize` and `reopened` only, so without
`labeled` and `unlabeled` a label added later does nothing until the next push.

```yaml
on:
  pull_request:
    types: [opened, synchronize, reopened, labeled, unlabeled]
  push:
    branches: [main]

# ...in the job...
      - name: Affected tests (pull request)
        if: github.event_name == 'pull_request' && !contains(github.event.pull_request.labels.*.name, 'trimtest-full')
        run: trimtest run --base ${{ github.event.pull_request.base.sha }} --timeout 900

      - name: Full run (main, nightly, or labelled pull request)
        if: github.event_name != 'pull_request' || contains(github.event.pull_request.labels.*.name, 'trimtest-full')
        run: trimtest run --full --timeout 1800
```

The `schedule` trigger and `github.event_name` checks stay as in the example above. The label name is yours to choose.
Create it in the repository once, since a `labeled` event for a label that does not exist cannot happen.

## Dart and Flutter

A project that gets trimtest from pub.dev runs it through `dart run trimtest` in the job. The complete workflow is
[examples/dart-github-actions.yml](https://github.com/RabinApps/trimtest/blob/main/examples/dart-github-actions.yml).

## Notes

- **`fetch-depth: 0`** is required: `--base` compares against git, so the base commit must exist.
- **Compare with the commit the run started from** (`github.event.pull_request.base.sha`), not
  `origin/${{ github.base_ref }}`. That branch moves: if the pull request merges while the job is queued, it already
  contains the change and there is nothing left to compare.
- **`--base` needs no recorded map**, so a plain pull-request run has nothing to cache. Recordings from
  `record --coverage` are tied to the commit they were made at and are ignored (with a warning) against another
  `--base`. To reuse a recorded map (the default `select`/`run` baseline, or coverage recordings) across runs, see
  [below](#reusing-the-recorded-map-between-runs).
- **Keep the nightly full run.** It is the safety net behind every selection.
- **Always set a timeout.** See [Timeouts](/guides/timeouts/).
- To split a large suite across jobs see [Sharding](/guides/sharding/), and for what the exit codes mean see
  [Exit codes](/reference/exit-codes/).

## Publishing test results

`trimtest run --junit` writes a JUnit XML report (see [JSON and machine-readable output](/reference/json-output/#run---junit)).
Write it under `$RUNNER_TEMP`, not the checkout, for the same reason as the JSON reports below. Upload it even when
tests fail, so the failing run still shows its report:

```yaml
      - name: Affected tests (pull request)
        if: github.event_name == 'pull_request'
        run: trimtest run --base ${{ github.event.pull_request.base.sha }} --timeout 900 --junit "$RUNNER_TEMP/trimtest-junit.xml"

      - name: Publish test results
        if: always()
        uses: dorny/test-reporter@v1
        with:
          name: trimtest
          path: ${{ runner.temp }}/trimtest-junit.xml
          reporter: java-junit

      - name: Keep the JUnit file
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: trimtest-junit
          path: ${{ runner.temp }}/trimtest-junit.xml
          if-no-files-found: ignore
```

GitHub does not read JUnit by itself: the `dorny/test-reporter` step turns it into a check, and the uploaded artifact
keeps the file for other tools. Any JUnit reader works in its place (GitLab, Jenkins and Launchable all take this
format directly).

`--jobs N` runs up to N independent test batches at once. Output and the result stay the same as a run with
`--jobs 1`, but runners that share one build directory (such as a Cargo target directory) may wait for each other,
so measure before raising it on a shared runner.

## Pinning

`TRIMTEST_VERSION` pins only the binary. Fetch the script from the same tag to pin both:

```bash
curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/v0.1.10/install.sh | TRIMTEST_VERSION=v0.1.10 sh
echo "$HOME/.local/bin" >> "$GITHUB_PATH"   # the installer does this unless the directory is already on PATH
```

Keep reports such as `select --json > select.json` out of the checkout (`$RUNNER_TEMP`). trimtest ignores the file
its own output is redirected into, but a file left by an earlier step counts as a changed file.

## Installing with your language's package manager

The script above works in any job. A job can also take trimtest from the package manager its project already uses,
so a lockfile or manifest pins the version and nothing is fetched from a script:

| Project | Add it once | In the job |
|---|---|---|
| Python | `uv add --dev trimtest` | `uv run trimtest run --base ...` |
| JavaScript | `npm install --save-dev --save-exact @trimtest/cli` | `npx trimtest run --base ...` |
| Go | `go get -tool github.com/RabinApps/trimtest/cmd/trimtest@v0.1.10` | `go tool trimtest run --base ...` |
| Dart and Flutter | `dart pub add --dev trimtest` | `dart run trimtest run --base ...` |
| Any runner with Homebrew | none | `brew install rabinapps/tap/trimtest` |

`go get -tool` needs Go 1.24 or newer; with an older Go, run `go install github.com/RabinApps/trimtest/cmd/trimtest@v0.1.10`
in the job. The Go and Dart launchers download the binary on the first run, so the job needs network access then. See
[Install](/start/install/) for every channel.

## Skipping the job when nothing is affected

Run `select` first and gate later jobs on its output:

```yaml
  select:
    runs-on: ubuntu-latest
    outputs:
      any: ${{ steps.sel.outputs.any }}
      count: ${{ steps.sel.outputs.count }}
    steps:
      - uses: actions/checkout@v6
        with: { fetch-depth: 0 }
      - run: curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/main/install.sh | sh
      - id: sel
        run: ~/.local/bin/trimtest select --base ${{ github.event.pull_request.base.sha }} --format github
  test:
    needs: select
    if: needs.select.outputs.any == 'true'
    # ...
```

`--format github` appends `any`, `count` and a `matrix` of `{adapter, cwd, command}` to `$GITHUB_OUTPUT`.

## Reusing the recorded map between runs

`trimtest cache` stores the recorded map under a per-commit key in a directory, which `actions/cache` can carry between
runs. `main` records and saves; other runs restore the map for the nearest commit that has one (an older map is still
sound, it only selects more). See [Shared baseline cache](/guides/shared-baseline-cache/).

```yaml
      - uses: actions/cache@v4
        with:
          path: .trimtest-cache
          key: trimtest-${{ github.sha }}
          restore-keys: trimtest-

      - name: Record and save the baseline (main)
        if: github.ref == 'refs/heads/main'
        run: trimtest record && trimtest cache save --to .trimtest-cache

      - name: Restore the baseline (pull request)
        if: github.event_name == 'pull_request'
        run: trimtest cache restore --from .trimtest-cache || echo "no cached baseline; running everything"

      - name: Affected tests (pull request)
        if: github.event_name == 'pull_request'
        run: trimtest run --timeout 900
```

If the restore finds nothing usable it leaves no map and `trimtest run` runs the whole suite. `fetch-depth: 0` lets it walk
back to an older commit. Add `.trimtest-cache/` to `.gitignore`.
