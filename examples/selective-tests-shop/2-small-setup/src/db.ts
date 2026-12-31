const tables = new Map<string, unknown[]>();
export function resetDb() { tables.clear(); }
export function insert(table: string, row: unknown) { tables.set(table, [...rows(table), row]); }
export function rows(table: string): unknown[] { return tables.get(table) ?? []; }
