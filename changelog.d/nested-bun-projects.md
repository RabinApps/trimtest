- A project whose script only starts Bun in a nested package (`bun test --cwd tests/smoke/bun`), or that merely
  contains a nested package with `bun:test` or `node:test` files, no longer counts and runs the tests of every nested
  package a second time.
