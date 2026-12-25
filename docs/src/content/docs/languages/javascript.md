---
title: JavaScript and TypeScript
description: How trimtest handles Jest, Vitest and Playwright, tsconfig paths, workspaces and package exports.
head:
  - tag: title
    content: "Run only affected Jest and Vitest tests | trimtest"
---

| | |
|---|---|
| Runners | Jest, Vitest, Playwright |
| Static graph | `import`, `require`, `import()`, `jest.mock`, tsconfig `paths`, barrel files |
| Recorded tier | Jest and Vitest, function-level by name; Playwright (Chromium), file-level, adds to the static graph |
| Runner prefix | `[runner] js`, `jest`, `vitest` or `playwright` (detected from lockfiles otherwise) |

## Install

Pin it in the project from npm: `npm install --save-dev --save-exact @trimtest/cli`, then run `npx trimtest`. See
[Install](/start/install/) for the other ways and for version pinning.

## Which files are tests

| Runner | Rule |
|---|---|
| Vitest | `test.include` and `test.exclude` of the config, including `test.projects` and `vitest.workspace.*` objects; `*.test.*` and `*.spec.*` when there is no `include` |
| Jest | `*.test.*`, `*.spec.*`, `__tests__/`, plus literal `testMatch` |
| Playwright | `testDir`, `testMatch` and `testIgnore` of each config, top level and per project |
| `node:test` | files that import `node:test`, or that a `node --test <paths>` script names; Node's naming rules only when a script runs bare `node --test` |
| Mocha, Bun, Deno, Cypress, WebdriverIO | their config's spec globs, else their naming conventions |

Configs are read, never executed. For Vitest, `include` in `coverage`, `deps` or `optimizeDeps` is not a test glob.
`vitest.config.*` wins over `vite.config.*`. When the include needs evaluation (a spread, a variable, a
`mergeConfig`, a project given as a file path) trimtest warns, lists every `*.test.*` and `*.spec.*` file, reports
the selection as uncertain and runs the whole Vitest suite on any change it tracks. A config that changes its object
after declaring it (also through an alias or destructuring), or uses string escapes, counts as unreadable too, and so
does a value named by a constant that a config function shadows. A second Vitest config that you run with `-c` is not read.

## Static graph

Beyond plain imports, trimtest follows tsconfig `paths`, barrel re-exports, npm/pnpm/yarn **workspace packages**
(by package name, including the `exports` map with its `./sub` keys and `*` patterns), and `package.json`
`imports` aliases such as `#internal/*`.

It also follows what leaves the project:

- **Relative imports into another project** (`../../web/src/result.tsx`), without a workspace. The imported file, and all
  that it imports by relative path, count for the tests of the importing project. Aliases inside the other project are
  not followed.
- **Source files that a test reads as text**, such as a check that every message in `src/**/*.tsx` is translated. A path
  counts in a file that calls `readFile` or a function like it. A glob counts anywhere, so it can be an argument for a
  helper. A path made of variables only is not seen: link it with `[map]`.
- **The Worker** that a test loads with `cloudflare:test`: `main` in `wrangler.jsonc`, `wrangler.json` or
  `wrangler.toml`.

## Recording

`record --coverage` sets `NODE_V8_COVERAGE` and runs each test file alone. Node children inherit it, so tests that
spawn Node processes are measured normally. Vitest runs with `--pool=threads` because forked workers are killed
before they flush coverage. Selection is [function-level by name](/concepts/function-level/). Verified on Vitest 2
and Jest 29.

If your config overrides the pool (Vitest `poolMatchGlobs`, for example) the recording is not trusted and those
tests use the static graph.

## Playwright

Every `playwright.config.*` and `playwright.<name>.config.*` is its own adapter, in workspace members too:
`playwright@apps/web` for the default config and `playwright@apps/web#local` for `playwright.local.config.ts`,
which `run` executes with `-c playwright.local.config.ts`. There is nothing to configure: `testDir` is read from
each config, relative to the config's directory. A selected spec runs, so CI needs whatever each config needs (a
database, a production build). To run only some, pass `--project`.

If `testDir`, `testMatch` or `projects` cannot be read without running the config, or a config matches no file,
trimtest says so, reports the selection as uncertain and runs that whole config on any change it tracks.

Playwright tests are selected from the static graph, and file paths are regex-escaped when passed to the runner
(so `e2e/[id].spec.ts` works). E2E suites usually have no import link to the code under test: map them yourself
in [`trimtest.toml`](/reference/config/):

```toml
[map]
"api/**" = ["web/e2e/**"]
```

### Recorded tier (Chromium)

`record --coverage` runs each spec file alone (`--workers=1`) with a small trimtest hook loaded into the
Playwright worker (through `NODE_OPTIONS`, so your config is never replaced). The hook starts Chromium's
`page.coverage.startJSCoverage({ resetOnNavigation: false })` on every page of every context, and when the page
or context closes it writes the scripts that ran. trimtest maps those scripts to repository files: inline and
`.map` source maps are read, and `webpack://`, `webpack-internal://`, `turbopack://`, `/@fs/` and
`/src/x.ts?t=...` style URLs are rewritten to repo-relative paths. Selection is file-level.

Browser coverage only ever **adds** to what the static graph and `[map]` already say. The recording of a spec
is the files its pages executed plus everything the spec statically depends on, so:

- A script the page never loaded does not select the spec (editing `public/unused.js`), while one it ran does.
- Node-side code the spec imports (page objects, fixtures, helpers), backend and SSR code, CSS, HTML and
  environment or `webServer` config are invisible to browser coverage. Their static edges and your `[map]`
  rules keep selecting the spec exactly as before. A loaded HTML document is recorded as a file the spec used.
- A first-party script that cannot be traced to a repository file (a bundle with no source map, a `blob:` or
  `data:` script) makes the spec depend on every file of the project, and so do web or service workers the
  page started (their scripts are not part of the page's measurement).
- A spec is left on the static graph when it never opens a page, when any of its projects is not Chromium (the
  coverage API is Chromium-only), when it calls `page.coverage.startJSCoverage` itself, or when collecting
  fails, including a popup the app closes by itself (`window.close()`) before the spec ends.

Source maps are only as good as your dev server or build: use the dev server (Vite, webpack, Next) or build with
`sourcemap: true`. If a source map's `sources` name a file that is not in the repository, the script counts as
untraceable. `sourceMappingURL`s that point at an http server are fetched while the web server is still up.

## Things to know

- A `node:test` full run names every test file, so it does not pick up other runners' files.
- A file under a Playwright `testDir` that declares its tests with `node:test`, `bun:test` or `Deno.test` belongs to
  that runner, not to Playwright, which finds no tests in it. If a Playwright config matches only such files, there is
  no Playwright project to report. A full run still starts a plain `playwright test`, which loads every file its
  `testMatch` names; add those files to `testIgnore` to keep Playwright from loading them.
- A lockfile or build config change forces a full run of that project.
- `.vue`, `.svelte` and `.astro` files are tracked; their script blocks are parsed for imports.
