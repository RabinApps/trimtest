- `record --coverage` with Vitest's `typecheck` on runs the type checker once per project instead of once per test file. The
  recording holds the same data; zod takes about 6 minutes instead of 12.5 with `--jobs 4`. Not on Windows yet.
