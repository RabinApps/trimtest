---
title: "trimfuzz.toml"
description: "Configure trimfuzz for a command-line program: inputs, seeds, limits, and what counts as a failure."
head:
  - tag: title
    content: "trimfuzz.toml | trimfuzz"
---

This page is generated from the [trimfuzz README](https://github.com/RabinApps/trimtest/blob/main/trimfuzz/README.md). New to trimfuzz? Start with the [overview](/trimfuzz/overview/).

```toml
[limits]                 # these are the defaults
timeout = 10             # seconds until a run counts as a hang
memory_mb = 2048
runs_per_second = 500
max_input = 262144       # bytes

[[target]]
name = "convert"
command = ["target/release/mytool", "convert", "{input}"]
input = "file"
seeds = ["examples/*.csv"]
```

A path in it is relative to the config file. Each `[[target]]` can have:

| Key | Meaning |
|---|---|
| `name`, `command` | Required. `{input}` in the command stands for the input file or the arguments |
| `input` | Required. `stdin`, `file`, `args` (one argument for each line) or `env` |
| `file` | Where the input file goes, in the program's folder. For `file` |
| `variable` | The environment variable. For `env` |
| `seeds` | Example inputs, as globs. They matter more than anything else here |
| `dictionary` | Words that mean something to the program |
| `folder` | A folder to run in. The program gets a temporary copy |
| `setup` | Commands that prepare that copy, as lists of words |
| `fresh` | `true` gives every run a new copy. Slower |
| `env` | Environment variables to set |
| `ok_exit` | Exit codes that are fine. Any other is then a failure |
| `fail_output` | Regular expressions for output that means a failure |
| `limits` | Limits that differ from the general ones |

## What counts as a failure

- A crash: a signal, or an exception on Windows.
- An error the program did not handle: a panic in Rust or Go, or an uncaught exception in Python, JavaScript or Java.
- A report from a sanitizer, such as AddressSanitizer.
- A hang, or too much memory. These are run again alone first, because a busy computer can look the same.
- What `ok_exit` and `fail_output` say. An error message and an ordinary exit code are not failures by themselves.
