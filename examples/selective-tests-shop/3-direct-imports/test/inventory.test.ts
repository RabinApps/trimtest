import { beforeEach, expect, test } from "vitest";
import { reserve, reserved } from "../src/inventory";
import { resetDb } from "../src/db";
beforeEach(() => resetDb());
test("inventory", () => { reserve("a"); expect(reserved()).toBe(1); });
