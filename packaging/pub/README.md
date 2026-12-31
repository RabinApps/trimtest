# trimtest

Run only the tests affected by your code changes: test impact analysis for Dart and Flutter, pytest, Jest, Vitest,
Playwright, Mocha, cargo test, go test, Gradle, Maven, SwiftPM, CTest, Meson, Zig, RSpec, PHPUnit, dotnet test,
mix test and more. When it cannot trace a change, it runs everything. A changed file that no test is known to reach
is different: by default it is listed in a warning and selects no tests. Set `on_unobserved = "full"` in
`trimtest.toml`, or pass `--strict`, to run everything for it.

Pin it in a Dart or Flutter project:

```bash
dart pub add --dev trimtest
dart run trimtest init
dart run trimtest run       # run just the tests your change reaches
```

Or install the `trimtest` command for yourself:

```bash
dart pub global activate trimtest
trimtest --version
```

That needs pub's `bin` directory on your `PATH`; `dart pub global activate` says so if it is not.

## What it downloads

This package is a launcher. The first run downloads the prebuilt binary of the same version from the
[GitHub release](https://github.com/RabinApps/trimtest/releases), checks it against the SHA-256 built into the
package, and caches it. Linux (static musl), macOS and Windows on x64 and arm64 are covered. It unpacks with the
system `tar`.

| Variable | Effect |
|---|---|
| `TRIMTEST_CACHE_DIR` | Where the binary is cached. By default `trimtest/pub` in your user cache directory. |
| `TRIMTEST_BASE_URL` | Where to download the archive from, for a mirror. The checksum is still checked. |

trimtest drives your project's own runner and coverage tools and installs none of them.

## Links

- Documentation: <https://trimtest.dev>
- Source: <https://github.com/RabinApps/trimtest>
- Issues: <https://github.com/RabinApps/trimtest/issues>
- Support the project: <https://trimtest.dev/project/support/>

Sponsored by [SupDesk](https://supdesk.app), the feedback and support console for solo founders, devs and small teams.
