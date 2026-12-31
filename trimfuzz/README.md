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

## APIs

An `[[api]]` starts your server, sends it requests made up from its description, and stops it. The requests come from
[Schemathesis](https://github.com/schemathesis/schemathesis) 4.36.5, which [`uv`](https://docs.astral.sh/uv/) downloads the
first time. `trimfuzz discover` without a program looks for OpenAPI and GraphQL files.

```toml
[[api]]
name = "notes"
url = "http://127.0.0.1:8080"
spec_url = "/openapi.json"
har = ["recorded/*.har"]
server = { command = ["npm", "start"], env = { DATABASE_URL = "postgres://127.0.0.1/notes_fuzz" }, ready_in = 60 }
user = { Authorization = "Bearer ${ANNE_TOKEN}" }
other_user = { Authorization = "Bearer ${BOB_TOKEN}" }
exclude = ["POST /logout"]
```

| Key | Meaning |
|---|---|
| `name`, `url` | Required. Only `http://`, and only this computer unless `allow_remote = true` |
| `spec` | An OpenAPI file |
| `spec_url` | Or the path where the server gives its OpenAPI spec |
| `graphql` | Or the path of a GraphQL endpoint that allows introspection |
| `har` | Traffic recorded by a browser or a test tool, as globs. Without a spec, trimfuzz makes a rough one from it. With a spec, it gives values that the server accepts |
| `server` | `command`, `folder`, `env`, and `ready_in`, the seconds until it must answer. Without it the server must be running, and a crash ends the run |
| `user` | Headers that sign a user in. Secrets come from environment variables, as in `${NAME}` |
| `other_user` | Headers of a second user, who shares nothing with the first |
| `exclude` | Operations to leave alone, as the spec writes them |
| `limits` | Limits that differ from the general ones. `timeout` is for one answer |

What counts as a failure, each saved with the requests that it needs:

- **server**: an answer of 500 or more, a connection closed without an answer, or a GraphQL error that Schemathesis takes
  for one of the server.
- **crash**, **hang** and **memory**: the server ended, did not answer in time, or used too much.
- **spec**: an answer that breaks the spec, by its status, type, headers or content.
- **access**: something that `user` had just made could be read or changed by `other_user`, or without signing in where the
  spec asks for it.

A new failure is run again on a newly started server, first alone and then with the requests before it. When it does not
happen again, trimfuzz says so. `replay` starts the server and sends the same requests, and only a **spec** failure or
GraphQL needs Schemathesis for that. This comes on top of `--time`.

Read the notes under the result. They name the operations that never accepted a request, of which little was tested. Values
such as a coupon or a web address that must exist are hard to guess, and a `har` with one good request for each operation
helps most.

### Limits of this

- **Use a test database.** The server really does what it is asked. A new start does not empty a database, so let `command`
  do that too, or old data can hide or cause failures.
- Sign-in is by fixed headers. The command that starts the server has to make the users, with tokens known before.
- The secrets never reach Schemathesis, the log or a saved failure, and are cut out of answers and of what the server
  writes. A new secret that the server makes itself is not known to trimfuzz, and can be in a saved answer.
- Access is checked only for a `POST /things` with operations at `/things/{id}`, whose answer has the id and whose thing can
  be looked at. The notes name what could not be checked. What a list shows to both users counts as shared. Ids that carry
  their own right to read, like a secret link, are reported, and a person must decide. Not checked for GraphQL.
- From a `har` alone, nothing is known about which answers are right, and nothing about signing in.
  Record it at the same address as `url`. Requests that hold a password or token are not repeated.
- One shared schema, field or line of code gives one failure. A second bug there shows once the first is fixed.
- Requests go one at a time, so `--jobs` changes nothing, and bugs that need two at once are not found. An operation that
  broke the server three times is left out for the rest of the run.
- A database in Docker, or reached through a Unix socket, is outside of the network cut-off. A server cannot reach one on
  another computer.
- `minimize` does not work here. The shortest requests of the run are saved.
- gRPC is not covered, because trimfuzz passes on only HTTP/1.1. Schemathesis itself can test it: `st run grpc://...`.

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
