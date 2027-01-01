- Shell tests are supported: bats, shunit2, plain `sh`, `bash` and `zsh` test scripts, and the ones a `Makefile` or `package.json`
  runs as tests. `trimtest` follows what each script sources, runs and reads, and runs the affected tests. A test that runs a
  compiled program, a build or a program in another language runs for every change. Static tier only. To leave them
  out, set `exclude_projects = ["shell"]`.
