import { insert } from "./db";
import { reserve } from "./inventory";
import { sendReceipt } from "./email";
import { total } from "./pricing";
export function checkout(to: string, items: number[]) {
  if (items.length === 0) throw new Error("empty cart");
  const cents = total(items);
  reserve("sku"); insert("orders", { to, cents }); sendReceipt(to, cents);
  return cents;
}
