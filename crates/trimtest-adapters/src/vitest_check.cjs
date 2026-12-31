// Loaded with `--require` while trimtest measures a Vitest test with `typecheck` on. Vitest starts `tsc` over the whole
// project for every test file, which takes far longer than the test and adds nothing to what is measured. So the
// checker runs for the first test only; the others are told that it found nothing. After a check that failed it runs
// again for the next test, so a project with type errors still fails the way it does without this file.
"use strict";
const childProcess = require("child_process");
const { createHash } = require("crypto");
const fs = require("fs");
const path = require("path");
const { isMainThread } = require("worker_threads");

const done = process.env.TRIMTEST_TYPE_CHECK_DIR;
const spawn = childProcess.spawn;

/** Is this Vitest's own call, `tsc --noEmit --pretty false ...`? On Windows it goes through `cmd.exe` and is left alone. */
function isCheck(command, args) {
  const name = path.basename(String(command)).replace(/\.(cmd|exe)$/i, "");
  return (name === "tsc" || name === "vue-tsc") && Array.isArray(args) && args.slice(0, 3).join(" ") === "--noEmit --pretty false";
}

// A test's own processes are started from a worker, never from Vitest's main thread.
if (done && isMainThread && !process.env.VITEST_POOL_ID) {
  childProcess.spawn = function (command, args, options) {
    if (!isCheck(command, args)) return spawn.apply(this, arguments);
    const key = createHash("sha256").update(JSON.stringify([options && options.cwd, args])).digest("hex");
    const mark = path.join(done, key);
    try {
      fs.mkdirSync(done, { recursive: true });
      fs.mkdirSync(mark);
    } catch (e) {
      // Any other error: check for real.
      if (e.code !== "EEXIST") return spawn.apply(this, arguments);
      const env = { ...((options && options.env) || process.env) };
      delete env.NODE_OPTIONS;
      delete env.NODE_V8_COVERAGE;
      return spawn.call(this, process.execPath, ["-e", ""], { ...options, env });
    }
    const child = spawn.apply(this, arguments);
    const again = () => fs.rmSync(mark, { recursive: true, force: true });
    child.once("error", again);
    child.once("exit", (code) => code !== 0 && again());
    return child;
  };
  require("module").syncBuiltinESMExports();
}
