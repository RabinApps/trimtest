import { expect, test } from "vitest";
import { matches } from "../src/index";
test("search", () => { expect(matches("red", "Big Red Bag")).toBe(true); });
