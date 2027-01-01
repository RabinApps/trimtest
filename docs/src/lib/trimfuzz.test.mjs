import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { trimfuzzPages } from './trimfuzz.mjs';

const readme = readFileSync(new URL('../../../trimfuzz/README.md', import.meta.url), 'utf8');
const page = (id, text = readme) => trimfuzzPages(text).find((p) => p.id === id).text;

test('every page has a title, a description and text', () => {
  for (const { id, text } of trimfuzzPages(readme)) {
    assert.match(text, /^---\ntitle: ".+"\ndescription: ".+"\n/, id);
    assert.ok(text.length > 500, id);
  }
});

test('a comment in an example is not a heading, and subsections move up', () => {
  const text = page('apis', readme.replace('\n## APIs\n', '\n## APIs\n\n```sh\n## not a heading\n```\n'));
  assert.match(text, /^## not a heading$/m);
  assert.match(text, /^## Limits of this$/m);
});

test('pages of two sections keep their headings, but not one that repeats the title', () => {
  assert.match(page('limits'), /^## Safety$/m);
  assert.match(page('limits'), /^## Limits$/m);
  assert.match(page('config'), /^## What counts as a failure$/m);
  assert.doesNotMatch(page('config'), /^## trimfuzz\.toml$/m);
});

test('a section without a page, a page without its section, and a relative link stop the build', () => {
  assert.throws(() => trimfuzzPages(`${readme}\n## Games\n\nNew.\n`), /no page shows: Games/);
  assert.throws(() => trimfuzzPages(readme.replace('## Websites', '## Sites')), /Sites|Websites/);
  assert.throws(() => trimfuzzPages(readme.replace('## APIs\n', '## APIs\n\n[x](#databases)\n')), /relative link/);
});
