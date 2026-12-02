# trimtest for VS Code

A thin wrapper over the `trimtest` CLI. It shows which tests trimtest would run for your current diff and can run
them on save. It does no test selection itself: everything comes from `trimtest select --json`, `trimtest run` and
`trimtest explain`.

You need the `trimtest` binary installed (see https://trimtest.dev/start/install/).

## Features

- **Affected tests** view (activity bar): tests grouped by adapter, each with its primary reason; hover for every reason.
- **Status bar**: `N tests affected`, or `full run` when an adapter selected the whole project.
- **Warning item**: shown when a changed file is not known to affect any test (`unobserved`), an adapter selects
  everything, or the selection is uncertain. In those cases trimtest runs more, not fewer, tests.
- **Run on save** (off by default), debounced.

## Commands

| Command | What it does |
|---|---|
| `trimtest: Refresh affected tests` | runs `trimtest select --json` |
| `trimtest: Run affected tests` | runs `trimtest run` and shows output in the "trimtest" channel |
| `trimtest: Explain why a test is selected` | runs `trimtest explain <test>` |

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `trimtest.binaryPath` | `trimtest` | path to the binary |
| `trimtest.baseRef` | empty | git ref passed as `--base`; empty uses the recorded baseline |
| `trimtest.tier` | `auto` | `auto` or `static` (`--tier`) |
| `trimtest.runOnSave` | `false` | run affected tests after a save |
| `trimtest.runOnSaveDebounceMs` | `1000` | wait after the last save |

Exit code 3 from trimtest means the selection is uncertain; the extension shows the warning item and suggests
`trimtest run --full`. Exit code 2 (trimtest itself failed) is shown as an error with the first line of stderr.

## Develop

```bash
cd editors/vscode
npm install
npm run compile
npm test       # pure-module unit tests with node:test, no VS Code needed
```

Press F5 in VS Code with this folder open to launch an Extension Development Host. Logic lives in small modules
(`src/selection.ts`, `src/model.ts`, `src/cli.ts`); only `src/extension.ts` imports `vscode`.
