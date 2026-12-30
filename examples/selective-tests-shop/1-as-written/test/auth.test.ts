import { expect, test } from "vitest";
import { canEdit } from "../src/index";
test("auth", () => { expect(canEdit("viewer")).toBe(false); });
