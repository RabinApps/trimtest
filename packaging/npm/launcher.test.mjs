// node --test packaging/npm/*.test.mjs
// The platform binary is stood in for by Node itself, so these run the same on every operating system.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const dirs = [];
after(() => dirs.forEach((d) => rmSync(d, { recursive: true, force: true })));

function install({ platformPackage = true } = {}) {
  const dir = mkdtempSync(path.join(tmpdir(), "trimtest-launcher-"));
  dirs.push(dir);
  const bin = path.join(dir, "node_modules", "@trimtest", "cli", "bin");
  mkdirSync(bin, { recursive: true });
  copyFileSync(path.join(here, "launcher.js"), path.join(bin, "trimtest.js"));
  if (platformPackage) {
    const pkg = path.join(dir, "node_modules", "@trimtest", `${process.platform}-${process.arch}`);
    mkdirSync(path.join(pkg, "bin"), { recursive: true });
    writeFileSync(path.join(pkg, "package.json"), "{}");
    if (process.platform === "win32") copyFileSync(process.execPath, path.join(pkg, "bin", "trimtest.exe"));
    else symlinkSync(process.execPath, path.join(pkg, "bin", "trimtest"));
  }
  return path.join(bin, "trimtest.js");
}

const run = (launcher, args) => spawnSync(process.execPath, [launcher, ...args], { encoding: "utf8" });

test("arguments, output and the exit code pass through", () => {
  const r = run(install(), ["-e", "console.log(JSON.stringify(process.argv.slice(1))); process.exit(7)", "a b", "$c"]);
  assert.equal(r.status, 7, r.stderr);
  assert.deepEqual(JSON.parse(r.stdout), ["a b", "$c"]);
});

test("a missing platform package fails with the reason", () => {
  const r = run(install({ platformPackage: false }), ["--version"]);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /@trimtest\/.+ is not installed.*--omit=optional/);
});

test("a binary killed by a signal does not look like success", { skip: process.platform === "win32" }, () => {
  const r = run(install(), ["-e", "process.kill(process.pid, 'SIGTERM')"]);
  assert.equal(r.signal, "SIGTERM");
});

test("a signal sent to the launcher reaches the binary", { skip: process.platform === "win32" }, async () => {
  const script = "process.on('SIGTERM', () => { console.log('got it'); process.exit(5); }); console.log('ready'); setInterval(() => {}, 1000)";
  const child = spawn(process.execPath, [install(), "-e", script]);
  let out = "";
  child.stdout.on("data", (chunk) => {
    out += chunk;
    if (out === "ready\n") child.kill("SIGTERM");
  });
  const status = await new Promise((resolve) => child.on("close", resolve));
  assert.equal(out, "ready\ngot it\n");
  assert.equal(status, 5);
});
