import { insert, reserve, sendReceipt, total } from "./index";
export function checkout(to: string, items: number[]) {
  if (items.length === 0) throw new Error("empty cart");
  const cents = total(items);
  reserve("sku"); insert("orders", { to, cents }); sendReceipt(to, cents);
  return cents;
}
