- Test files for bashunit run with `bashunit`. Before, they ran with plain `bash`, which only defines their functions, so they always passed.
- A shell test that a `Makefile`, `package.json` or CI starts with arguments gets the same ones. Where they are computed, it is left
  out with a warning instead of failing. Scripts such as `edit-failed-tests` no longer count as tests.
