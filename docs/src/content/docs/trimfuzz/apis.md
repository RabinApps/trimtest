---
title: "APIs"
description: "Fuzz a REST or GraphQL server with trimfuzz: server errors, broken specs, crashes, hangs, and access between users."
head:
  - tag: title
    content: "APIs | trimfuzz"
---

This page is generated from the [trimfuzz README](https://github.com/RabinApps/trimtest/blob/main/trimfuzz/README.md). New to trimfuzz? Start with the [overview](/trimfuzz/overview/).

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

## Limits of this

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
