- Test files for bashunit run with `bashunit`. Before, they ran with plain `bash`, which only defines their functions, so they always passed.
- A shell test that a `Makefile`, `package.json` or CI starts with arguments now also runs with those. Commands for people such as
  `edit-failed-tests` no longer count as tests.
