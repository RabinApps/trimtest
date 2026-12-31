import { expect, test } from "vitest";
import { canEdit } from "../src/auth";
test("auth", () => { expect(canEdit("viewer")).toBe(false); });
