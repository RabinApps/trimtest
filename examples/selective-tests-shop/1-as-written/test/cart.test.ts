import { expect, test } from "vitest";
import { cartTotal } from "../src/index";
test("cart", () => { expect(cartTotal([1, 2])).toBe(3); });
