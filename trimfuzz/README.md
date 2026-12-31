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

## What counts as a failure

- A crash: a signal, or an exception on Windows.
- An error the program did not handle: a panic in Rust or Go, or an uncaught exception in Python, JavaScript or Java.
- A report from a sanitizer, such as AddressSanitizer.
- A hang, or too much memory. These are run again alone first, because a busy computer can look the same.
- What `ok_exit` and `fail_output` say. An error message and an ordinary exit code are not failures by themselves.

## Android apps (experimental)

**This has never run on a device or an emulator.** The tests use a stand-in for the device, written after Android's source
code. The real `adb` 36.0.0 was tried by hand against such a stand-in. Expect rough edges.

It installs nothing in your app. It lets [monkey](https://developer.android.com/studio/test/other-testing-tools/monkey), the
random tapper that is part of Android, loose on it, and reads what crashed. `trimfuzz discover` finds the apps in a
project that are native, Flutter, React Native or Expo.

```toml
[[android]]
name = "shop"
package = "com.example.shop"
apk = "app/build/outputs/apk/debug/app-debug.apk"
```

Start an emulator, build the app, and run `trimfuzz fuzz shop --time 600`. A minute is about three rounds.

| Key | Meaning |
|---|---|
| `name`, `package` | Required. `package` is the application id |
| `apk` | Installed before every run, over the version that is there. Without it, the app must be on the device already |
| `serial` | The device, as `adb devices` lists it. Needed when there are several emulators |
| `allow_physical` | `true` allows a real device. Random taps can call, buy, send and delete, so use one that holds nothing of value |
| `events` | Events in one round, 300 by default. Every round starts the app again |
| `throttle_ms` | The pause between events, 100 by default and at least 10 |
| `fresh` | `true` clears the app's data before every round, and with it a sign-in |

What counts as a failure: a Java or Kotlin exception, a JavaScript one in a React Native release build, a native crash, an
app that does not respond, and an error in Dart that nothing handled. Failures are told apart by the error and the first
line of the app's own code.

- **It needs** `adb`, from the [Platform Tools](https://developer.android.com/tools/releases/platform-tools), and Android 11
  or newer. Older ones need `--allow-network`.
- **No network.** The device has a network of its own, which trimfuzz does not cut off with this computer's. So it switches
  on airplane mode, checks that the device is offline, and switches it off again. An app that needs its server can reach one
  on this computer through `adb reverse`, or run with `--allow-network`.
- **Not every failure repeats.** The same seed gives the same events, but the app may be somewhere else when they arrive. A
  failure that did not repeat is saved and marked, and `replay` tries it three times. `minimize` does not work here.
- **It stays in the app** as far as monkey allows: other apps cannot open, the status bar is locked and no call keys are
  sent. This also blocks permission questions, so grant what the app needs first. The Back key can still lead to the home
  screen until the next start of the app.
- It types nothing except by tapping the on-screen keyboard, so sign in before you start. It cannot tell which screens it
  reached. The `[limits]` do not apply: the memory of an app is limited by Android.
- Build Flutter apps for debugging, because a release build logs an error in a widget like any other line. Build React
  Native apps for release, because a debug build shows an error on the screen instead of crashing.
- Ctrl-C ends monkey and puts the settings back. If trimfuzz itself is killed, monkey goes on until its round is over, and
  airplane mode and the locked status bar stay: `adb shell cmd connectivity airplane-mode disable` and
  `adb shell cmd statusbar send-disable-flag none`.
- There is no support for iOS.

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
