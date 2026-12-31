# Fuzzing trimtest's own readers

Coverage-guided fuzzing of everything trimtest reads from a repository. Nothing here is published, and the normal CI
jobs do not build it: `.github/workflows/fuzz-nightly.yml` runs every target each night. `crates/trimtest-graph/tests/robust.rs`
is the quick version that runs with `cargo test`.

It needs Linux or macOS, a nightly compiler and `cargo install cargo-fuzz`. From the repository root:

```sh
cargo +nightly fuzz run sources fuzz/corpus/sources fuzz/seeds/sources -- -max_total_time=60 -timeout=20
```

| Target | Reads |
| --- | --- |
| `sources` | Source files through the ten grammars. The first byte picks the language |
| `scanners` | SQL, Ruby, PHP, C and C++, which are read without a grammar |
| `projects` | Manifests, project files and runner configuration |
| `reports` | Coverage reports, source maps and the addresses in them |
| `config` | `trimtest.toml` |

A crash, a hang or too much memory leaves the input in `fuzz/artifacts/<target>/`. To see it again:

```sh
cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<file>
cargo +nightly fuzz tmin <target> fuzz/artifacts/<target>/<file>   # make it smaller
```

Fix it with a regression test in the crate that has the bug, written to fail first. The grammars are C code that is
built without fuzzing instrumentation, so new paths inside a grammar are found by chance only.
