# Packaging

Release archives are built by `.github/workflows/release.yml` for eight targets: Linux (glibc and static musl),
macOS and Windows, x86_64 and arm64. Windows archives are `trimtest-<target>.zip`; the others `.tar.gz`. Every archive has a
`.sha256` file and `SHA256SUMS` lists them all.

| Channel | How |
|---|---|
| Shell installer (Linux, macOS) | `install.sh` |
| PowerShell installer (Windows) | `install.ps1` |
| npm (`npx @trimtest/cli`) | `packaging/npm`; the `npm` job in `release.yml` publishes on a stable `v*` tag, see below |
| pub.dev (`trimtest`) | `packaging/pub`; the `pub` job in `release.yml` publishes on a stable `v*` tag, see below |
| PyPI (`trimtest`) | `packaging/pypi`; the `pypi` job in `release.yml` publishes on a stable `v*` tag, see below |
| Go (`go install`, `go get -tool`) | `cmd/trimtest` in the root module; a `v*` tag is the release, see below |
| Homebrew (macOS, Linux) | `brew install rabinapps/tap/trimtest`; `packaging/homebrew`, pushed by the `homebrew` job in `release.yml` on a stable tag, see below |
| cargo-binstall | `[package.metadata.binstall]` in `crates/trimtest-cli/Cargo.toml` |
| crates.io | `cargo install trimtest`; the `crates` job in `release.yml` publishes on a `v*` tag when the `CARGO_REGISTRY_TOKEN` repository secret is set (skipped otherwise) |
| Scoop | `packaging/scoop/trimtest.json`: publish it in a bucket (`RabinApps/scoop-bucket`); `checkver` and `autoupdate` keep it current |
| winget | `packaging/winget/RabinApps.trimtest.yaml`: after each release run `wingetcreate update RabinApps.trimtest --urls <x64 zip url> <arm64 zip url> --version <v> --submit` (needs a GitHub token with `public_repo`); the `winget` job in `release.yml` does this for stable tags once the secret `WINGET_TOKEN` is set in the `release` environment and the package exists in winget-pkgs |

The hashes in the manifests are for v0.1.1; after each release take the new ones from the release's `SHA256SUMS`.

## The review of a release pull request

The `release-review` job of `ci.yml` (`release/review.py`) reviews a pull request into `develop` that changes the version. It
runs after every other CI job and fails unless the version is the same everywhere, `CHANGELOG.md` holds every entry of
`changelog.d/`, and every check on the commit passed, the macOS ones included. Any other pull request passes. It does not
cover the pull request into `main` or the publish: the `release` environment still needs a person's approval.

One approval of that environment publishes to every channel: the publishing jobs all wait until every package is built, so
GitHub asks for them together. If one package fails and its job is run again, only its channel asks again.

If it says that a check has not finished, run the job again later. To make it binding, add `release-review` to the required
status checks of the `develop` ruleset. Its tests run with the PyPI ones, in `packaging/pypi`.

## When a release is incomplete

The last job of `release.yml`, `complete`, fails unless every channel's job succeeded, and opens an issue named
"Release vX.Y.Z is incomplete" that lists the others. Usually GitHub had no free runner or a registry was down: open the
run and choose "Re-run failed jobs", which also runs the jobs that were skipped. The issue closes itself when the re-run
completes the release. A job that only warns because its channel is not set up counts as a success. Its tests run
with the PyPI ones, in `packaging/pypi`.

The macOS and Windows checks are steps of the `build` job, which every channel waits for. Without a macOS runner
nothing is published, rather than all channels but one. (The Go module is the exception: the tag itself publishes it.)

## Homebrew

The formula lives in the tap `RabinApps/homebrew-tap`, which other projects share. `packaging/homebrew/trimtest.rb`
is its template; `build.mjs` fills in the version and the hashes from the release's `SHA256SUMS`, and `publish.sh`
commits `Formula/trimtest.rb`, and no other file, to the tap. Linux uses the musl builds. Re-running the job commits
nothing new, and an older release never replaces a newer formula.

One-time setup: add the secret `HOMEBREW_TAP_TOKEN` to the `release` environment, a fine-grained token with
Contents read and write on `RabinApps/homebrew-tap` only. Until then the job is skipped.

Always give users the fully qualified name: Homebrew refuses a formula from a third-party tap that is not trusted,
and naming it in full trusts that formula.

