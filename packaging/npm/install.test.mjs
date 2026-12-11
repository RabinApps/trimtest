// node --test packaging/npm/*.test.mjs
// The platform binary is stood in for by a shell script: unlike Node, a shell keeps an ignored SIGHUP.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const dirs = [];
after(() => dirs.forEach((d) => rmSync(d, { recursive: true, force: true })));

const BINARY = '#!/bin/sh\nkill -HUP $$\necho "survived $*"\n';
const LAUNCHER = readFileSync(path.join(here, "launcher.js"), "utf8");
const skip = process.platform === "win32";

function install({ platformPackage = true } = {}) {
  const dir = mkdtempSync(path.join(tmpdir(), "trimtest-install-"));
  dirs.push(dir);
  const cli = path.join(dir, "node_modules", "@trimtest", "cli");
  mkdirSync(path.join(cli, "bin"), { recursive: true });
  const command = path.join(cli, "bin", "trimtest.js");
  copyFileSync(path.join(here, "launcher.js"), command);
  chmodSync(command, 0o755);
  copyFileSync(path.join(here, "install.js"), path.join(cli, "install.js"));
  if (platformPackage) {
    const pkg = path.join(dir, "node_modules", "@trimtest", `${process.platform}-${process.arch}`);
    mkdirSync(path.join(pkg, "bin"), { recursive: true });
    writeFileSync(path.join(pkg, "package.json"), "{}");
    writeFileSync(path.join(pkg, "bin", "trimtest"), BINARY, { mode: 0o755 });
  }
  return { cli, command };
}

function postinstall({ cli }, userAgent = "npm/11.0.0 node/v22.0.0") {
  const env = { ...process.env, npm_config_user_agent: userAgent };
  const r = spawnSync(process.execPath, ["install.js"], { cwd: cli, env, encoding: "utf8" });
  assert.equal(r.status, 0, r.stderr);
}

// As `nohup` runs it: SIGHUP ignored on entry.
const nohup = (command) => spawnSync("/bin/sh", ["-c", `trap '' HUP; exec "$0" "a b"`, command], { encoding: "utf8" });

test("after postinstall the command is the binary, so nohup holds", { skip }, () => {
  const installed = install();
  postinstall(installed);
  assert.equal(readFileSync(installed.command, "utf8"), BINARY);
  const r = nohup(installed.command);
  assert.equal(r.stdout, "survived a b\n", `signal ${r.signal}, ${r.stderr}`);
  // Running it again, as `npm rebuild` does, changes nothing.
  postinstall(installed);
  assert.equal(readFileSync(installed.command, "utf8"), BINARY);
});

test("other package managers keep the launcher", () => {
  for (const userAgent of ["pnpm/10.0.0 npm/? node/v22.0.0", "yarn/1.22.0 npm/? node/v22.0.0", "bun/1.2.0", ""]) {
    const installed = install();
    postinstall(installed, userAgent);
    assert.equal(readFileSync(installed.command, "utf8"), LAUNCHER, userAgent);
  }
});

test("Windows keeps the launcher", { skip: process.platform !== "win32" }, () => {
  const installed = install();
  postinstall(installed);
  assert.equal(readFileSync(installed.command, "utf8"), LAUNCHER);
});

test("a missing platform package leaves the launcher and no leftovers", () => {
  const installed = install({ platformPackage: false });
  postinstall(installed);
  assert.equal(readFileSync(installed.command, "utf8"), LAUNCHER);
  assert.deepEqual(readdirSync(path.join(installed.cli, "bin")), ["trimtest.js"]);
});
