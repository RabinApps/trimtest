/** Pure view-model builders: tree, status bar text, warnings. */
import { Selection } from './selection';

export interface TestNode {
  kind: 'test';
  adapter: string;
  test: string;
  /** Primary reason, shown as the tree description. */
  description: string;
  /** Every reason, shown as the tooltip. */
  tooltip: string;
}

export interface AdapterNode {
  kind: 'adapter';
  adapter: string;
  label: string;
  /** Set when trimtest selected the whole project for this adapter. */
  full: string | null;
  description: string;
  children: TestNode[];
}

export function buildTree(sel: Selection): AdapterNode[] {
  return sel.adapters
    .filter((a) => a.full !== null || a.selected.length > 0)
    .map((a) => {
      const children: TestNode[] = [...a.selected]
        .sort((x, y) => x.rank - y.rank || x.test.localeCompare(y.test))
        .map((s) => ({
          kind: 'test' as const,
          adapter: a.adapter,
          test: s.test,
          description: s.reason,
          tooltip: s.reasons.map((r) => `- ${r}`).join('\n'),
        }));
      const description = a.full !== null ? `full run: ${a.full}` : `${children.length} of ${a.total_tests}`;
      return { kind: 'adapter' as const, adapter: a.adapter, label: a.adapter, full: a.full, description, children };
    });
}

export interface Status {
  text: string;
  tooltip: string;
}

export function isFull(sel: Selection): boolean {
  return sel.adapters.some((a) => a.full !== null);
}

/** Number of tests that would run. A full adapter counts all of its tests. */
export function affectedCount(sel: Selection): number {
  return sel.adapters.reduce((n, a) => n + (a.full !== null ? a.total_tests : a.selected.length), 0);
}

export function statusText(sel: Selection): Status {
  const n = affectedCount(sel);
  const tooltip = sel.changed.length > 0 ? `Changed: ${sel.changed.join(', ')}` : 'No changed files';
  if (isFull(sel)) return { text: 'full run', tooltip };
  return { text: n === 1 ? '1 test affected' : `${n} tests affected`, tooltip };
}

/** Reasons trimtest runs more than the diff alone suggests. Empty means no warning. */
export function warnings(sel: Selection): string[] {
  const out: string[] = [];
  if (sel.unobserved.length > 0) {
    out.push(`No test is known to reach: ${sel.unobserved.join(', ')}`);
  }
  for (const a of sel.adapters) {
    if (a.full !== null) out.push(`${a.adapter} runs everything: ${a.full}`);
  }
  for (const r of sel.uncertain_reasons) out.push(r);
  return out;
}
