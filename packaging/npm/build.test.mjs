// node --test packaging/npm/*.test.mjs
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

const build = path.join(path.dirname(fileURLToPath(import.meta.url)), "build.mjs");
const dirs = [];
after(() => dirs.forEach((d) => rmSync(d, { recursive: true, force: true })));

/** A directory holding one release archive, as the release workflow lays it out. */
function release() {
  const dir = mkdtempSync(path.join(tmpdir(), "trimtest-build-"));
  dirs.push(dir);
  const name = "trimtest-aarch64-apple-darwin";
  mkdirSync(path.join(dir, name));
  writeFileSync(path.join(dir, name, "trimtest"), "binary");
  execFileSync("tar", ["czf", `${name}.tar.gz`, name], { cwd: dir });
  const hash = createHash("sha256").update(readFileSync(path.join(dir, `${name}.tar.gz`))).digest("hex");
  writeFileSync(path.join(dir, `${name}.tar.gz.sha256`), `${hash}  ${name}.tar.gz\n`);
  return dir;
}

const run = (dir, ...extra) =>
  spawnSync(process.execPath, [build, dir, "1.2.3", path.join(dir, "out"), ...extra], { encoding: "utf8" });
const manifest = (dir, name) => JSON.parse(readFileSync(path.join(dir, "out", name, "package.json"), "utf8"));
// The archives are unpacked and checked on a Linux runner; Windows has no reason to build them.
const skip = process.platform === "win32";

test("writes the launcher package and a platform package", { skip }, () => {
  const dir = release();
  const r = run(dir, "--allow-missing");
  assert.equal(r.status, 0, r.stderr);
  // npm refuses the name `trimtest` as too similar to `trim-test`.
  assert.equal(manifest(dir, "cli").name, "@trimtest/cli");
  assert.deepEqual(manifest(dir, "cli").bin, { trimtest: "bin/trimtest.js" });
  assert.deepEqual(manifest(dir, "cli").scripts, { postinstall: "node install.js" });
  assert.equal(existsSync(path.join(dir, "out", "cli", "install.js")), true);
  assert.deepEqual(manifest(dir, "cli").optionalDependencies, { "@trimtest/darwin-arm64": "1.2.3" });
  assert.deepEqual(manifest(dir, "darwin-arm64").os, ["darwin"]);
  assert.deepEqual(manifest(dir, "darwin-arm64").cpu, ["arm64"]);
  assert.equal(statSync(path.join(dir, "out", "darwin-arm64", "bin", "trimtest")).mode & 0o777, 0o755);
});

// Where each package page sends people: the repository, the issues, the site and the ways to sponsor, with SupDesk named.
test("every package points to the repository, the issues, the site and sponsorship", { skip }, () => {
  const dir = release();
  assert.equal(run(dir, "--allow-missing").status, 0);
  for (const name of ["cli", "darwin-arm64"]) {
    const m = manifest(dir, name);
    assert.equal(m.homepage, "https://trimtest.dev", name);
    assert.equal(m.repository.url, "git+https://github.com/RabinApps/trimtest.git", name);
    assert.equal(m.bugs.url, "https://github.com/RabinApps/trimtest/issues", name);
    assert.deepEqual(
      m.funding.map((f) => f.url),
      ["https://github.com/sponsors/RabinApps", "https://trimtest.dev/project/support/"],
      name,
    );
    const readme = readFileSync(path.join(dir, "out", name, "README.md"), "utf8");
    for (const link of ["https://trimtest.dev", "https://github.com/RabinApps/trimtest", "https://github.com/RabinApps/trimtest/issues", "https://trimtest.dev/project/support/"]) {
      assert.ok(readme.includes(link), `${name} README lacks ${link}`);
    }
    assert.match(readme, /Sponsored by \[SupDesk\]\(https:\/\/supdesk\.app\)/, name);
  }
});

test("a release missing an archive is not packaged", { skip }, () => {
  const dir = release();
  const r = run(dir);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /missing release archive/);
  assert.equal(existsSync(path.join(dir, "out", "cli")), false);
});

test("a tampered archive is refused", { skip }, () => {
  const dir = release();
  writeFileSync(path.join(dir, "trimtest-aarch64-apple-darwin.tar.gz"), "tampered");
  const r = run(dir, "--allow-missing");
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /checksum mismatch/);
});
