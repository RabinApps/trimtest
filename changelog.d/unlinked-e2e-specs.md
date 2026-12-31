- Playwright and other end-to-end suites: a changed app file that one spec reaches is still reported as `unobserved` when
  another spec was not selected and may use it, so `--strict` runs the suite. Before, one spec that started a process or
  imported a helper from the app hid the warning for all the others. A `[map]` rule or a recording settles it. The JSON
  output lists these files in `partly_reached` too.
