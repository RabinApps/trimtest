// node --test packaging/pub/*.test.mjs     (needs `dart` on PATH, and pub.dev for `crypto`)
// Each test builds the real package from a stand-in release (Node plays the trimtest binary), serves the archive from a
// local HTTP server and runs the package's `bin/trimtest.dart`.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";

const build = path.join(path.dirname(fileURLToPath(import.meta.url)), "build.mjs");
const windows = process.platform === "win32";
const targets = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-arm64": "aarch64-unknown-linux-musl",
  "linux-x64": "x86_64-unknown-linux-musl",
  "win32-arm64": "aarch64-pc-windows-msvc",
  "win32-x64": "x86_64-pc-windows-msvc",
};
const host = targets[`${process.platform}-${process.arch}`];
const archiveName = (target) => `trimtest-${target}.${target.includes("windows") ? "zip" : "tar.gz"}`;
// bsdtar: the `tar` of Git Bash cannot write or read a zip.
const tar = windows ? path.join(process.env.SystemRoot, "System32", "tar.exe") : "tar";

const root = mkdtempSync(path.join(tmpdir(), "trimtest-pub-launcher-"));
let server;
let base;
/** What the server answers; a test sets it. */
let served;
let requests = 0;

/** Builds the package for one archive of `target`, and compiles its command. */
function packageFor(target) {
  const dir = path.join(root, target);
  const name = `trimtest-${target}`;
  mkdirSync(path.join(dir, name), { recursive: true });
  if (target.includes("windows")) {
    if (windows) copyFileSync(process.execPath, path.join(dir, name, "trimtest.exe"));
    else writeFileSync(path.join(dir, name, "trimtest.exe"), "");
  } else {
    writeFileSync(path.join(dir, name, "trimtest"), `#!/bin/sh\n[ "$1" = --sh ] && exec /bin/sh -c "$2"\nexec '${process.execPath}' "$@"\n`);
    chmodSync(path.join(dir, name, "trimtest"), 0o755);
  }
  const archive = archiveName(target);
  execFileSync(tar, [...(archive.endsWith(".zip") ? ["-a", "-cf"] : ["-czf"]), archive, name], { cwd: dir });
  const bytes = readFileSync(path.join(dir, archive));
  writeFileSync(path.join(dir, `${archive}.sha256`), `${createHash("sha256").update(bytes).digest("hex")}  ${archive}\n`);
  execFileSync(process.execPath, [build, dir, "1.2.3", path.join(dir, "pkg"), "--allow-missing"]);
  const pkg = path.join(dir, "pkg");
  const dart = windows ? "dart.exe" : "dart";
  execFileSync(dart, ["pub", "get"], { cwd: pkg, stdio: "pipe" });
  execFileSync(dart, ["compile", "kernel", "bin/trimtest.dart", "-o", "trimtest.dill"], { cwd: pkg, stdio: "pipe" });
  return { command: path.join(pkg, "trimtest.dill"), archive, bytes, dart };
}

