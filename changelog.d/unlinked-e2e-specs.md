- Playwright and other end-to-end suites: a changed app file that one spec reaches is still reported as `unobserved` when
  another spec was not selected and may use it, so `--strict` runs the suite. Before, one spec that started a process or
  imported a helper from the app hid the warning for all the others. A `[map]` rule or a recording settles it. The JSON
  output lists these files in `partly_reached` too.
- `check` and `detect` point out Playwright configs whose specs open an app that nothing links them to, with a `[map]` block
  to start from.
- Playwright: every spec depends on the script that `webServer.command` starts and on what it imports, when the command names
  one plainly (`node server.js`, or a `package.json` script that leads to one).
- Playwright recordings: a spec that also runs in WebKit or Firefox keeps what its Chromium pages ran. Before, the whole
  recording was dropped.
- Playwright recordings: the scripts of web workers are recorded, so a page with one no longer makes the spec depend on every
  file. Shared workers now do; before, they were missed.
