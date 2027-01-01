---
title: "Rust fuzz targets"
description: "Run the cargo-fuzz targets that a Rust project already has with trimfuzz: config, options and limits."
head:
  - tag: title
    content: "Rust fuzz targets | trimfuzz"
---

This page is generated from the [trimfuzz README](https://github.com/RabinApps/trimtest/blob/main/trimfuzz/README.md). New to trimfuzz? Start with the [overview](/trimfuzz/overview/).

trimfuzz runs the fuzz targets that a Rust project already has. libFuzzer, inside each target, sees which code an input
reaches, so this looks deeper than running a program. `trimfuzz discover` without a program finds the fuzz crates.

```toml
[[cargo_fuzz]]
name = "parsers"
folder = "fuzz"
seeds = ["fuzz/seeds/{target}/*"]
```

Each fuzz target becomes a target of its own: `trimfuzz fuzz parsers` runs them all, and `trimfuzz fuzz parsers-json` runs
the one called `json`. It needs a nightly Rust and cargo-fuzz (tested with 0.13.2):

```sh
rustup toolchain install nightly
cargo install cargo-fuzz --version 0.13.2 --locked
```

| Key | Meaning |
|---|---|
| `name` | Required. The start of each target's name |
| `folder` | The folder of the fuzz crate, `fuzz` when not given |
| `targets` | The fuzz targets to run. All in the crate's `[[bin]]` tables when not given |
| `toolchain` | `nightly` when not given. Name a date, such as `nightly-2026-06-01`, for the same compiler every time |
| `sanitizer` | `address`, or `none`, which is faster and sees fewer bugs |
| `features` | Cargo features of the fuzz crate |
| `seeds` | Example inputs, as globs. `{target}` stands for the name of the fuzz target |
| `dictionary` | A dictionary file in libFuzzer's format. It can hold `{target}` too |
| `limits` | `timeout` (in whole seconds), `memory_mb` and `max_input` that differ from the general ones |

- libFuzzer ends at its first failure. trimfuzz saves it, takes its input out of the way, and starts again until the time is up.
- The crate's own `corpus/<target>` and `artifacts/<target>` are used as examples, and never changed. What trimfuzz learns and
  builds is in `.trimfuzz/`, so the first build takes a while and some disk space.
- `--jobs` starts that many processes for each target, each with its own memory limit.

Its limits:

- `runs_per_second` does not apply, and inputs are not logged: libFuzzer tries many thousands each second. Every input that
  fails is saved.
- All stack overflows of a target count as one failure, as hangs and memory failures do.
- A bug that is easy to reach takes time from the search for others. A target that fails on the empty input cannot go on at all.
- The place of a memory error comes from `llvm-symbolizer` or `addr2line`. With neither installed, or without a sanitizer, all
  errors of one sort count as one failure. A panic always has its place.
- With `sanitizer = "none"`, a stack overflow ends the run with an error, because libFuzzer cannot save its input then.
- Targets run in an empty temporary folder, so one that reads files by a relative path will not find them.
- Tested on Linux only.
