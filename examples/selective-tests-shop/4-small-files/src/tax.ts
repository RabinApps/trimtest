export function taxFor(cents: number, rate = 0.2) { return Math.round(cents * rate); }
