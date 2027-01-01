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
| Recorded tier | Jest and Vitest, function-level by name; Playwright (Chromium pages and the test worker), file-level, or by function where `by_function` says so; adds to the static graph |
| Runner prefix | `[runner] js`, `jest`, `vitest` or `playwright` (detected from lockfiles otherwise) |

## Install

Pin it in the project from npm: `npm install --save-dev --save-exact @trimtest/cli`, then run `npx trimtest`. See
[Install](/start/install/) for the other ways and for version pinning.

## Which files are tests

| Runner | Rule |
|---|---|
| Vitest | `test.include` and `test.exclude` of the config, for every entry of `test.projects` or `vitest.workspace.*`: objects, folders, globs and config files; `*.test.*` and `*.spec.*` when there is no `include` |
| Jest | `*.test.*`, `*.spec.*`, `__tests__/`, plus literal `testMatch` |
| Playwright | `testDir`, `testMatch` and `testIgnore` of each config, top level and per project |
| `node:test` | files that import `node:test`, or that a `node --test <paths>` script names; Node's naming rules only when a script runs bare `node --test` |
| Mocha, Bun, Deno, Cypress, WebdriverIO | their config's spec globs, else their naming conventions |
| tape | the files a package script gives to `tape` or `babel-tape-runner` |
| Plain `node` | see below |
| Claude Code plugins | `*.test.ts` and `*.test.tsx` files that import `claude-code/testing`, in a directory with `.claude-plugin/plugin.json` |

Some tests use no runner: `node tests/login.test.js` passes when it exits with 0. trimtest lists such a file, as
`node-script`, when a package script or a GitHub Actions workflow starts it and it is clearly a test:

- by its name (`login.test.js`, `login-test.js`), or
- by its place under `test/` or `tests/`, together with the script `test`, an import of Node's `assert`, or, for a
  `test:*` script and a workflow step, a `process.exit`.

Each test runs alone, with the same directory, variables, flags and arguments, and once for each way the test scripts
start it. Left out are commands that debug or update (`--inspect`, `--update`, `UPDATE_SNAPSHOTS=1`), a script with a chore
in its name (`test:reset-db`) unless the file is named as a test, and a file that belongs to a framework of the package
(it calls `describe` without declaring it).

When the started file is a runner that says which files it starts (`'tests/**/*.test.js'`), those are the tests. They run
from the directory of the script, or the runner's own with `cwd: __dirname`; other variables and flags the runner sets are
not carried over, nor are the `env:` blocks of a workflow. A runner that finds its files in another way is one test by
itself, which runs on every change to the project's files. Not listed: a script started with a shell variable, and a file
nothing starts.

`node:test` files need no `package.json`. Without one they run as `node --test <file>` from the repository root, when
they are at most `max_depth` directories deep.

Tests of a Claude Code plugin run with `claude plugin test <plugin>`, listed as `claude-plugin`. Claude Code loads the
whole plugin for every test and has no option for a single file, so a change to any file of a plugin selects that plugin's
tests and leaves those of the others out. A plugin inside another plugin runs on its own, and Claude Code also runs its tests
with the outer one. They run for any file, so they don't show that a file is tested: one that another project
may hold is still reported when no other test reaches it. Plugins in directories such as `fixtures` or `vendor`, and those deeper than `max_depth`, are not listed.
The command needs `claude` on the path, also in CI. To leave these tests out, set
`exclude_projects = ["claude-plugin@path/to/plugin"]`.

Configs are read, never executed. For Vitest, `include` in `coverage`, `deps` or `optimizeDeps` is not a test glob.
`vitest.config.*` wins over `vite.config.*`. In a Vite+ project, tests import `vite-plus/test` and run with `vp test`.

A Vitest config may be built from other files. trimtest follows:

- **Projects named by a string**: a folder or glob (`"packages/*"`), or a config file (`"./vitest.unit.config.ts"`). A
  folder without a config is a project with Vitest's defaults.
- **`mergeConfig(base, {..})`** from `vite` or `vitest/config`, where `base` is the default export of a file imported by
  relative path, and `extends: "./other.config.ts"` in a project. Lists such as `include` add up, as they do in Vite.

The setup files and aliases of those files count for every test of the project, and a change to one of the files runs the
whole suite.

When anything that decides which tests run needs evaluation (a spread, a function call, a base config from a package, a
named import, an extglob such as `@(a|b)`), trimtest warns, lists every `*.test.*` and `*.spec.*` file, reports
the selection as uncertain and runs the whole Vitest suite on any change it tracks. The same goes for a config that
is built from other files and sets `includeSource`, a `root` of its own in a member's config, or setup files that cannot
be read. A config that changes its object
after declaring it (also through an alias or destructuring), or uses string escapes, counts as unreadable too, and so
does a value named by a constant that a config function shadows.

When the `test` script in `package.json`, or a script that it starts, runs Vitest again with another config
(`vitest run --config vite.shared.config.ts`), that config is a runner of its own: `vitest@app#shared`. It has the tests that
its config includes, and its own aliases and setup files. A test that two configs include runs with both, as it does in
`npm test`. A config that only other scripts name
(`test:integration`) is not read, as such tests often need a database or a browser. trimtest warns when it can't read the config.
In a workspace whose root has a Vitest project, only the root's `test` script counts.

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

## Tests that bundle code

