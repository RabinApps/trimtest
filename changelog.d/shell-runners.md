- Test files for bashunit run with `bashunit`. Before, they ran with plain `bash`, which only defines their functions, so they always passed.
- A shell test that a `Makefile`, `package.json` or CI starts with arguments also runs with those, and only with those when the script
  stops without any. Commands for people such as `edit-failed-tests` no longer count as tests.
