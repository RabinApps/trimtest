import { expect, test } from "vitest";
import { insert, rows } from "../src/index";
test("db", () => { insert("t", 1); expect(rows("t")).toEqual([1]); });
