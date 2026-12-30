import { expect, test } from "vitest";
import { taxFor } from "../src/index";
test("tax", () => { expect(taxFor(1000)).toBe(200); });
