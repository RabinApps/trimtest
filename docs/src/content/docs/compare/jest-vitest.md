---
title: trimtest, Jest and Vitest
description: "Running only changed tests in JavaScript and TypeScript: jest --changedSince and vitest --changed compared with trimtest, and when the built-in flag is enough."
head:
  - tag: title
    content: "jest --changedSince and vitest --changed vs trimtest"
---

Jest and Vitest can already limit a run to what changed. Start there; add a tool when the flags stop being enough.
Checked against each project's documentation in December 2026.

```bash
jest --changedSince=main      # Jest: test files related to files changed since main
vitest run --changed main     # Vitest: the same idea, over its module graph
```

## When the built-in flag is enough

Your repository is a single Jest or Vitest project, tests reach code through ordinary imports, and you mostly want
a fast local loop. Nothing to install, and [Jest](https://jestjs.io/docs/cli) and
[Vitest](https://vitest.dev/guide/cli) resolve modules exactly as your tests do. Vitest also reruns everything when
its [`forceRerunTriggers`](https://vitest.dev/config/forcereruntriggers) files change.

## What trimtest adds

- **One command for several runners and languages:** Jest, Vitest, Playwright, Mocha, `node:test`, Bun and Deno,
  next to Python, Go, Rust and the rest.
- **Lockfile and config changes run everything** by default ([safety rules](/concepts/safety-rules/)).
- **Fixtures** loaded by name, directory or glob select the tests that read them.
- **Recorded coverage**, optionally, down to the functions each test file ran.
- **A reason for every selected test**, with `trimtest explain`.

## What it costs

A second tool that reads your configuration without executing it. A configuration it cannot read makes it run the
whole suite. See [JavaScript and TypeScript](/languages/javascript/) and the [limits](/trust/limits/).
