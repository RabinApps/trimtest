import { formatMoney } from "./money";
export const outbox: string[] = [];
export function sendReceipt(to: string, cents: number) { outbox.push(`${to}: ${formatMoney(cents)}`); }
