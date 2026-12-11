// Fill the formula template with a release's version and archive hashes:
//   node packaging/homebrew/build.mjs <SHA256SUMS> <version> <formula-out>
// A formula that already has a newer version is left alone, so re-running an old release cannot downgrade the tap.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const [sums, version, out] = process.argv.slice(2);
if (!out) {
  console.error("usage: node build.mjs <SHA256SUMS> <version> <formula-out>");
  process.exit(2);
}

function fail(message) {
  console.error(message);
  process.exit(1);
}

const STABLE = /^\d+\.\d+\.\d+$/;
if (!STABLE.test(version)) fail(`not a stable version: ${version}`);

const published = existsSync(out) && readFileSync(out, "utf8").match(/\/releases\/download\/v(\d+\.\d+\.\d+)\//)?.[1];
if (published && published.localeCompare(version, "en", { numeric: true }) > 0) {
  console.log(`${out} already has ${published}, newer than ${version}; leaving it`);
  process.exit(0);
}

const hashes = new Map(
  readFileSync(sums, "utf8")
    .split("\n")
    .map((line) => line.trim().split(/\s+/))
    .filter(([hash, file]) => file && /^[0-9a-f]{64}$/.test(hash))
    .map(([hash, file]) => [file, hash]),
);

const template = readFileSync(path.join(path.dirname(fileURLToPath(import.meta.url)), "trimtest.rb"), "utf8");
const formula = template
  .replace(/@SHA256_([\w-]+)@/g, (_, target) => {
    const file = `trimtest-${target}.tar.gz`;
    return hashes.get(file) ?? fail(`no checksum for ${file} in ${sums}`);
  })
  .replaceAll("@VERSION@", version);
writeFileSync(out, formula);
