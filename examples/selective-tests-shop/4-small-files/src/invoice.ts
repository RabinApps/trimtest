import { formatDate } from "./date";
import { formatMoney } from "./money";
export function invoiceLine(d: Date, cents: number) { return `${formatDate(d)} ${formatMoney(cents)}`; }
