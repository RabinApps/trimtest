import test from 'node:test';
import assert from 'node:assert/strict';
import { parseSelection } from '../src/selection';
import { affectedCount, buildTree, statusText, warnings } from '../src/model';
import { describeFailure, exec, explainArgs, runArgs, selectArgs } from '../src/cli';

const SAMPLE = JSON.stringify({
  baseline: 'map e6161e595f',
  changed: ['tests/test_a.py', 'util.py'],
  unobserved: [],
  adapters: [
    {
      adapter: 'pytest',
      full: null,
      total_tests: 4,
      selected: [
        { test: 'tests/test_b.py', reason: 'util.py -> tests/test_b.py', rank: 2, reasons: ['util.py -> tests/test_b.py'], tier: 'static' },
        { test: 'tests/test_a.py', reason: 'test changed', rank: 1, reasons: ['test changed', 'util.py -> tests/test_a.py'], tier: 'static' },
      ],
    },
    { adapter: 'vitest', full: null, total_tests: 3, selected: [] },
  ],
  future_field: 1,
});

test('parseSelection reads the documented schema and ignores unknown fields', () => {
  const s = parseSelection(SAMPLE);
  assert.equal(s.baseline, 'map e6161e595f');
  assert.equal(s.adapters[0].selected.length, 2);
  assert.equal(s.uncertain, false);
});

test('parseSelection rejects garbage', () => {
  assert.throws(() => parseSelection('nope'), /not valid JSON/);
  assert.throws(() => parseSelection('[]'), /not an object/);
  assert.throws(() => parseSelection('{}'), /adapters/);
});

test('parseSelection falls back to reason when reasons is missing', () => {
  const s = parseSelection(JSON.stringify({ adapters: [{ adapter: 'x', selected: [{ test: 't', reason: 'r' }] }] }));
  assert.deepEqual(s.adapters[0].selected[0].reasons, ['r']);
});

test('buildTree groups by adapter, orders by rank, drops empty adapters', () => {
  const tree = buildTree(parseSelection(SAMPLE));
  assert.equal(tree.length, 1);
  assert.equal(tree[0].adapter, 'pytest');
  assert.equal(tree[0].description, '2 of 4');
  assert.deepEqual(tree[0].children.map((c) => c.test), ['tests/test_a.py', 'tests/test_b.py']);
  assert.equal(tree[0].children[0].description, 'test changed');
  assert.equal(tree[0].children[0].tooltip, '- test changed\n- util.py -> tests/test_a.py');
});

test('status text counts tests and reports full runs', () => {
  assert.equal(statusText(parseSelection(SAMPLE)).text, '2 tests affected');
  const one = parseSelection(JSON.stringify({ adapters: [{ adapter: 'a', selected: [{ test: 't', reason: 'r' }] }] }));
  assert.equal(statusText(one).text, '1 test affected');
  const full = parseSelection(JSON.stringify({ adapters: [{ adapter: 'a', full: 'config changed', total_tests: 9, selected: [] }] }));
  assert.equal(statusText(full).text, 'full run');
  assert.equal(affectedCount(full), 9);
});

test('warnings cover unobserved, full and uncertain', () => {
  assert.deepEqual(warnings(parseSelection(SAMPLE)), []);
  const s = parseSelection(
    JSON.stringify({
      unobserved: ['gen.py'],
      uncertain_reasons: ['cannot run x'],
      adapters: [{ adapter: 'cargo', full: 'Cargo.toml changed', total_tests: 1, selected: [] }],
    }),
  );
  const w = warnings(s);
  assert.equal(w.length, 3);
  assert.match(w[0], /gen\.py/);
  assert.match(w[1], /cargo runs everything/);
});

test('argument builders use an args array with --root and no shell quoting', () => {
  const o = { binary: 'trimtest', root: '/my repo; rm -rf', baseRef: ' origin/main ', tier: 'static' };
  assert.deepEqual(selectArgs(o), ['--root', '/my repo; rm -rf', 'select', '--json', '--base', 'origin/main', '--tier', 'static']);
  assert.deepEqual(runArgs({ ...o, baseRef: '' }), ['--root', '/my repo; rm -rf', 'run', '--tier', 'static']);
  assert.deepEqual(explainArgs(o, '-weird.py'), ['--root', '/my repo; rm -rf', 'explain', '--', '-weird.py']);
});

test('missing binary and exit code 2 give readable messages; 0, 1 and 3 do not', async () => {
  const r = await exec('/nonexistent/trimtest-bin', [], process.cwd());
  assert.equal(r.code, null);
  assert.match(describeFailure(r, 'x') ?? '', /not found/);
  assert.match(describeFailure({ code: 2, stdout: '', stderr: 'bad config\nmore' }, 'x') ?? '', /bad config/);
  for (const code of [0, 1, 3]) assert.equal(describeFailure({ code, stdout: '', stderr: '' }, 'x'), null);
});

test('exec reports non-zero exit codes without throwing', async () => {
  const r = await exec(process.execPath, ['-e', 'process.stdout.write("hi");process.exit(3)'], process.cwd());
  assert.equal(r.code, 3);
  assert.equal(r.stdout, 'hi');
});
