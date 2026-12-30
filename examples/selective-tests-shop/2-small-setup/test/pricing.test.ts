import { expect, test } from "vitest";
import { total } from "../src/index";
test("pricing", () => { expect(total([5000])).toBe(6000); });
