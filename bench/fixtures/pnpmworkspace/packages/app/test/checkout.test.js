const test = require("node:test");
const assert = require("node:assert");
const { receipt } = require("../src/checkout.js");

test("receipt", () => assert.strictEqual(receipt([100, 200], 0.1), "2 item(s): 3.30"));
