- A change to comments or layout only now selects the tests that start other processes or bundle code, because those programs
  can read comments: a bundler warns about a misplaced `@__PURE__`, and a test can fail on that. Other tests are still not
  selected. Record again to turn it on. Found by bringing back a bug that zod had fixed.