## npm

`@trimtest/cli` is a small JavaScript launcher (its command is `trimtest`) with one optional dependency per platform (`@trimtest/<os>-<cpu>`), each
holding the binary from that release archive; Linux uses the musl builds. `packaging/npm/build.mjs` writes the
packages. Nothing is downloaded at install time. On macOS and Linux the `postinstall` script (`install.js`) replaces
the launcher with the binary when npm runs it, because Node does not keep a signal ignored (`nohup`).

One-time setup, which needs a published package, so the first publish is by hand:

1. Create an npm account with two-factor authentication and the free organization `trimtest`.
2. Download the `npm-tarballs` artifact of a stable tag's release run and `npm publish --access public ./<file>.tgz`
   for each of the six platform packages, then `@trimtest/cli`. (npm refuses the
   name `trimtest` as too similar to `trim-test`.)
3. On npmjs.com give each of the seven a trusted publisher: repository `RabinApps/trimtest`, workflow
   `release.yml`, environment `release`.

After that the `npm` job publishes every stable tag.

## pub.dev

`trimtest` on pub.dev is a Dart launcher. The first run downloads the release archive of the same version (static musl
on Linux), checks it against the SHA-256 that `packaging/pub/build.mjs` wrote into the package, caches it and runs it.

One-time setup, which needs a published package, so the first publish is by hand:

1. Download the `pub-package` artifact of a stable tag's release run into an empty directory, and run
   `dart pub publish` there with the Google account that should own the package. The GitHub release of that tag must
   exist, as the package downloads from it.
2. On <https://pub.dev/packages/trimtest/admin>, under "Publishing from GitHub Actions":
   enable publishing from GitHub Actions; repository `RabinApps/trimtest`; tag pattern `v{{version}}`; enable
   publishing from `workflow_dispatch` events (`tag-release.yml` starts `release.yml` that way, on the tag) and from
   `push` events (for a tag pushed by hand); require the GitHub Actions environment `release`.

After that the `pub` job publishes every stable tag. Without the `workflow_dispatch` setting pub.dev rejects releases
made by `tag-release.yml`.

## PyPI

`packaging/pypi/build.py` repacks the release archives into one wheel per platform; each holds that archive's binary and
no Python code, and the static Linux builds are tagged for both glibc (`manylinux`) and musl (`musllinux`). `pip install
trimtest`, `uv add --dev trimtest` and `uvx trimtest` use them. The `build` job installs the macOS arm64
and Windows wheels on their own systems, `pypi-pack` the Linux ones. Tests: `python3 -m unittest discover -s packaging/pypi`.

One-time setup, before the first stable release: on pypi.org, signed in with two-factor authentication, open
[Publishing](https://pypi.org/manage/account/publishing/) and add a pending GitHub publisher with project name
`trimtest`, owner `RabinApps`, repository `trimtest`, workflow `release.yml` and environment `release`. The first
publish creates the project. A pending publisher does not reserve the name, so release soon after adding it.

Until then the `pypi` job warns and passes. Re-run it after adding the publisher to publish that tag. PyPI answers a
publisher with a mistyped field as it does a missing one, so after the first release check that it appears on PyPI.

## Go

`cmd/trimtest` is a launcher with no dependencies: `go install github.com/RabinApps/trimtest/cmd/trimtest@latest`, or
`go get -tool github.com/RabinApps/trimtest/cmd/trimtest` and `go tool trimtest`. On first run it downloads the release
archive for the platform (Linux uses the musl builds), checks it against `SHA256SUMS` and caches the binary in the user
cache directory.

There is no publish step: the Go module proxy serves the `v*` tag itself, and keeps what it first saw, so a tag is
never moved.

- Change `version` in `cmd/trimtest/main.go` together with `Cargo.toml`. A test, `tag-release.yml` and `release.yml`
  fail otherwise. Before a pre-release tag such as `v1.2.3-rc.1`, give `version` that suffix too.
- The tag is visible to `@latest` before the release's files are uploaded; until then a first run fails and says so.
- From version 2 the module path needs a `/v2` suffix.

`packaging/go/zipcheck` checks that the repository can still be zipped as a module; CI runs it. Give it a clean
checkout: it also counts untracked files such as `target/`.

On Windows, ending the launcher alone from another process (not Ctrl-C) leaves the `trimtest.exe` it started running.
