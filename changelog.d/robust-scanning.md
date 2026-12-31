- Large broken Swift and Kotlin files (unclosed comments, long runs of one word) no longer keep trimtest busy for
  minutes. They are treated like any other file that cannot be read.
- A glob in `trimtest.toml` that is too large to compile is reported as invalid instead of crashing trimtest.
