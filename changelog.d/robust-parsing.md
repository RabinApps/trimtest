- A source file that a grammar cannot finish reading no longer hangs trimtest. Some small Kotlin files with a syntax error
  did. Such a file is now treated like any other file that cannot be read, which selects more tests.
- Very deeply nested code and very long expressions no longer crash trimtest with a stack overflow.
- Swift files with long expressions or large tables are read faster.
- A `%` directly before a non-ASCII character in a script or source-map address no longer stops a recording.
