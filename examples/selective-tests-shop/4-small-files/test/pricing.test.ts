import { expect, test } from "vitest";
import { total } from "../src/pricing";
test("pricing", () => { expect(total([5000])).toBe(6000); });
