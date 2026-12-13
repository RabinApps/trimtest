import { test } from 'node:test';
import assert from 'node:assert/strict';
import { assemble } from './changelog.mjs';

const base = '# Changelog\n\n## Unreleased\n\n- Old entry.\n\n## 0.1.0 - 2026-01-01\n\n- First.\n';

test('moves unreleased entries and fragments into one version section', () => {
  assert.equal(
    assemble(base, ['- A.\n', '- B,\n  continued.\n- C.\n'], '0.2.0', '2026-02-02'),
    '# Changelog\n\n## 0.2.0 - 2026-02-02\n\n- Old entry.\n- A.\n- B,\n  continued.\n- C.\n\n## 0.1.0 - 2026-01-01\n\n- First.\n',
  );
});

test('works once the Unreleased heading is gone', () => {
  const log = '# Changelog\n\n## 0.1.0 - 2026-01-01\n\n- First.\n';
  assert.equal(assemble(log, ['- A.'], '0.2.0', '2026-02-02'),
    '# Changelog\n\n## 0.2.0 - 2026-02-02\n\n- A.\n\n## 0.1.0 - 2026-01-01\n\n- First.\n');
});

test('refuses to drop or duplicate anything', () => {
  assert.throws(() => assemble(base, [], '0.1.0', '2026-02-02'), /already/);
  assert.throws(() => assemble('# Changelog\n', [], '0.2.0', '2026-02-02'), /nothing/);
  assert.throws(() => assemble(base, ['A without a bullet.'], '0.2.0', '2026-02-02'), /start with "- "/);
});
