- Playwright recordings: a web worker that ended right after it started could be left out of the recording, with the
  scripts it loaded, so an edit to one of them skipped the spec. Such a spec now depends on every file.
