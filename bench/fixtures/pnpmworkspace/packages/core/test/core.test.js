const test = require("node:test");
const assert = require("node:assert");
const { total } = require("../lib/index.js");
const { cents } = require("../lib/format.js");

test("total adds tax", () => assert.strictEqual(total([100, 200], 0.1), 330));
test("cents pads", () => assert.strictEqual(cents(205), "2.05"));
