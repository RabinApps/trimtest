import { beforeEach, expect, test } from "vitest";
import { reserve, reserved, resetDb } from "../src/index";
beforeEach(() => resetDb());
test("inventory", () => { reserve("a"); expect(reserved()).toBe(1); });
