// Generates pages from files that live elsewhere in the repository, so the docs cannot drift from them.
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { trimfuzzPages } from '../src/lib/trimfuzz.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '../..');
const out = resolve(here, '../src/content/docs');

const changelog = readFileSync(resolve(repo, 'CHANGELOG.md'), 'utf8').replace(/^# Changelog\s*/, '');
const page = `---
title: Changelog
description: "trimtest release notes: new language and runner support, selection and soundness fixes, and changes to CI behaviour in each version."
---

${changelog.replace(/^## /gm, '## ').trim()}
`;
mkdirSync(resolve(out, 'trust'), { recursive: true });
writeFileSync(resolve(out, 'trust/changelog.md'), page);
console.log('synced trust/changelog.md');

mkdirSync(resolve(out, 'trimfuzz'), { recursive: true });
for (const { id, text } of trimfuzzPages(readFileSync(resolve(repo, 'trimfuzz/README.md'), 'utf8'))) {
  writeFileSync(resolve(out, `trimfuzz/${id}.md`), text);
  console.log(`synced trimfuzz/${id}.md`);
}
