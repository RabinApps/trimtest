// Fails when a built page links to an internal path that does not exist in dist/.
import { readdirSync, readFileSync, existsSync, statSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const dist = resolve(dirname(fileURLToPath(import.meta.url)), '../dist');
const pages = [];
const walk = (d) => { for (const f of readdirSync(d)) { const p = join(d, f); statSync(p).isDirectory() ? walk(p) : p.endsWith('.html') && pages.push(p); } };
walk(dist);

const exists = (path) => {
  const clean = decodeURIComponent(path.split('#')[0].split('?')[0]);
  if (clean === '' ) return true;
  const base = join(dist, clean);
  return existsSync(base) && statSync(base).isFile() || existsSync(join(base, 'index.html')) || existsSync(base + '.html');
};

const bad = [];
for (const page of pages) {
  const html = readFileSync(page, 'utf8');
  for (const m of html.matchAll(/(?:href|src)="(\/[^"#]*[^"]*)"/g)) {
    const link = m[1];
    if (link.startsWith('//')) continue;
    if (!exists(link)) bad.push(`${page.replace(dist, '')} -> ${link}`);
  }
}
if (bad.length) {
  console.error(`broken internal links (${bad.length}):\n` + [...new Set(bad)].join('\n'));
  process.exit(1);
}
console.log(`checked ${pages.length} pages, no broken internal links`);
