import { expect, test } from "vitest";
import { reserve, reserved } from "../src/index";
test("inventory", () => { reserve("a"); expect(reserved()).toBe(1); });
