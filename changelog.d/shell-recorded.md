- `trimtest record --coverage` records shell tests on Linux, with `strace`: every file a test and the programs it starts open or
  check, the folders they list and the files they look for. Most shell tests that ran for every change can then be skipped: in
  seven projects, 73 to 94% of the test files per changed file, up from 0 to 67%.
