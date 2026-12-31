import { sum } from "./utils";
import { taxFor } from "./tax";
import { shippingFor } from "./shipping";
export function total(items: number[]) { const s = sum(items); return s + taxFor(s) + shippingFor(s); }
