import { beforeEach, expect, test } from "vitest";
import { checkout } from "../src/checkout";
import { resetDb } from "../src/db";
beforeEach(() => resetDb());
test("checkout", () => { expect(checkout("a@example.com", [5000])).toBe(6000); expect(() => checkout("a", [])).toThrow("empty cart"); });
