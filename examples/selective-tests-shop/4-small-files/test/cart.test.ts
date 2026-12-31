import { expect, test } from "vitest";
import { cartTotal } from "../src/cart";
test("cart", () => { expect(cartTotal([1, 2])).toBe(3); });
