import { formatDate, formatMoney } from "./index";
export function invoiceLine(d: Date, cents: number) { return `${formatDate(d)} ${formatMoney(cents)}`; }
