// Usage: node docs/scripts/release-changelog.mjs <version>
// Run in the release pull request: writes the version section to CHANGELOG.md, deletes the fragments it used,
// and regenerates the docs changelog page.
import { readFileSync, writeFileSync, readdirSync, rmSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { assemble } from '../src/lib/changelog.mjs';

const repo = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const version = process.argv[2];
if (!version) throw new Error('usage: node docs/scripts/release-changelog.mjs <version>');

const dir = resolve(repo, 'changelog.d');
const files = readdirSync(dir).filter((f) => f.endsWith('.md') && f !== 'README.md').sort().map((f) => resolve(dir, f));
const log = resolve(repo, 'CHANGELOG.md');
const date = new Date().toISOString().slice(0, 10);
writeFileSync(log, assemble(readFileSync(log, 'utf8'), files.map((f) => readFileSync(f, 'utf8')), version, date));
files.forEach((f) => rmSync(f));
await import('./sync.mjs');
