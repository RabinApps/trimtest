---
title: Limits
description: What trimtest cannot see, where it deliberately over-selects, and why a scheduled full run still matters.
---

trimtest is conservative, not omniscient. Know where it can be wrong or wasteful.

## Always keep a full run

Keep a scheduled full run (`trimtest run --full`) as a safety net. Selection is evidence-based, and some evidence
is weak: the static graph cannot see reflection, dependency injection, `eval`, macros, named Zig modules or
Playwright end-to-end links.

## Where it errs toward running more

- Hub modules: when one module imports everything, most changes reach most tests, so the static tier can select
  75–100% of a tightly coupled project.
- Name-based function matching (Python identifiers, JS function names) shares a verdict between same-named
  functions.
- Files coverage cannot vouch for (constants, statement-less files, macros, mocked or abstract classes) stay
  attached to every test that statically depends on them.
- Tests that start other processes run on any change.

## What it cannot see

- Access by string: `getattr(mod, "NAME")`, dynamic `require(variable)` without a recording.
- Behaviour driven by files it does not parse (databases, remote services, environment).
- Anything in a file type it does not track unless a test's source mentions the file name. Flutter assets declared in
  `pubspec.yaml` and `.arb` files are the exception: they run every test of the package.
- Playwright browser coverage sees only JavaScript that ran in Chromium pages. Backend and SSR code, stylesheets,
  markup a server renders, environment variables and `webServer` config are invisible to it, so a Playwright
  recording never replaces the static graph or `[map]` (it only adds files); route those through `[map]`.
  Web workers and service workers started by the page are not measured either, so such a spec depends on every
  project file. Scripts from a CDN or another origin are treated as third-party code and ignored.

## Granularity

File-level, except tests with a `--coverage` recording in Python, Jest/Vitest, Rust, Java, Kotlin, Go, Dart/Flutter and Swift
(function-level). Files with `#if` (Swift), build constraints, `//line` directives or cgo (Go), `part` directives (Dart) and files
that do not parse stay at file level.

## Platform

Linux, macOS and Windows are supported, and the soundness bench has been run on all three with zero misses (the
Windows sample is smaller). See the [Windows guide](/guides/windows/).

## Measuring it

The [soundness bench](/trust/soundness/) mutates real projects and counts misses. Zero misses so far is
encouraging, not a proof.
