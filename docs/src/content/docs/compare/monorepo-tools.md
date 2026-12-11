---
title: trimtest, Nx and Turborepo
description: "Nx affected and Turborepo run the tasks of the packages a change touches. trimtest selects test files inside them. How they differ and how to use both."
head:
  - tag: title
    content: "Affected tests without Nx: trimtest, Nx and Turborepo"
---

Nx and Turborepo decide which **tasks or packages** to run. trimtest decides which **test files** to run. Checked
against each project's documentation in December 2026.

| | trimtest | [Nx affected](https://nx.dev/docs/features/ci-features/affected) | [Turborepo `--affected`](https://turborepo.dev/docs/reference/run) |
|---|---|---|---|
| Unit of selection | test file | task | package (task inputs behind a [flag](https://turborepo.dev/docs/reference/configuration)) |
| Setup | none required | an Nx workspace | a Turborepo workspace |
| Also does | test selection only | builds, lint, caching, distributed runs | builds, lint, caching |

## When Nx or Turborepo is the better choice

You want to skip builds and lint as well as tests, cache task results, or share that cache across machines. trimtest
does none of that for builds.

## When trimtest is the better choice

- Your packages are large, so running all of a changed package's tests is still slow.
- Your repository mixes languages and you do not want to adopt a build system to get affected tests.

## Using both

A package's test task can call trimtest. Check the [monorepos guide](/guides/monorepos/) for how trimtest finds
projects, and make sure the task is not served from a cache that ignores the change you are testing.
