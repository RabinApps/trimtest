# @trimtest/cli

Run only the tests affected by your code changes: test impact analysis for pytest, Jest, Vitest, Playwright, Mocha,
cargo test, go test, Gradle, Maven, SwiftPM, Dart and Flutter, Zig, RSpec, PHPUnit, dotnet test, mix test and more.
When it cannot trace a change, it runs everything. A
changed file that no test is known to reach is different: by default it is listed in a warning and selects no tests.
Set `on_unobserved = "full"` in `trimtest.toml`, or pass `--strict`, to run everything for it.

```bash
npm install --save-dev --save-exact @trimtest/cli   # pins the version for the project
npx trimtest init
npx trimtest record --coverage    # run the suite once and learn what each test executes
npx trimtest run                  # run just the tests your change reaches
```

The command it installs is `trimtest`. To try it without installing, run `npx @trimtest/cli`; the package name
matters there, because there is no npm package called `trimtest`. Prebuilt binaries cover Linux, macOS and Windows on x64 and arm64.
trimtest drives your project's own runner and coverage tools and installs none of them.

Documentation: <https://trimtest.dev>
