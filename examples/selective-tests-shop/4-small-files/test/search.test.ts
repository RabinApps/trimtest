import { expect, test } from "vitest";
import { matches } from "../src/search";
test("search", () => { expect(matches("red", "Big Red Bag")).toBe(true); });
