import { expect, test } from "vitest";
import { shippingFor } from "../src/shipping";
test("shipping", () => { expect(shippingFor(6000)).toBe(0); expect(shippingFor(100)).toBe(499); });