A test that calls a bundler (esbuild, Rollup, Rolldown, Vite, webpack, Rspack, Parcel, tsup, tsdown and others) depends on
every file of the project, like a test that starts a process. The files in the bundle are named by a path, by a string of
code or by a package's build output, so neither the imports nor a recording can tell which ones they are. The rule holds
for a helper that bundles, too. An import that is not used, a type, and functions that only work on their arguments
(esbuild's `transform`, Vite's `normalizePath`) do not count.

trimtest does not build anything: if such a test bundles build output, build before you run the selected tests.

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

`trimtest check` and `trimtest detect` point out a config with a `webServer` or a `baseURL` whose specs have neither a rule
nor a recording, and print a `[map]` block to start from.

When `webServer.command` plainly names a script (`node server.js`, `tsx api/main.ts`, or a `package.json` script that
leads to one), every spec of the config depends on that script and what it imports. Files the server only reads (`public/`)
still need a rule or a recording, and so does a command behind a `cd`, a workspace flag or a tool such as `next dev`.

Each spec speaks only for itself. When a spec reaches a changed app file (it imports a helper from it, or it starts a
process and so depends on every file), trimtest still reports the file as [unobserved](/concepts/safety-rules/#unobserved-changes)
if another spec was not selected and may use it. A `[map]` rule for the file or a valid recording of that spec settles
it. Specs, and helpers in a test folder that holds specs (`tests`, `e2e`, `web-e2e`, `cypress`, ...), are not app files
and are never reported this way.

### Recorded tier (Chromium)

`record --coverage` runs each spec file alone (`--workers=1`) with a small trimtest hook loaded into the
Playwright worker (through `NODE_OPTIONS`, so your config is never replaced). The hook starts Chromium's
precise JavaScript coverage on every page of every context, and when the page or context closes it writes the scripts
that ran, those of documents the page has left since included. trimtest maps those scripts to repository files: inline and
`.map` source maps are read, and `webpack://`, `webpack-internal://`, `turbopack://`, `/@fs/` and
`/src/x.ts?t=...` style URLs are rewritten to repo-relative paths. The hook also measures the worker itself, so a spec
that never opens a page (an API or database test) is recorded too. Selection is file-level unless you set
[`by_function`](#one-import-loads-the-whole-package).

A recording only ever **adds** to what the static graph and `[map]` already say. The recording of a spec
is the files its pages and its worker executed plus everything the spec statically depends on, so:

- A script the page never loaded does not select the spec (editing `public/unused.js`), while one it ran does.
- Backend and SSR code, CSS, HTML and environment or `webServer` config are invisible to both. Static edges and your
  `[map]` rules keep selecting the spec exactly as before. A loaded HTML document is recorded as a file the spec used.
- A first-party script that cannot be traced to a repository file (a bundle with no source map, a `blob:` or
  `data:` script) makes the spec depend on every file of the project, and so do shared and service workers the
  page started. The scripts that web workers load are recorded, each as a whole file. A worker that ends before
  trimtest could listen to it makes the spec depend on every file too.
- When a spec also runs in Firefox or WebKit (the coverage API is Chromium-only), what its Chromium pages ran is recorded.
  Such a recording only adds: it does not show that the spec uses no other file, and `by_function` does not apply to it.
- A spec is left on the static graph when none of its pages is Chromium, when it calls `page.coverage.startJSCoverage` itself, or when collecting
  fails, including a popup the app closes by itself (`window.close()`) before the spec ends.

Source maps are only as good as your dev server or build: use the dev server (Vite, webpack, Next) or build with
`sourcemap: true`. If a source map's `sources` name a file that is not in the repository, the script counts as
untraceable. `sourceMappingURL`s that point at an http server are fetched while the web server is still up.

#### One import loads the whole package

Specs often import a shared package through its index (`export * from './currency'`). Loading the index loads every
file behind it, so any edit in the package selects every spec. A recording knows which functions a spec really ran, in
its worker and in the browser. trimtest uses that only for files you name, because it cannot see what your *server* runs
while the spec talks to it:

```toml
[playwright]
by_function = ["packages/shared/src/**"]
```

Record again after setting it. An edit to `minorUnits` in `packages/shared/src/currency.ts` then selects the specs that
ran `minorUnits`. Everything uncertain still counts as run: code outside functions, a function that code which ran
mentions by name (`page.evaluate(readTitle)`), files a page had loaded before it reloaded or went to another page
(Chromium no longer says what ran there), and files whose function names are not known, such as those in a minified
bundle. Record against a dev server or an unminified build to get names from the browser.

**If a server runs a matching file too, link it to its specs with `[map]`.** Otherwise an edit to a function that only
the server runs selects no recorded spec. The same goes for files that only a server or another program reads as text:
globs in configs that never ran in the worker or the browser (`tsconfig.json`, `vitest.config.ts`) do not count for
them. A spec that reads a matching file as text is selected when the path in the code ends in an extension
(`` readFileSync(`shared/${name}.ts`) ``); link one that builds the whole name at run time. Together with `stop_at` on the same files, the static imports are cut and what
the specs ran is kept.

## Things to know

- A `node:test` full run names every test file, so it does not pick up other runners' files.
- A file under a Playwright `testDir` that declares its tests with `node:test`, `bun:test` or `Deno.test` belongs to
  that runner, not to Playwright, which finds no tests in it. If a Playwright config matches only such files, there is
  no Playwright project to report. A full run still starts a plain `playwright test`, which loads every file its
  `testMatch` names; add those files to `testIgnore` to keep Playwright from loading them.
- A lockfile or build config change forces a full run of that project.
- `.vue`, `.svelte` and `.astro` files are tracked; their script blocks are parsed for imports.
