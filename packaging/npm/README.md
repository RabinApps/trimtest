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
On macOS and Linux, installing with npm runs a script that makes `trimtest` the native binary itself. If the script
does not run (`--ignore-scripts`, a blocked install script, pnpm, Yarn or Bun), the command is a small Node launcher
instead. It works the same, except under `nohup`: Node cannot keep SIGHUP ignored, so a hangup still stops the run.
`nohup npx trimtest` has the same limit because `npx` is Node too: where the script ran, use
`nohup node_modules/.bin/trimtest` instead.

trimtest drives your project's own runner and coverage tools and installs none of them.

## Links

- Documentation: <https://trimtest.dev>
- Source: <https://github.com/RabinApps/trimtest>
- Issues: <https://github.com/RabinApps/trimtest/issues>
- Support the project: <https://trimtest.dev/project/support/>

Sponsored by [SupDesk](https://supdesk.app), the feedback and support console for solo founders, devs and small teams.
