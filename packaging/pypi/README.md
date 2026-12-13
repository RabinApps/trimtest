# trimtest

Run only the tests affected by your code changes: test impact analysis for pytest, Jest, Vitest, Playwright, Mocha,
cargo test, go test, Gradle, Maven, SwiftPM, Dart and Flutter, Zig, RSpec, PHPUnit, dotnet test, mix test and more.
When it cannot trace a change, it runs everything. A
changed file that no test is known to reach is different: by default it is listed in a warning and selects no tests.
Set `on_unobserved = "full"` in `trimtest.toml`, or pass `--strict`, to run everything for it.

```bash
uv add --dev trimtest              # or: pip install trimtest
uv run trimtest init
uv run trimtest record --coverage  # run the suite once and learn what each test executes
uv run trimtest run                # run just the tests your change reaches
```

With pip, drop the `uv run`. To try it without installing, run `uvx trimtest`.

The package holds the prebuilt `trimtest` binary for Linux, macOS and Windows on x86_64 and arm64; it adds no Python
module and no dependencies. trimtest drives your project's own runner and coverage tools and installs none of them, so
install it in the environment that has `pytest` (and `coverage` for recording).

## Links

- Documentation: <https://trimtest.dev>
- Source: <https://github.com/RabinApps/trimtest>
- Issues: <https://github.com/RabinApps/trimtest/issues>
- Support the project: <https://trimtest.dev/project/support/>

Sponsored by [SupDesk](https://supdesk.app), the feedback and support console for solo founders, devs and small teams.
