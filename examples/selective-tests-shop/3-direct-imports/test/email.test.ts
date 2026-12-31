import { expect, test } from "vitest";
import { outbox, sendReceipt } from "../src/email";
test("email", () => { sendReceipt("a@example.com", 100); expect(outbox.at(-1)).toBe("a@example.com: $1.00"); });
