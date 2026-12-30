- Go recordings: a test depends on every project file only when it ran code that starts a process. A file that merely
  imports `os/exec` or names it in a comment, one that was loaded without running any of its functions, the other tests
  of the same package and the test files of other packages no longer count.
