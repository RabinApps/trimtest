import test from 'node:test';
import assert from 'node:assert/strict';
import { defaultInstallTab } from './install-default.mjs';

const WIN = 'Windows';
const UNIX = 'macOS and Linux';

test('desktop platforms map to their install tab', () => {
  assert.equal(defaultInstallTab('Windows', ''), WIN);
  assert.equal(defaultInstallTab('Win32', ''), WIN);
  assert.equal(defaultInstallTab('macOS', ''), UNIX);
  assert.equal(defaultInstallTab('MacIntel', ''), UNIX);
  assert.equal(defaultInstallTab('Linux x86_64', ''), UNIX);
});

test('falls back to the user agent when the platform is empty', () => {
  assert.equal(defaultInstallTab('', 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'), WIN);
  assert.equal(defaultInstallTab('', 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)'), UNIX);
  assert.equal(defaultInstallTab('', 'Mozilla/5.0 (X11; Linux x86_64)'), UNIX);
});

test('phones and unknown systems keep the page default', () => {
  assert.equal(defaultInstallTab('iPhone', 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)'), null);
  assert.equal(defaultInstallTab('Linux armv8l', 'Mozilla/5.0 (Linux; Android 14; Pixel 8)'), null);
  assert.equal(defaultInstallTab('', 'Mozilla/5.0 (iPad; CPU OS 17_0 like Mac OS X)'), null);
  assert.equal(defaultInstallTab('', ''), null);
  assert.equal(defaultInstallTab(undefined, undefined), null);
});
