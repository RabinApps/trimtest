// The postinstall step of `@trimtest/cli`: puts the platform binary where the `trimtest` command points, so that the
// command is the binary itself. Node resets an ignored signal at startup, so through the launcher `nohup` is lost.
// Whatever goes wrong here, the launcher stays in place and runs the binary.
"use strict";

const fs = require("node:fs");
const path = require("node:path");

// Windows needs the launcher, and so may pnpm, Yarn and Bun, whose command wrappers can run the file with Node.
if (process.platform !== "win32" && /^npm\//.test(process.env.npm_config_user_agent ?? "")) {
  const command = path.join(__dirname, "bin", "trimtest.js");
  const staged = `${command}.tmp`;
  try {
    const manifest = require.resolve(`@trimtest/${process.platform}-${process.arch}/package.json`);
    // Copied next to the launcher and renamed over it: the command is never a partly written file.
    fs.copyFileSync(path.join(path.dirname(manifest), "bin", "trimtest"), staged);
    fs.chmodSync(staged, 0o755);
    fs.renameSync(staged, command);
  } catch {
    fs.rmSync(staged, { force: true });
  }
}
