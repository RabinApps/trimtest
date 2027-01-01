---
title: Monorepos
description: How trimtest finds projects in a monorepo, how nested projects and workspace members work, and how to override detection.
head:
  - tag: title
    content: "Monorepo test selection | trimtest"
---

trimtest walks the repository for project markers (a `pyproject.toml`, `package.json`, `Cargo.toml`, `go.mod`,
`pubspec.yaml`, `Package.swift`, `build.zig`, `CMakeLists.txt`, `meson.build`, `pom.xml`, `build.gradle*`, ...) and treats each as a project with
its own adapter, runner and baseline.

```bash
trimtest detect      # which projects were found, and how many tests each tracks
trimtest check       # validate trimtest.toml and list what would be detected
```

## Nested projects and workspace members

A project nested under another is its own project **unless** it is a workspace member of it: npm, pnpm and yarn
workspaces, `go.work` and `replace`, uv and PDM workspaces, and Cargo and Gradle or Maven modules. Members are part
of their parent, so a change in one member can select tests in another.

Two separate projects can also use each other by a path, such as `core = { path = "../core" }` in a `pyproject.toml` or a
`Cargo.toml`. A change in `core` then runs every test of the project built from it, also through a third project. This
covers Python, Rust, JavaScript (`file:` and `link:`), PHP (Composer `path` repositories), Ruby (Gemfile), Gradle
(`includeBuild`), Swift, Elixir and Zig. Go, Dart and .NET follow the import into the other project instead, and select
only the tests that reach it. The test files and the documentation of `core` do not count.

A project with no tests runs no commands, so a nested example package does not make a runner fail with "no tests ran".

Workspace members that have their own Playwright config are detected as Playwright projects of their own; see
[JavaScript and TypeScript](/languages/javascript/#playwright).

A changed file counts as unobserved only when no test in any project reaches it. With `--project`, a file that only
a project you did not select reaches or owns is not reported, since that project's own run covers it; a file no
project owns or reaches still is.

## Controlling detection

```toml
# trimtest.toml
max_depth = 8                      # how deep project markers are searched (default 6)
ignore = ["vendor/**", "examples/**"]
exclude_projects = ["gradle@android"]   # leave out projects by the names `trimtest detect` prints

[[project]]                        # force a project the markers cannot find
kind = "python"
dir = "svc"
```

`ignore` alone keeps a project in the list with 0 files when its folder holds a marker; `exclude_projects` removes it
from every command, and its tests never run. See
[the `exclude_projects` key](/reference/config/#the-exclude_projects-key).

Use `tests = [globs]` to add files that are tests but do not follow the runner's naming convention, and
`import_roots = [dirs]` for extra Python import roots.

## Suites with no import link

End-to-end suites often depend on code they never import. Map the changed paths to the tests yourself:

```toml
[map]
"api/**" = ["web/e2e/**"]
```

## Running one part

```bash
trimtest run --project pytest@api
```
