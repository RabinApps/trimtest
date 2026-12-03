---
title: Editor integration
description: See which tests trimtest would run for your current diff inside VS Code, and run them on save.
---

The VS Code extension in `editors/vscode/` is a thin wrapper over the CLI. It adds no selection logic of its own, so
what the editor shows is exactly what `trimtest select` and `trimtest run` do.

## What it shows

- An **Affected tests** view grouped by adapter. Each test shows its primary reason; the tooltip lists every reason
  (the same list `trimtest explain` prints).
- A status bar item: `N tests affected`, or `full run` when an adapter selected the whole project.
- A warning item when `unobserved` is non-empty, an adapter's `full` is set, or the selection is uncertain. In those
  cases trimtest runs more tests, never fewer; see [safety rules](/concepts/safety-rules/).

## Install

The extension is not published to a marketplace. Build it from the repository:

```bash
cd editors/vscode
npm install
npm run compile
```

Open the folder in VS Code and press F5 to launch an Extension Development Host. Install the `trimtest` binary first
([install](/start/install/)).

## Commands

| Command | CLI call |
|---|---|
| `trimtest: Refresh affected tests` | `trimtest --root <workspace> select --json` |
| `trimtest: Run affected tests` | `trimtest --root <workspace> run` |
| `trimtest: Explain why a test is selected` | `trimtest --root <workspace> explain <test>` |

Commands run without a shell, with the workspace folder as `--root`.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `trimtest.binaryPath` | `trimtest` | path to the binary |
| `trimtest.baseRef` | empty | passed as `--base`; empty uses the recorded baseline |
| `trimtest.tier` | `auto` | `auto` or `static`, passed as `--tier` |
| `trimtest.runOnSave` | `false` | run the affected tests after a save |
| `trimtest.runOnSaveDebounceMs` | `1000` | wait after the last save before running |

## Exit codes

The extension follows [exit codes](/reference/exit-codes/): `3` (uncertain) raises the warning item and suggests
`trimtest run --full`; `2` (trimtest itself failed) is shown as an error with the first line of stderr; a missing
binary prompts you to install it or set `trimtest.binaryPath`.

The data comes from [`select --json`](/reference/json-output/).
