/** Types and parsing for `trimtest select --json`. Pure: no VS Code, no I/O. */

export interface SelectedTest {
  test: string;
  reason: string;
  reasons: string[];
  rank: number;
  tier: string;
}

export interface AdapterSelection {
  adapter: string;
  /** null, or the reason the whole project was selected. */
  full: string | null;
  total_tests: number;
  selected: SelectedTest[];
}

export interface Selection {
  baseline: string;
  changed: string[];
  unobserved: string[];
  adapters: AdapterSelection[];
  uncertain: boolean;
  uncertain_reasons: string[];
}

const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);

/**
 * Parse the JSON printed by `select --json`. Unknown fields are ignored (the schema may grow); missing optional
 * fields get safe defaults. Throws an Error with a readable message when the shape is unusable.
 */
export function parseSelection(text: string): Selection {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    throw new Error('trimtest printed output that is not valid JSON');
  }
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    throw new Error('trimtest JSON output is not an object');
  }
  const o = raw as Record<string, unknown>;
  if (!Array.isArray(o.adapters)) {
    throw new Error('trimtest JSON output has no "adapters" list');
  }
  const adapters: AdapterSelection[] = o.adapters.map((a, i) => {
    if (typeof a !== 'object' || a === null) {
      throw new Error(`adapters[${i}] is not an object`);
    }
    const r = a as Record<string, unknown>;
    const selected = (Array.isArray(r.selected) ? r.selected : []).flatMap((s): SelectedTest[] => {
      if (typeof s !== 'object' || s === null) return [];
      const t = s as Record<string, unknown>;
      if (typeof t.test !== 'string') return [];
      const reason = typeof t.reason === 'string' ? t.reason : '';
      const reasons = strings(t.reasons);
      return [
        {
          test: t.test,
          reason,
          reasons: reasons.length > 0 ? reasons : reason ? [reason] : [],
          rank: typeof t.rank === 'number' ? t.rank : 0,
          tier: typeof t.tier === 'string' ? t.tier : '',
        },
      ];
    });
    return {
      adapter: typeof r.adapter === 'string' ? r.adapter : 'unknown',
      full: typeof r.full === 'string' ? r.full : null,
      total_tests: typeof r.total_tests === 'number' ? r.total_tests : selected.length,
      selected,
    };
  });
  return {
    baseline: typeof o.baseline === 'string' ? o.baseline : '',
    changed: strings(o.changed),
    unobserved: strings(o.unobserved),
    adapters,
    uncertain: o.uncertain === true,
    uncertain_reasons: strings(o.uncertain_reasons),
  };
}
