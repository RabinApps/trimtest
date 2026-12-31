import { formatDate, formatMoney } from "./utils";
export function invoiceLine(d: Date, cents: number) { return `${formatDate(d)} ${formatMoney(cents)}`; }
