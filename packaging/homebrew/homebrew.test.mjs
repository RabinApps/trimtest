// node --test packaging/homebrew/*.test.mjs
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const build = path.join(here, "build.mjs");
const publish = path.join(here, "publish.sh");
const dirs = [];
after(() => dirs.forEach((d) => rmSync(d, { recursive: true, force: true })));

const TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-unknown-linux-musl", "x86_64-unknown-linux-musl"];
// A different hash per target, so a swapped pair is caught. The gnu and Windows lines are in a real SHA256SUMS too.
const hash = (i) => String(i + 1).repeat(64);
const OTHERS = ["x86_64-unknown-linux-gnu.tar.gz", "x86_64-pc-windows-msvc.zip"];

function work(targets = TARGETS) {
  const dir = mkdtempSync(path.join(tmpdir(), "trimtest-brew-"));
  dirs.push(dir);
  const lines = [
    ...OTHERS.map((a) => `${"f".repeat(64)}  trimtest-${a}`),
    ...targets.map((t) => `${hash(TARGETS.indexOf(t))}  trimtest-${t}.tar.gz`),
  ];
  writeFileSync(path.join(dir, "SHA256SUMS"), lines.join("\n") + "\n");
  return dir;
}

const run = (dir, version = "1.2.3", out = path.join(dir, "trimtest.rb")) =>
  spawnSync(process.execPath, [build, path.join(dir, "SHA256SUMS"), version, out], { encoding: "utf8" });
const read = (file) => readFileSync(file, "utf8");

test("each platform gets its own archive and hash", () => {
  const dir = work();
  const r = run(dir);
  assert.equal(r.status, 0, r.stderr);
  const formula = read(path.join(dir, "trimtest.rb"));
  const [macos, linux] = formula.split("on_linux do");
  TARGETS.forEach((t, i) => {
    const block = t.includes("darwin") ? macos : linux;
    const arch = t.startsWith("aarch64") ? "on_arm" : "on_intel";
    const want = `${arch} do\n      url "https://github.com/RabinApps/trimtest/releases/download/v1.2.3/trimtest-${t}.tar.gz"\n      sha256 "${hash(i)}"`;
    assert.ok(block.includes(want), `${t} in\n${formula}`);
  });
  assert.doesNotMatch(formula, /@|gnu|windows/);
});

test("a release without one of the archives writes nothing", () => {
  const dir = work(TARGETS.slice(1));
  const r = run(dir);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /no checksum for trimtest-aarch64-apple-darwin.tar.gz/);
  assert.equal(existsSync(path.join(dir, "trimtest.rb")), false);
});

test("a pre-release version is refused", () => {
  const r = run(work(), "1.2.3-rc.1");
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /stable version/);
});

test("an older release does not replace a newer formula", () => {
  const dir = work();
  run(dir, "1.10.0");
  const r = run(dir, "1.9.0");
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stdout, /already has 1\.10\.0/);
  assert.match(read(path.join(dir, "trimtest.rb")), /download\/v1\.10\.0\//);
});

// publish.sh runs on a Linux runner; a local bare repository stands in for the tap.
const skip = process.platform === "win32";

function tap() {
  const dir = work();
  const env = {
    ...process.env,
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_CONFIG_SYSTEM: "/dev/null",
    GIT_AUTHOR_NAME: "t",
    GIT_AUTHOR_EMAIL: "t@example.com",
    GIT_COMMITTER_NAME: "t",
    GIT_COMMITTER_EMAIL: "t@example.com",
  };
  const git = (cwd, ...args) => execFileSync("git", args, { cwd, env, encoding: "utf8" }).trim();
  const bare = path.join(dir, "tap.git");
  git(dir, "init", "-q", "--bare", "-b", "main", bare);
  const clone = (name) => {
    git(dir, "clone", "-q", bare, name);
    return path.join(dir, name);
  };
  const other = clone("other");
  const commit = (file, text) => {
    mkdirSync(path.dirname(path.join(other, file)), { recursive: true });
    writeFileSync(path.join(other, file), text);
    git(other, "add", file);
    git(other, "commit", "-q", "-m", file);
  };
  const push = (file, text) => {
    commit(file, text);
    git(other, "push", "-q", "origin", "HEAD:main");
  };
  push("README.md", "tap\n");
  const sh = (cloned, version = "1.2.3") =>
    spawnSync("bash", [publish, path.join(dir, "SHA256SUMS"), version, cloned], { env, encoding: "utf8" });
  const files = (range) => git(bare, "diff", "--name-only", range);
  const count = () => Number(git(bare, "rev-list", "--count", "main"));
  // Another publisher pushes after publish.sh has committed but before its push arrives, so that push is rejected.
  const raceDuringPush = (cloned, file, text) => {
    commit(file, text);
    const hook = `#!/bin/sh\n[ -e "$0.ran" ] && exit 0\ntouch "$0.ran"\nunset GIT_DIR\ngit -C "${other}" push -q origin HEAD:main\n`;
    writeFileSync(path.join(cloned, ".git", "hooks", "pre-push"), hook, { mode: 0o755 });
  };
  return { bare, git, clone, push, raceDuringPush, sh, files, count };
}

test("publishing commits only the formula, and a second run commits nothing", { skip }, () => {
  const t = tap();
  const first = t.sh(t.clone("a"));
  assert.equal(first.status, 0, first.stderr);
  assert.equal(t.files("main~1..main"), "Formula/trimtest.rb");
  assert.equal(t.count(), 2);
  const again = t.sh(t.clone("b"));
  assert.equal(again.status, 0, again.stderr);
  assert.equal(t.count(), 2);
});

test("a tap that moved since it was cloned is not overwritten", { skip }, () => {
  const t = tap();
  const stale = t.clone("a");
  t.push("Formula/kinhin-cli.rb", "kinhin\n");
  const r = t.sh(stale);
  assert.equal(r.status, 0, r.stderr);
  assert.equal(t.files("main~1..main"), "Formula/trimtest.rb");
  assert.equal(t.git(t.bare, "show", "main:Formula/kinhin-cli.rb"), "kinhin");
});

test("a push rejected by another publisher is retried on top of their commit", { skip }, () => {
  const t = tap();
  const a = t.clone("a");
  t.raceDuringPush(a, "Formula/kinhin-cli.rb", "kinhin\n");
  const r = t.sh(a);
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stdout, /push attempt 1 failed/);
  assert.equal(t.files("main~1..main"), "Formula/trimtest.rb");
  assert.equal(t.git(t.bare, "show", "main:Formula/kinhin-cli.rb"), "kinhin");
});

test("a newer trimtest pushed during the run is left alone", { skip }, () => {
  const t = tap();
  const a = t.clone("a");
  const newer = 'url "https://github.com/RabinApps/trimtest/releases/download/v9.0.0/x.tar.gz"';
  t.raceDuringPush(a, "Formula/trimtest.rb", newer + "\n");
  const r = t.sh(a);
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stdout, /push attempt 1 failed/);
  assert.match(r.stdout, /already has 9\.0\.0/);
  assert.equal(t.git(t.bare, "show", "main:Formula/trimtest.rb"), newer);
});

test("a failed generation pushes nothing", { skip }, () => {
  const t = tap();
  const r = t.sh(t.clone("a"), "1.2.3-rc.1");
  assert.notEqual(r.status, 0);
  assert.equal(t.count(), 1);
});
