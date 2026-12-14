import { test } from 'node:test';
import assert from 'node:assert/strict';
import { plainMarkdown } from './plain-markdown.mjs';

test('tabs become headings and MDX imports are dropped', () => {
  const mdx = [
    "import { Tabs, TabItem } from '@astrojs/starlight/components';",
    '',
    '<Tabs syncKey="install">',
    '<TabItem label="macOS and Linux" icon="linux">',
    '',
    '```bash',
    'curl x | sh',
    '```',
    '',
    '</TabItem>',
    '<TabItem label="npm">',
    '',
    'Pin it.',
    '',
    '</TabItem>',
    '</Tabs>',
    '',
    '## After',
  ].join('\n');

  assert.equal(
    plainMarkdown(mdx),
    ['### macOS and Linux', '', '```bash', 'curl x | sh', '```', '', '### npm', '', 'Pin it.', '', '## After'].join('\n'),
  );
});

test('code blocks are left exactly as written', () => {
  const md = ['```js', "import x from 'y';", '</Tabs>', '', '', '```', '~~~~', '<TabItem label="a">', '```', '~~~~'].join('\n');
  assert.equal(plainMarkdown(md), md);
});

test('prose that starts with "import" is kept', () => {
  const md = 'import edges are read from source.';
  assert.equal(plainMarkdown(md), md);
});

test('diagram components are dropped from the plain markdown', () => {
  const mdx = ["import TraceFlow from '../../../components/TraceFlow.astro';", '', '## Python', '', '<TraceFlow id="python" />', '', 'Text.'].join('\n');
  assert.equal(plainMarkdown(mdx), ['## Python', '', 'Text.'].join('\n'));
});
