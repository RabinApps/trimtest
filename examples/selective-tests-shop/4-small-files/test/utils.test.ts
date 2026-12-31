import { expect, test } from "vitest";
import { formatMoney } from "../src/money";
import { formatDate } from "../src/date";
import { slugify } from "../src/slug";
test("utils", () => { expect(formatMoney(1234)).toBe("$12.34"); expect(formatDate(new Date(0))).toBe("1970-01-01"); expect(slugify("A b")).toBe("a-b"); });
