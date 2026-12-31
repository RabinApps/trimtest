// Turn the release archives into the npm packages:
//   node packaging/npm/build.mjs <archive-dir> <version> <out-dir> [--allow-missing]
// Writes <out-dir>/cli (the launcher and its install step, `@trimtest/cli`) and <out-dir>/<platform>-<arch> (one binary each). Every archive must
// be present and match its .sha256; --allow-missing, for trying this out locally, packages only those present.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.join(here, "..", "..");

const PLATFORMS = [
  { os: "darwin", cpu: "arm64", target: "aarch64-apple-darwin" },
  { os: "darwin", cpu: "x64", target: "x86_64-apple-darwin" },
  { os: "linux", cpu: "arm64", target: "aarch64-unknown-linux-musl" },
  { os: "linux", cpu: "x64", target: "x86_64-unknown-linux-musl" },
  { os: "win32", cpu: "arm64", target: "aarch64-pc-windows-msvc" },
  { os: "win32", cpu: "x64", target: "x86_64-pc-windows-msvc" },
];

const args = process.argv.slice(2);
const allowMissing = args.includes("--allow-missing");
const [archives, version, out] = args.filter((a) => a !== "--allow-missing");
if (!out) {
  console.error("usage: node build.mjs <archive-dir> <version> <out-dir> [--allow-missing]");
  process.exit(2);
}

const common = {
  version,
  license: "Apache-2.0",
  homepage: "https://trimtest.dev",
  // npm trusted publishing rejects a package whose repository is not the one that published it.
  repository: { type: "git", url: "git+https://github.com/RabinApps/trimtest.git" },
  bugs: { url: "https://github.com/RabinApps/trimtest/issues" },
  // `npm fund` lists these.
  funding: [
    { type: "github", url: "https://github.com/sponsors/RabinApps" },
    { type: "individual", url: "https://trimtest.dev/project/support/" },
  ],
};

// What the platform packages' pages say besides what they are; the launcher's README (README.md) has its own.
const links = `## Links

- Documentation: <https://trimtest.dev>
- Source: <https://github.com/RabinApps/trimtest>
- Issues: <https://github.com/RabinApps/trimtest/issues>
- Support the project: <https://trimtest.dev/project/support/>

Sponsored by [SupDesk](https://supdesk.app), the feedback and support console for solo founders, devs and small teams.
`;

function write(dir, manifest, readme) {
  writeFileSync(path.join(dir, "package.json"), JSON.stringify({ ...manifest, ...common }, null, 2) + "\n");
  writeFileSync(path.join(dir, "README.md"), readme);
  copyFileSync(path.join(repo, "LICENSE"), path.join(dir, "LICENSE"));
}

const built = [];
for (const { os, cpu, target } of PLATFORMS) {
  const name = `trimtest-${target}`;
  const archive = path.resolve(archives, `${name}.${os === "win32" ? "zip" : "tar.gz"}`);
  if (!existsSync(archive)) {
    if (allowMissing) continue;
    throw new Error(`missing release archive ${archive}`);
  }
  const want = readFileSync(`${archive}.sha256`, "utf8").trim().split(/\s+/)[0];
  const got = createHash("sha256").update(readFileSync(archive)).digest("hex");
  if (want !== got) throw new Error(`checksum mismatch for ${archive}: expected ${want}, got ${got}`);

  const tmp = mkdtempSync(path.join(tmpdir(), "trimtest-npm-"));
  try {
    if (os === "win32") execFileSync("unzip", ["-q", archive, "-d", tmp]);
    else execFileSync("tar", ["xzf", archive, "-C", tmp]);
    const exe = os === "win32" ? "trimtest.exe" : "trimtest";
    const dir = path.join(out, `${os}-${cpu}`);
    mkdirSync(path.join(dir, "bin"), { recursive: true });
    copyFileSync(path.join(tmp, name, exe), path.join(dir, "bin", exe));
    chmodSync(path.join(dir, "bin", exe), 0o755);
    write(
      dir,
      { name: `@trimtest/${os}-${cpu}`, description: `The trimtest binary for ${os} ${cpu}.`, os: [os], cpu: [cpu] },
      `# @trimtest/${os}-${cpu}\n\nThe [trimtest](https://www.npmjs.com/package/@trimtest/cli) binary for ${os} ${cpu}. Install \`@trimtest/cli\` instead.\n\n${links}`,
    );
    built.push(`@trimtest/${os}-${cpu}`);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}
if (built.length === 0) throw new Error(`no release archives in ${archives}`);

const main = path.join(out, "cli");
mkdirSync(path.join(main, "bin"), { recursive: true });
copyFileSync(path.join(here, "launcher.js"), path.join(main, "bin", "trimtest.js"));
chmodSync(path.join(main, "bin", "trimtest.js"), 0o755);
copyFileSync(path.join(here, "install.js"), path.join(main, "install.js"));
write(
  main,
  {
    // The command stays `trimtest`; npm refuses that as a package name (too similar to `trim-test`).
    name: "@trimtest/cli",
    description: "Run only the tests affected by a code change: test impact analysis for Python, JS/TS, Rust, Go, JVM, Swift, C/C++ and more.",
    keywords: ["testing", "test-selection", "test-impact-analysis", "affected-tests", "jest", "vitest", "playwright", "github-actions", "ci", "monorepo", "coverage"],
    bin: { trimtest: "bin/trimtest.js" },
    scripts: { postinstall: "node install.js" },
    engines: { node: ">=16" },
    // Exact versions: the launcher and the binary are one release.
    optionalDependencies: Object.fromEntries(built.map((name) => [name, version])),
  },
  readFileSync(path.join(here, "README.md"), "utf8"),
);
console.log(`built @trimtest/cli ${version} and ${built.join(", ")} in ${out}`);
