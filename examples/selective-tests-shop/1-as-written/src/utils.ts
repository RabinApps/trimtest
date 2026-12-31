export function formatMoney(cents: number) { return `$${(cents / 100).toFixed(2)}`; }
export function formatDate(d: Date) { return d.toISOString().slice(0, 10); }
export function slugify(s: string) { return s.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-"); }
export function sum(xs: number[]) { return xs.reduce((a, b) => a + b, 0); }
