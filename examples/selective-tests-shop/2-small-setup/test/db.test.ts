import { beforeEach, expect, test } from "vitest";
import { insert, rows, resetDb } from "../src/index";
beforeEach(() => resetDb());
test("db", () => { insert("t", 1); expect(rows("t")).toEqual([1]); });