let pkg;
before(async () => {
  assert.ok(host, `no release target for ${process.platform}-${process.arch}`);
  pkg = packageFor(host);
  server = createServer((request, response) => {
    requests++;
    if (request.url !== `/${pkg.archive}` || served === null) {
      response.writeHead(404).end();
      return;
    }
    response.end(served);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  base = `http://127.0.0.1:${server.address().port}`;
});
after(() => {
  server?.close();
  rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
});

let caches = 0;
const freshCache = () => path.join(root, `cache-${caches++}`);

/** Runs the launcher. `onReady` is called once the binary has printed `ready`. */
function start(args, { cache = freshCache(), env = {}, command = pkg.command, onReady, under = [] } = {}) {
  const [program, ...rest] = [...under, pkg.dart, command, ...args];
  const child = spawn(program, rest, {
    env: { ...process.env, TRIMTEST_BASE_URL: base, TRIMTEST_CACHE_DIR: cache, ...env },
    detached: !windows,
  });
  let stdout = "";
  let stderr = "";
  let ready = false;
  child.stdout.on("data", (chunk) => {
    stdout += chunk;
    if (!ready && onReady && stdout.startsWith("ready\n")) {
      ready = true;
      onReady(child);
    }
  });
  child.stderr.on("data", (chunk) => (stderr += chunk));
  // A launcher that loses a signal can leave the binary running; end the whole group rather than hang.
  const timer = setTimeout(() => (windows ? child.kill() : process.kill(-child.pid, "SIGKILL")), 60_000);
  return new Promise((resolve) =>
    child.on("close", (status, signal) => {
      clearTimeout(timer);
      resolve({ status, signal, stdout, stderr, cache });
    }),
  );
}

/** Every file below `dir`. */
const files = (dir) =>
  existsSync(dir) ? readdirSync(dir, { recursive: true, withFileTypes: true }).filter((e) => !e.isDirectory()).map((e) => e.name) : [];
/**
 * Runs `change`, which writes or deletes the cached binary just after it ran. Windows can keep an executable locked for
 * a moment after its process has ended (and a virus scanner longer), so it is retried while the file is busy.
 */
async function unlocked(change) {
  for (let attempt = 0; ; attempt++) {
    try {
      return change();
    } catch (error) {
      if (!["EBUSY", "EPERM", "EACCES"].includes(error.code) || attempt === 100) throw error;
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  }
}
const echo = "console.log(JSON.stringify(process.argv.slice(1))); process.exit(7)";

test("a good archive runs, with the arguments, output and exit code passed through", async () => {
  served = pkg.bytes;
  const r = await start(["-e", echo, "a b", "$c", "ü"]);
  assert.equal(r.status, 7, r.stderr);
  assert.deepEqual(JSON.parse(r.stdout), ["a b", "$c", "ü"]);
});

test("the binary is downloaded once, and nothing else is left in the cache", async () => {
  served = pkg.bytes;
  const first = await start(["-e", ""]);
  assert.equal(first.status, 0, first.stderr);
  assert.deepEqual(files(first.cache).filter((f) => !/^trimtest(\.exe)?(\.check)?$/.test(f)), []);
  const before = requests;
  served = null;
  const second = await start(["-e", echo], { cache: first.cache });
  assert.equal(second.status, 7, second.stderr);
  assert.equal(requests, before);
});

test("two first runs at once both run", async () => {
  served = pkg.bytes;
  const cache = freshCache();
  const both = await Promise.all([start(["-e", echo], { cache }), start(["-e", echo], { cache })]);
  for (const r of both) assert.equal(r.status, 7, r.stderr);
});

/** The cached binary below `cache`. */
const cached = (cache) =>
  path.join(cache, readdirSync(cache, { recursive: true }).find((f) => /[/\\]trimtest(\.exe)?$/.test(f)));

// A crash or a damaged CI cache restore leaves such files, and Linux hands an empty one to `sh`, which exits 0.
for (const [what, damage] of [
  ["missing", (binary) => rmSync(binary)],
  ["empty", (binary) => writeFileSync(binary, "")],
  ["cut short", (binary) => writeFileSync(binary, readFileSync(binary).subarray(0, 12))],
  ["zeroed", (binary) => writeFileSync(binary, Buffer.alloc(statSync(binary).size))],
  [
    "changed past its first bytes, at the same length",
    (binary) => {
      const bytes = readFileSync(binary);
      bytes[bytes.length - 2] ^= 1;
      writeFileSync(binary, bytes);
    },
  ],
  // The top bit of a word is the one a multiplying checksum loses most easily.
  [
    "changed in two high bits",
    (binary) => {
      const bytes = readFileSync(binary);
      bytes[15] ^= 0x80;
      bytes[23] ^= 0x80;
      writeFileSync(binary, bytes);
    },
  ],
]) {
  test(`a cached binary that is ${what} is downloaded again`, async () => {
    served = pkg.bytes;
    const first = await start(["-e", ""]);
    assert.equal(first.status, 0, first.stderr);
    const binary = cached(first.cache);
    await unlocked(() => damage(binary));
    const before = requests;
    const second = await start(["-e", echo], { cache: first.cache });
    assert.equal(second.status, 7, second.stderr);
    assert.equal(requests, before + 1);
  });
}

test("what an interrupted download left behind is removed, but not another run's", async () => {
  served = pkg.bytes;
  const first = await start(["-e", ""]);
  const binary = cached(first.cache);
  const [stale, running] = [".download-stale", ".download-running"].map((d) => path.join(path.dirname(binary), d));
  for (const dir of [stale, running]) mkdirSync(dir);
  const long = new Date(Date.now() - 2 * 24 * 3600 * 1000);
  utimesSync(stale, long, long);
  await unlocked(() => rmSync(binary));
  const second = await start(["-e", ""], { cache: first.cache });
  assert.equal(second.status, 0, second.stderr);
  assert.equal(existsSync(stale), false);
  assert.equal(existsSync(running), true);
});

// On Windows a file that was just deleted or written can stay busy for a moment (a scanner, a delete that is still
// pending), and renaming onto it fails. A directory in the way fails the rename on every system, and is cleared
// 1.5 s after the launcher has unpacked and tried once. A launcher that gives up at the first failure has exited by
// then, which the test checks, so the launcher has to try again.
test("a rename that fails for a moment is tried again", async () => {
  served = pkg.bytes;
  const first = await start(["-e", ""]);
  const binary = cached(first.cache);
  const entry = path.dirname(binary);
  await unlocked(() => rmSync(binary));
  rmSync(`${binary}.check`);
  mkdirSync(binary);
  writeFileSync(path.join(binary, "busy"), "");
  const exe = path.basename(binary);
  let exited = false;
  let waited = false;
  const waiting = setInterval(() => {
    const unpacked = readdirSync(entry, { withFileTypes: true }).filter((e) => e.isDirectory() && e.name.startsWith(".download-"));
    if (!unpacked.some((d) => existsSync(path.join(entry, d.name, `trimtest-${host}`, exe)))) return;
    clearInterval(waiting);
    setTimeout(() => {
      waited = !exited;
      rmSync(binary, { recursive: true, force: true });
    }, 1500);
  }, 20);
  try {
    const run = start(["-e", ""], { cache: first.cache });
    run.then(() => (exited = true));
    const second = await run;
    assert.ok(waited, "the launcher gave up before the rename could succeed");
    assert.equal(second.status, 0, second.stderr);
  } finally {
    clearInterval(waiting);
  }
});

// GNU tar run as root restores the archive's owner, and fails where root may not `chown`.
test("unpacking does not restore the archive's owner", { skip: windows }, async () => {
  served = pkg.bytes;
  const bin = path.join(root, "strict-tar");
  mkdirSync(bin);
  writeFileSync(
    path.join(bin, "tar"),
    `#!/bin/sh\ncase "$1" in *o*) PATH='${process.env.PATH}'; exec tar "$@" ;; esac\necho 'Cannot change ownership' >&2\nexit 2\n`,
  );
  chmodSync(path.join(bin, "tar"), 0o755);
  const r = await start(["-e", echo], { env: { PATH: `${bin}${path.delimiter}${process.env.PATH}` } });
  assert.equal(r.status, 7, r.stderr);
});

test("a tampered archive is refused and not cached", async () => {
  served = Buffer.concat([pkg.bytes, Buffer.from("tampered")]);
  const r = await start(["-e", echo]);
  assert.equal(r.status, 1, r.stderr);
  assert.match(r.stderr, /checksum mismatch/);
  assert.equal(r.stdout, "");
  assert.deepEqual(files(r.cache), []);
});

test("a failed download fails with the URL", async () => {
  served = null;
  const r = await start(["--version"]);
  assert.equal(r.status, 1, r.stderr);
  assert.match(r.stderr, new RegExp(`${base}/${pkg.archive}.*404`));
  assert.deepEqual(files(r.cache), []);
});

test("an unreachable server fails", async () => {
  const r = await start(["--version"], { env: { TRIMTEST_BASE_URL: "http://127.0.0.1:1" } });
  assert.equal(r.status, 1, r.stderr);
  assert.match(r.stderr, /^trimtest: /m);
});

test("a platform without a binary fails", async () => {
  const other = packageFor(host === targets["linux-x64"] ? targets["linux-arm64"] : targets["linux-x64"]);
  const r = await start(["--version"], { command: other.command });
  assert.equal(r.status, 1, r.stderr);
  assert.match(r.stderr, /no prebuilt binary/);
});

test("a binary killed by a signal does not look like success", { skip: windows }, async () => {
  served = pkg.bytes;
  for (const signal of ["SIGTERM", "SIGINT", "SIGHUP", "SIGKILL"]) {
    const r = await start(["-e", `process.kill(process.pid, '${signal}')`]);
    assert.equal(r.signal, signal, r.stderr);
  }
});

test("a signal sent to the launcher reaches the binary", { skip: windows }, async () => {
  served = pkg.bytes;
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    const script = `process.on('${signal}', () => { console.log('got it'); process.exit(5); }); console.log('ready'); setInterval(() => {}, 1000)`;
    const r = await start(["-e", script], { onReady: (child) => child.kill(signal) });
    assert.equal(r.stdout, "ready\ngot it\n", `${signal}: ${r.stderr}`);
    assert.equal(r.status, 5);
  }
});

test("a SIGHUP ignored when the launcher starts stays ignored, as under nohup", { skip: windows }, async () => {
  served = pkg.bytes;
  // `--sh` makes the stand-in a shell: Node would reset the signal it inherited.
  const r = await start(["--sh", "kill -HUP $$; echo survived"], { under: ["/bin/sh", "-c", `trap '' HUP; exec "$0" "$@"`] });
  assert.equal(r.status, 0, `${r.signal} ${r.stderr}`);
  assert.equal(r.stdout, "survived\n");
});
