import { expect, test } from "vitest";
import { formatMoney, formatDate, slugify } from "../src/index";
test("utils", () => { expect(formatMoney(1234)).toBe("$12.34"); expect(formatDate(new Date(0))).toBe("1970-01-01"); expect(slugify("A b")).toBe("a-b"); });
