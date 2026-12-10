# trimtest

Run only the tests a change can reach, across languages. When it cannot trace a change, it runs everything.

```bash
npm install --save-dev trimtest   # pins the version for the project
npx trimtest init
npx trimtest record --coverage    # run the suite once and learn what each test executes
npx trimtest run                  # run just the tests your change reaches
```

`npx trimtest` also works without installing. Prebuilt binaries cover Linux, macOS and Windows on x64 and arm64.
trimtest drives your project's own runner and coverage tools and installs none of them.

Documentation: <https://trimtest.dev>
