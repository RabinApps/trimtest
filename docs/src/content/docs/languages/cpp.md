---
title: C and C++ with CMake
description: How trimtest selects CTest tests in C and C++ projects built with CMake, and what it needs from the build directory.
head:
  - tag: title
    content: "Run only affected C and C++ tests with CTest | trimtest"
---

trimtest selects the tests of C and C++ projects that are built with CMake and register their tests with CTest:
GoogleTest, Catch2, doctest, plain programs and scripts. Selection uses the static graph only (no recorded tier). The
[safety rules](/concepts/safety-rules/) apply: what it cannot trace runs more tests, never fewer.

Support is experimental. Projects built with Meson have [their own page](/languages/meson/), and so does
[Bazel](/languages/others/#bazel). GN, plain Makefiles and Visual Studio projects without CMake are not covered.

## Configure first

What a test is built from is written nowhere in the source tree, so trimtest asks CMake. It needs a configured build
directory, and does not create one:

```bash
cmake -S . -B build
trimtest select --base origin/main
trimtest run --base origin/main     # builds the selected programs, then runs them with ctest
```

It uses `build`, or another configured directory of this project it finds. Name it when there are several:

```toml
[cmake]
build_dir = "out/debug"
```

Without a configured directory every test runs, and the output says why. CMake 3.20 or newer is needed.

When a CMake file changed since the last configuration, or there is a new source file, trimtest runs `cmake <build dir>`
again, as your build tool would. This also happens in `trimtest select`. In CI, keep the build directory in a cache:
without earlier objects, the selected programs and all their libraries are compiled from nothing.

## What selects what

The unit is a **test program**, shown as the source file named like it. `run` builds only the selected programs and
calls `ctest -R` with the tests they registered. A build that fails fails the run.

| Change | What is selected |
|---|---|
| A source file | every test program that CMake links it into, also through libraries |
| A header | every program with a source that includes it, directly or through other headers |
| An input of a generated file (`add_custom_command`) | the programs that use the generated file |
| A file named in the code, or in a test's arguments, environment or `REQUIRED_FILES` | the programs or tests that name it |
| A program that another test starts, or a CTest fixture | the tests that use it too |
| Only comments or spacing | nothing |
| `CMakeLists.txt`, `*.cmake`, presets, `vcpkg.json`, `conanfile.*` | everything |

An `#include` counts even in an `#if` branch that is not compiled. A test that runs a script, and not a program of the
project, may use anything, so every change selects it.

## What it cannot see

- One program that holds all tests is one unit: any change to it runs all of it. Projects built as many small test
  programs gain the most, and a change to a library that every program links runs every program.
- A file opened at run time through a name that is put together by the program is not known. Name it in
  `REQUIRED_FILES`, or link it with [`[map]`](/reference/config/).
- A plugin that a program loads at run time (`dlopen`) counts only when the program's target depends on it
  (`add_dependencies`).
- Generated files are traced with the Ninja and Makefile generators. With other generators (Visual Studio, Xcode), a
  program that uses generated files is selected by every change.
- A generated file that was not built yet hides what it includes, so its programs are selected by every change until
  you build once.
- Projects in `third_party`, `vendor`, `external`, `deps` and similar directories are not detected as projects.
