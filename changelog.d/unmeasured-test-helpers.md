- With a recording, a change inside a function of a shared test helper now selects the tests that use it. Before, it selected none of them for Rust
  (`tests/common/mod.rs`, files named `*_tests.rs`, proc-macro crates, and functions only a doctest runs), Java and Kotlin (everything in the test
  sources) and Flutter (everything outside the package's own `lib/`, local packages too), because the coverage tool leaves those files out of its
  report. Rust helpers are now measured function by function (`cargo llvm-cov` 0.7 and later). Recordings of these languages made before this are
  not used any more: run `trimtest record --coverage` again.
