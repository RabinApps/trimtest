import { expect, test } from "vitest";
import { taxFor } from "../src/tax";
test("tax", () => { expect(taxFor(1000)).toBe(200); });
