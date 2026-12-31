# trimfuzz

Finds crashes, hangs and runaway memory in your own programs. It sends them varied and broken input, saves what makes
them fail, and gives you a command to run each failure again.

One tool for every repository: a repository needs only a `trimfuzz.toml`. This first version fuzzes command-line programs.
APIs, SQL, websites and mobile apps are planned in [issue 178](https://github.com/RabinApps/trimtest/issues/178).

It is not published. Use it only on software that you own or may test.

## Install

```sh
cargo install --git https://github.com/RabinApps/trimtest --rev <commit> --locked trimfuzz
```

## Use

```sh
trimfuzz discover ./target/release/mytool   # reads --help and prints config to start from
trimfuzz fuzz --time 60                     # every target, 60 seconds each
trimfuzz replay mytool hang-95e8a120        # run one failure again
trimfuzz minimize mytool hang-95e8a120      # make its input smaller
trimfuzz report --json                      # every saved failure
```

`fuzz` exits with 0 when nothing failed, 1 when something did, and 2 when trimfuzz itself could not go on. `replay` does the
same, and without a failure's name it runs all those of the target. Everything is kept in `.trimfuzz/` beside the config.

## trimfuzz.toml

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

A path in it is relative to the config file. Each target can have:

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

## Projects with cargo-fuzz targets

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

## What counts as a failure

- A crash: a signal, or an exception on Windows.
- An error the program did not handle: a panic in Rust or Go, or an uncaught exception in Python, JavaScript or Java.
- A report from a sanitizer, such as AddressSanitizer.
- A hang, or too much memory. These are run again alone first, because a busy computer can look the same.
- What `ok_exit` and `fail_output` say. An error message and an ordinary exit code are not failures by themselves.

## Safety

- Only programs in the config run, each in a temporary folder. This is not a jail: a program can still change any file
  that you can. Do not fuzz one that deletes files it is told to.
- **No network.** On Linux the programs reach nothing but themselves. Elsewhere trimfuzz cannot do that yet, and stops
  unless you pass `--allow-network`. So does an Ubuntu that forbids user namespaces. `network = "allow"` in the config
  allows it for everyone.
- Every run has a time, memory and rate limit, and none of them can be switched off. Ctrl-C ends the run and the programs.
- `log.jsonl` lists every input as a hash with the way it was made, and `trimfuzz replay <target> <hash>` makes it again.
  Values in `env` are not logged, but what a failing program prints is saved.

## Limits

- It does not see which code an input reaches. For a parser in Rust, `cargo-fuzz` looks deeper.
- All hangs of a target count as one failure, and so do all its memory failures. Fix one, then look for the next.
- Memory is measured 20 times a second on Linux and Windows, and 4 on macOS. A program can go over its limit in between.
  On Windows only the program itself counts, without what it started.

## Work on it

It is a workspace of its own, so run `cargo test` here. `examples/planted.rs` holds small programs with a known bug each,
and `tests/planted.rs` checks that every one is found. `dogfood/` fuzzes trimtest itself.
