- `[playwright] stop_at = [globs]` stops the static import graph at matching files, so an end-to-end suite that imports
  app code through its helpers can be narrowed with `[map]` alone (#116).
- `trimtest explain <test>` says when a test is selected because it depends on every file, and names the file behind it:
  code that starts processes (with the line), a computed `require`/`import()`, or a file that does not parse. These
  were shown as a `static import chain` before (#116).
