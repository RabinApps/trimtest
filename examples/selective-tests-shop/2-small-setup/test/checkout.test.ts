import { beforeEach, expect, test } from "vitest";
import { checkout, resetDb } from "../src/index";
beforeEach(() => resetDb());
test("checkout", () => { expect(checkout("a@example.com", [5000])).toBe(6000); expect(() => checkout("a", [])).toThrow("empty cart"); });
