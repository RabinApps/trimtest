## What and why

## Checklist

- [ ] A regression test for every fix, written to fail first
- [ ] `cargo test --workspace --locked` and `cargo clippy --workspace --all-targets --locked -- -D warnings` are clean
- [ ] Soundness: when trimtest cannot trace a change it runs more tests, never fewer. If selection changed,
      `python3 bench/bench.py <repo> [--coverage]` shows zero misses (paste the summary)
- [ ] If a flag or its help text changed: ran `cd docs && npm run gen:cli` and committed the result
- [ ] Docs updated, and a `changelog.d/` entry added, if behaviour or a limit changed
