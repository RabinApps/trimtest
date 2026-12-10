#!/usr/bin/env node
// The `trimtest` command of the npm package: runs the prebuilt binary from the platform package that npm
// installed (`@trimtest/<platform>-<arch>`, an optional dependency). It must never exit 0 without having run it.
"use strict";

const { spawn } = require("node:child_process");
const { constants } = require("node:os");
const path = require("node:path");

const pkg = `@trimtest/${process.platform}-${process.arch}`;

function fail(message) {
  console.error(`trimtest: ${message}`);
  process.exit(1);
}

let binary;
try {
  const manifest = require.resolve(`${pkg}/package.json`);
  binary = path.join(path.dirname(manifest), "bin", process.platform === "win32" ? "trimtest.exe" : "trimtest");
} catch {
  fail(
    `${pkg} is not installed. If you installed with --omit=optional or --no-optional, reinstall without it. ` +
      `Otherwise there may be no prebuilt binary for ${process.platform}/${process.arch}: ` +
      `see https://trimtest.dev/start/install/`,
  );
}

const child = spawn(binary, process.argv.slice(2), { stdio: "inherit" });

// Stay alive until the binary has finished, and pass on a signal sent to this process alone, so that it acts as it
// would have on the binary run directly (`verify` restores the files it mutated). That does not reach the runners
// the binary started: only a signal to the whole process group, as from Ctrl-C, does. On Windows the console delivers Ctrl-C to the binary too,
// and `kill` would end it without letting it clean up, so the signal is only ignored here.
const handlers = ["SIGINT", "SIGTERM", "SIGHUP"].map((signal) => {
  const handler = () => {
    if (process.platform !== "win32") child.kill(signal);
  };
  process.on(signal, handler);
  return [signal, handler];
});

child.on("error", (error) => fail(`could not run ${binary}: ${error.message}`));
child.on("exit", (code, signal) => {
  for (const [name, handler] of handlers) process.removeListener(name, handler);
  if (!signal) process.exit(code);
  // Die the same way the binary did; the exit code is for a signal this process cannot raise on itself.
  process.exitCode = 128 + (constants.signals[signal] ?? 0);
  process.kill(process.pid, signal);
});
