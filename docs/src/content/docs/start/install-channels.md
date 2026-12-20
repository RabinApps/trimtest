---
title: How each install channel works
description: What each way of installing trimtest puts on your machine, how the binary is delivered and checked, how to pin a version, and where nohup does not help.
---

Every channel ends up running the same Rust program. They differ in what the `trimtest` command is, how the binary
reaches you and what else has to be installed. Most channels download nothing when `trimtest` first runs. The exceptions are
`npx`, which fetches the package when it is not already there, and the Go and Dart launchers, which download the binary
on their first run, so installing them is not enough for a machine that is offline.

| Channel | `trimtest` is | The binary | Needed to run it | Pin a version with |
|---|---|---|---|---|
| Shell installer (macOS, Linux) | the native binary | downloaded from the GitHub release at install time | nothing else | `TRIMTEST_VERSION=v0.1.10` |
| PowerShell installer (Windows) | the native binary | downloaded from the GitHub release at install time | nothing else | `$env:TRIMTEST_VERSION = "v0.1.10"` |
| Homebrew | the native binary | downloaded from the GitHub release by `brew` | nothing else | not pinnable: the formula follows the latest release |
| npm | the native binary on macOS and Linux, a Node launcher on Windows | shipped in a platform package | Node 16 or newer | `@trimtest/cli@0.1.10` |
| pip, uv | the native binary, inside the wheel | shipped in the platform wheel | Python 3.8 or newer | `trimtest==0.1.10` |
| Go | a Go launcher that runs the binary | downloaded from the GitHub release on the first run | Go, to install the launcher | `@v0.1.10` |
| pub.dev | a Dart launcher that runs the binary | downloaded from the GitHub release on the first run | Dart or Flutter, to install the launcher | `trimtest:0.1.10` |
| `cargo install` | the native binary | compiled on your machine from the crates.io source | a stable Rust toolchain and a C compiler to build | `--version 0.1.10` |
| `cargo binstall` | the native binary | downloaded from the GitHub release at install time | nothing else (0.1.7 also needs glibc 2.39 on Linux) | `cargo binstall trimtest@0.1.10` |

## Shell and PowerShell installers

The installers download the archive for your platform and its `.sha256` file from the
[GitHub release](https://github.com/RabinApps/trimtest/releases), and refuse to install when the two do not match.
Both files come from the same release, so the check catches a damaged or incomplete download, not a release that has
been tampered with.

The binary goes to `~/.local/bin` (`%LOCALAPPDATA%\trimtest\bin` on Windows), or to `TRIMTEST_INSTALL_DIR`. Nothing
is cached: the download is deleted after the install, and running the installer again replaces the binary. The shell
installer needs `curl`, `tar`, and `sha256sum` or `shasum`.

Without `TRIMTEST_VERSION` you get the latest release. To pin the installer script as well as the binary, see
[Install](/start/install/).

### Older Linux distributions and Alpine

On Linux the shell installer takes the static `unknown-linux-musl` build, which needs no particular glibc and runs on
Alpine and Debian 12, for example. Releases from 0.1.7 have that build. For an older `TRIMTEST_VERSION` the installer
falls back to the glibc build, which may not run on an older distribution. The installer runs the binary before
putting it in place: if it does not start, the install fails and an earlier install stays.

The `install.sh` tagged `v0.1.7` predates this. It takes the glibc build, which needs glibc 2.39 or newer. On an
older distribution, take the script from `main` and pin only the binary with `TRIMTEST_VERSION`:

```bash
curl -fsSL https://raw.githubusercontent.com/RabinApps/trimtest/main/install.sh | TRIMTEST_VERSION=v0.1.7 sh
```

## npm

[`@trimtest/cli`](https://www.npmjs.com/package/@trimtest/cli) holds a small JavaScript launcher for the
`trimtest` command. The binary is in one of six optional dependencies, `@trimtest/<os>-<cpu>`, and npm installs
the one that matches your machine: Linux, macOS or Windows, x64 or arm64. The Linux ones are static musl builds, so
they also run on Alpine and older distributions. npm verifies the packages as it does any other.

From version 0.1.8, an install script on macOS and Linux puts the native binary where the `trimtest` command points.
Where the script does not run (`--ignore-scripts`, a blocked install script, pnpm, Yarn or Bun), and on Windows, the
command stays the launcher, which runs the binary.

The binary is installed inside `node_modules`. With `npx @trimtest/cli` and no local install, the packages go to the `_npx`
folder of your npm cache (`npm config get cache`); name a version, as in `npx @trimtest/cli@0.1.10`, to keep getting
the same one.

If you install with `--omit=optional` or `--no-optional`, there is no binary, and `trimtest` exits with an error that
says so.

## Cargo

`cargo install trimtest --locked` builds [the crate](https://crates.io/crates/trimtest) with the dependency versions
it was released with, and puts the binary in `~/.cargo/bin`. Cargo checks what it downloads against the registry's
checksums.

`cargo binstall trimtest` instead takes the archive from the GitHub release (we have not tried it). For versions after
0.1.7 it takes the static musl build on Linux. For 0.1.7 it takes the glibc build on a glibc distribution, which needs
glibc 2.39 or newer.

## `nohup`

On macOS and Linux, a `trimtest` binary started under `nohup` keeps ignoring the hangup signal (SIGHUP), from
version 0.1.7.

With npm this holds where the install script put the binary in place (see [npm](#npm)): run
`nohup node_modules/.bin/trimtest`. The launcher cannot do it, because Node stops ignoring the signal when it starts,
so a hangup still ends `nohup npx trimtest`, and any run where the command is the launcher.

This covers trimtest itself. A test runner that is a Node program, such as `node --test`, does not keep the signal
ignored either, so a hangup sent to the whole process group can still stop the tests.

## Homebrew

`brew install rabinapps/tap/trimtest` takes the archive for your platform from the GitHub release, as
[the tap](https://github.com/RabinApps/homebrew-tap)'s formula names it and with the hash it lists. Linux gets the
static musl build. Name the tap in full: Homebrew refuses a formula from a third-party tap it does not trust.

## pip and uv

The PyPI package has one wheel per platform, with the binary in it, so nothing is downloaded when you install or run
it. It adds no Python module and no dependencies. `uvx trimtest` runs it without installing it.

## Go

The Go module is a launcher: `go install github.com/RabinApps/trimtest/cmd/trimtest@v0.1.10`, or, with Go 1.24 or newer, `go get -tool` and
`go tool trimtest` in a module. The first run downloads the release archive for your platform, checks it against
`SHA256SUMS` from the same release, and keeps the binary in your user cache directory. The checksum catches a
damaged download, not a tampered release, as with the installers. The Go module proxy serves the release tag itself,
so a published version never changes.

## Dart

The pub.dev package is a launcher: `dart pub add --dev trimtest` and `dart run trimtest` in a project, or
`dart pub global activate trimtest`. The first run downloads the release archive for your platform (the static musl
build on Linux), checks it against a SHA-256 that is part of the package, and keeps the binary in your cache
directory. The hash comes from the package, not from the release it downloads, so a changed release archive is refused.
