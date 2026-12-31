// Turn the release archives into the pub.dev package:
//   node packaging/pub/build.mjs <archive-dir> <version> <out-dir> [--allow-missing]
// The package holds no binary, only the launcher and the SHA-256 of each archive it may download. Every archive must be
// present and match its .sha256; --allow-missing, for trying this out locally, lists only those present.
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.join(here, "..", "..");

const TARGETS = [
  "aarch64-apple-darwin",
  "x86_64-apple-darwin",
  "aarch64-unknown-linux-musl",
  "x86_64-unknown-linux-musl",
  "aarch64-pc-windows-msvc",
  "x86_64-pc-windows-msvc",
];

const args = process.argv.slice(2);
const allowMissing = args.includes("--allow-missing");
const [archives, version, out] = args.filter((a) => a !== "--allow-missing");
if (!out) {
  console.error("usage: node build.mjs <archive-dir> <version> <out-dir> [--allow-missing]");
  process.exit(2);
}
// It is written into Dart and YAML sources.
if (!/^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(version)) throw new Error(`not a version: ${version}`);

const hashes = [];
for (const target of TARGETS) {
  const archive = path.resolve(archives, `trimtest-${target}.${target.includes("windows") ? "zip" : "tar.gz"}`);
  if (!existsSync(archive)) {
    if (allowMissing) continue;
    throw new Error(`missing release archive ${archive}`);
  }
  const want = readFileSync(`${archive}.sha256`, "utf8").trim().split(/\s+/)[0];
  const got = createHash("sha256").update(readFileSync(archive)).digest("hex");
  if (want !== got) throw new Error(`checksum mismatch for ${archive}: expected ${want}, got ${got}`);
  hashes.push([target, got]);
}
if (hashes.length === 0) throw new Error(`no release archives in ${archives}`);

function write(file, content) {
  mkdirSync(path.dirname(path.join(out, file)), { recursive: true });
  writeFileSync(path.join(out, file), content);
}

write(
  "pubspec.yaml",
  `name: trimtest
version: ${version}
description: "Run only the tests affected by a code change: test impact analysis for Dart, Flutter, Python, JS/TS, Rust, Go, JVM, Swift, C/C++ and more."
homepage: https://trimtest.dev
documentation: https://trimtest.dev
repository: https://github.com/RabinApps/trimtest
issue_tracker: https://github.com/RabinApps/trimtest/issues
funding:
  - https://github.com/sponsors/RabinApps
  - https://trimtest.dev/project/support/
topics:
  - testing
  - test-selection
  - ci

environment:
  sdk: ^3.0.0

platforms:
  linux:
  macos:
  windows:

dependencies:
  crypto: ^3.0.0

executables:
  trimtest:
`,
);
write(
  "lib/src/release.dart",
  `// Written by packaging/pub/build.mjs from the release archives.

const version = '${version}';

/// The SHA-256 of each release archive, by target.
const archives = {
${hashes.map(([target, hash]) => `  '${target}': '${hash}',\n`).join("")}};
`,
);
// All releases: pub.dev shows only the newest package's changelog. Its links to docs pages are relative to the docs site.
write("CHANGELOG.md", readFileSync(path.join(repo, "CHANGELOG.md"), "utf8").replaceAll("](/", "](https://trimtest.dev/"));
write("README.md", readFileSync(path.join(here, "README.md")));
write("bin/trimtest.dart", readFileSync(path.join(here, "launcher.dart")));
// The example pub.dev shows on the package page: it runs the command the package installs.
write(
  "example/trimtest_example.dart",
  `// Runs the trimtest command of this package. Install it first:
//   dart pub global activate trimtest
import 'dart:io';

void main() async {
  final result = await Process.run('dart', ['pub', 'global', 'run', 'trimtest:trimtest', '--version']);
  stdout.write(result.stdout);
  stderr.write(result.stderr);
  exitCode = result.exitCode;
}
`,
);
copyFileSync(path.join(repo, "LICENSE"), path.join(out, "LICENSE"));
console.log(`built trimtest ${version} for ${hashes.map(([target]) => target).join(", ")} in ${out}`);
