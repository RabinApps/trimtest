import { sum, taxFor, shippingFor } from "./index";
export function total(items: number[]) { const s = sum(items); return s + taxFor(s) + shippingFor(s); }
