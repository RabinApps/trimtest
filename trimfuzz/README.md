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

## Websites

trimfuzz starts the site, and lets [Bombadil](https://github.com/antithesishq/bombadil) click and type in it with Chromium.

```toml
[[website]]
name = "shop"
url = "http://localhost:3000/"
server = { command = ["npm", "run", "start"], folder = "apps/web" }
avoid = ["sign out", "delete"]
cookie_env = "SHOP_COOKIE"
```

`trimfuzz discover` without a program writes such a table for Next.js, Nuxt, Astro, Angular, Create React App and Vite. Test the
production build: a development server is slower and shows errors of its own.

| Key | Meaning |
|---|---|
| `name`, `url` | Required. Every session starts on this page |
| `server` | How to start the site: `command`, `folder`, `env`, and `ready_in` seconds. Without it the site must run already, which needs `--allow-network` on Linux |
| `avoid` | Elements that it must not click, as regular expressions for their text |
| `cookie_env` | The environment variable with a cookie to sign in with, as `name=value` |
| `header_env` | The one with a header, as `Name: value` |
| `storage_state_env` | The one with the path of a storage-state file from Playwright |
| `fail_text` | Regular expressions for text on a page that means a failure |
| `rules` | A Bombadil specification. What it exports must hold too |
| `allow_hosts` | Other hosts that the browser may reach. This also needs `--allow-network` on Linux |
| `allow_remote` | `true` allows a `url` that is not on this computer |
| `limits` | Limits that differ from the general ones. `runs_per_second` counts actions |

**It presses every button.** It deletes, sends and buys whatever the site lets it. Use a test database and test keys, never real
ones, and list in `avoid` what must stay. After "sign out" a session sees less, and so can all later ones.

These are failures, with the same bug counted once however it was reached:

- An uncaught error or an unhandled rejection in the page.
- A status of 500 or more from the site itself.
- A 404 or 410 for a page behind a link that was clicked, or for a script or a style of the site. Others can be meant.
- A page that hangs, crashes or uses too much memory, and a server that ends or stops answering.
- What `fail_text` and `rules` say.

The browser reaches no other host. An error that this causes, such as a missing analytics script, is counted but is no failure.
Each run says which pages it saw. When the first page does not load, or has nothing to click, it ends with exit code 2.

A replay does the saved actions again and looks for each element anew, up to five times. When it cannot find them, it says that it
cannot tell, and exits with 2.

What to know:

- **Only Chromium.** Nothing here says how the site works in Safari or Firefox.
- It needs Chrome or Chromium: the one in `CHROME`, in `PATH`, or from `npx playwright install chromium`.
- It works with Bombadil 0.9.0 (MIT licence). When that is not in `PATH`, trimfuzz downloads it from its GitHub release, checks it,
  and keeps it in `~/.cache/trimfuzz`. There is one for Linux and for Macs with Apple silicon. Only Linux has been tried.
- The network of the server is cut too on Linux. A page that needs an outside service then fails, and is reported.
- It works at random, and `--seed` and `--jobs` change nothing. On a page that moves, clicks can miss. No failure is no proof.
- It does not look for dead ends, missing translations, or pages that look wrong.
- Chromium runs without its own sandbox, and other users of the computer can see the cookie and the header in its list of programs
  while it runs. Neither is logged or saved.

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
