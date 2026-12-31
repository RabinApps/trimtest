import { expect, test } from "vitest";
import { invoiceLine } from "../src/invoice";
test("invoice", () => { expect(invoiceLine(new Date(0), 100)).toBe("1970-01-01 $1.00"); });
