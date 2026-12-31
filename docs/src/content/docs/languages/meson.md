---
title: C and C++ with Meson
description: How trimtest selects tests for C and C++ projects built with Meson.
head:
  - tag: title
    content: "Run only affected C and C++ tests with Meson | trimtest"
---

trimtest selects tests of C and C++ projects from the static graph only (no recorded tier). The
[safety rules](/concepts/safety-rules/) apply: what it cannot trace runs more tests, never fewer.

## Detection and tests

Runner: `meson test`. A directory whose `meson.build` calls `project()` and declares at least one `test()` is a
project. Copies of dependencies under `subprojects/`, `vendor/` and `third_party/` are not.

trimtest reads the `meson.build` files itself, so it can select tests before anything is configured or compiled. It
follows variables, loops, `subdir()`, libraries, `declare_dependency()` and generated sources. It does not know your
options, compiler or system, so an `if` that asks about them counts every branch: a test depends on the sources it has in any configuration.

A test unit is a file:

| `test()` runs | Test unit |
|---|---|
| A program the project builds | its source that no other test program has, preferring one with `main` |
| A script, directly or through an interpreter | the script |
| Something else | the `meson.build` that declares it |

A test is selected when one of these changes:

- a source of its program, or of a library the program links;
- a file one of those includes, at any depth. An `#include` in an inactive `#if` counts, and one that no known include
  directory explains matches every file whose path ends in it;
- an input of a generated source, or a file named in its arguments.

These widen the selection to **every** test:

- a `meson.build`, an options file, a `.wrap` file or a vendored subproject;
- a file read while configuring (an input of `configure_file()` or `run_command()`), or a header forced with `-include`.

These make **one test** depend on every C and C++ file:

- it runs a script or an installed program, which may start anything the project builds;
- its sources are computed (for example from `run_command()`), which `trimtest select` reports;
- it includes a file through a macro (`#include HEADER`);
- its program is linked with code that starts processes or loads plugins (`execvp`, `popen`, `posix_spawn`, `dlopen` and similar).

Comment and spacing edits select nothing.

### Running

trimtest uses the build directory that is already set up: `build`, `builddir`, `_build`, or another directory of the project.
Set `TRIMTEST_MESON_BUILD_DIR` to choose one. When there is none, it runs `meson setup build` first, with default options.
A project that also has a `CMakeLists.txt` gets `builddir` instead, because `build` is where trimtest looks for CMake.
The selected tests run with one `meson test` command, which also builds what they need and nothing else.

To start Meson another way, set the launcher in `trimtest.toml`:

```toml
[runner]
meson = "xvfb-run meson"
```

A test that your build directory does not have, because its option is off or it is for another system, is selected but
does not run.

### What to expect

Selection is by file. Savings depend on how the tests are linked: in a project where each test compiles only the
sources it needs, most changes select a few tests. Where every test links one library, any change to that library selects them all.

## Not supported

- Plain Makefiles, Autotools, Bazel, and the Linux kernel's own tests (KUnit, kselftest).
- Recorded coverage and function-level selection for C and C++.
- `benchmark()` entries, which `meson test` does not run either.
