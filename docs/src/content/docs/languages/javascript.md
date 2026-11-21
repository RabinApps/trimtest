---
title: JavaScript and TypeScript
description: How trimtest handles Jest, Vitest and Playwright, tsconfig paths, workspaces and package exports.
---

| | |
|---|---|
| Runners | Jest, Vitest, Playwright |
| Static graph | `import`, `require`, `import()`, `jest.mock`, tsconfig `paths`, barrel files |
| Recorded tier | Jest and Vitest, function-level by name; none for Playwright |
| Runner prefix | `[runner] js`, `jest`, `vitest` or `playwright` (detected from lockfiles otherwise) |

## Static graph

Beyond plain imports, trimtest follows tsconfig `paths`, barrel re-exports, npm/pnpm/yarn **workspace packages**
(by package name, including the `exports` map with its `./sub` keys and `*` patterns), and `package.json`
`imports` aliases such as `#internal/*`.

## Recording

`record --coverage` sets `NODE_V8_COVERAGE` and runs each test file alone. Node children inherit it, so tests that
spawn Node processes are measured normally. Vitest runs with `--pool=threads` because forked workers are killed
before they flush coverage. Selection is [function-level by name](/concepts/function-level/). Verified on Vitest 2
and Jest 29.

If your config overrides the pool (Vitest `poolMatchGlobs`, for example) the recording is not trusted and those
tests use the static graph.

## Playwright

Playwright tests are selected from the static graph, and file paths are regex-escaped when passed to the runner
(so `e2e/[id].spec.ts` works). E2E suites usually have no import link to the code under test: map them yourself
in [`trimtest.toml`](/reference/config/):

```toml
[map]
"api/**" = ["web/e2e/**"]
```

There is no recorded tier for Playwright.

## Things to know

- A lockfile or build config change forces a full run of that project.
- `.vue`, `.svelte` and `.astro` files are tracked; their script blocks are parsed for imports.
