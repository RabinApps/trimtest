- `.trimtest/` now ignores itself in git (trimtest writes `.trimtest/.gitignore` when there is none), so it no longer
  shows up in `git status` in a project where `trimtest init` was never run.
- With `--base`, the changed-file count says how many of the files are untracked, `--verbose` marks each one, and
  untracked files no test is known to reach come with a hint to gitignore them. What is selected does not change.
