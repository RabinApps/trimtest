// node --test packaging/pub/*.test.mjs
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

const build = path.join(path.dirname(fileURLToPath(import.meta.url)), "build.mjs");
const dirs = [];
after(() => dirs.forEach((d) => rmSync(d, { recursive: true, force: true })));

const sha = (data) => createHash("sha256").update(data).digest("hex");

/** A directory holding one release archive and its checksum; only the checksum matters to the builder. */
function release() {
  const dir = mkdtempSync(path.join(tmpdir(), "trimtest-pub-build-"));
  dirs.push(dir);
  const name = "trimtest-x86_64-pc-windows-msvc.zip";
  writeFileSync(path.join(dir, name), "archive");
  writeFileSync(path.join(dir, `${name}.sha256`), `${sha("archive")}  ${name}`);
  return dir;
}

const run = (dir, ...extra) =>
  spawnSync(process.execPath, [build, dir, "1.2.3", path.join(dir, "out"), ...extra], { encoding: "utf8" });
const read = (dir, file) => readFileSync(path.join(dir, "out", file), "utf8");

test("writes the package with the version and the checksum of each archive", () => {
  const dir = release();
  const r = run(dir, "--allow-missing");
  assert.equal(r.status, 0, r.stderr);
  const pubspec = read(dir, "pubspec.yaml");
  assert.match(pubspec, /^name: trimtest$/m);
  assert.match(pubspec, /^version: 1\.2\.3$/m);
  // pub.dev scores a description outside 60 to 180 characters down.
  const description = /^description: "(.*)"$/m.exec(pubspec)[1];
  assert.ok(description.length >= 60 && description.length <= 180, `${description.length} characters`);
  // `crypto` is the only dependency.
  assert.deepEqual(/^dependencies:\n((?: .*\n)+)/m.exec(pubspec)[1].trim().split("\n"), ["crypto: ^3.0.0"]);
  const generated = read(dir, "lib/src/release.dart");
  assert.match(generated, /const version = '1\.2\.3';/);
  assert.ok(generated.includes(`'x86_64-pc-windows-msvc': '${sha("archive")}'`), generated);
  assert.doesNotMatch(generated, /apple-darwin/);
  for (const file of ["bin/trimtest.dart", "README.md", "LICENSE"]) assert.ok(existsSync(path.join(dir, "out", file)), file);
});

// pub.dev shows only the changelog of the newest package, so one that lists a single release hides all the earlier ones.
test("ships the changelog of every release, with links that work outside the docs site", () => {
  const dir = release();
  assert.equal(run(dir, "--allow-missing").status, 0);
  const shipped = read(dir, "CHANGELOG.md");
  const source = readFileSync(path.join(path.dirname(build), "..", "..", "CHANGELOG.md"), "utf8");
  assert.match(shipped, /^## 0\.1\.0 /m);
  assert.equal(shipped.replaceAll("](https://trimtest.dev/", "](/"), source.replaceAll("](https://trimtest.dev/", "](/"));
  assert.doesNotMatch(shipped, /\]\(\//);
  // pub.dev refuses a package whose changelog is over 256 KiB.
  assert.ok(Buffer.byteLength(shipped) < 256 * 1024, `${Buffer.byteLength(shipped)} bytes`);
});

// pub.dev shows the example on the package page and scores a package without one down.
test("ships a runnable example in example/", () => {
  const dir = release();
  assert.equal(run(dir, "--allow-missing").status, 0);
  const example = read(dir, "example/trimtest_example.dart");
  assert.match(example, /^void main\(\) async \{$/m);
  assert.match(example, /trimtest:trimtest/);
});

// Where the package page sends people: the repository, the issues, the site and the ways to sponsor, with SupDesk named.
test("the package points to the repository, the issues, the site and sponsorship", () => {
  const dir = release();
  assert.equal(run(dir, "--allow-missing").status, 0);
  const pubspec = read(dir, "pubspec.yaml");
  assert.match(pubspec, /^homepage: https:\/\/trimtest\.dev$/m);
  assert.match(pubspec, /^documentation: https:\/\/trimtest\.dev$/m);
  assert.match(pubspec, /^repository: https:\/\/github\.com\/RabinApps\/trimtest$/m);
  assert.match(pubspec, /^issue_tracker: https:\/\/github\.com\/RabinApps\/trimtest\/issues$/m);
  assert.match(pubspec, /^funding:\n  - https:\/\/github\.com\/sponsors\/RabinApps\n  - https:\/\/trimtest\.dev\/project\/support\/$/m);
  const readme = read(dir, "README.md");
  for (const link of ["https://trimtest.dev", "https://github.com/RabinApps/trimtest", "https://github.com/RabinApps/trimtest/issues", "https://trimtest.dev/project/support/"]) {
    assert.ok(readme.includes(link), `README lacks ${link}`);
  }
  assert.match(readme, /Sponsored by \[SupDesk\]\(https:\/\/supdesk\.app\)/);
});

test("a release missing an archive is not packaged", () => {
  const dir = release();
  const r = run(dir);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /missing release archive/);
  assert.equal(existsSync(path.join(dir, "out")), false);
});

test("a tampered archive is refused", () => {
  const dir = release();
  writeFileSync(path.join(dir, "trimtest-x86_64-pc-windows-msvc.zip"), "tampered");
  const r = run(dir, "--allow-missing");
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /checksum mismatch/);
  assert.equal(existsSync(path.join(dir, "out")), false);
});

test("a version pub.dev would not accept is refused", () => {
  const dir = release();
  const r = spawnSync(process.execPath, [build, dir, "v1.2.3'", path.join(dir, "out"), "--allow-missing"], { encoding: "utf8" });
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /not a version/);
});
