- TypeScript recordings: a changed function overload counts as a type, which does nothing at run time, instead of as code that
  runs on import. A private object that has methods (`const memo = { run() {} }`) selects only tests that ran code reading it,
  also behind `export *`. On 30 zod commits this skips 62% of the test files instead of 55%.
