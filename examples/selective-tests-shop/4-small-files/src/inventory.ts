import { insert, rows } from "./db";
export function reserve(sku: string) { insert("reserved", sku); }
export function reserved() { return rows("reserved").length; }
