const test = require("node:test");
const assert = require("node:assert");
const { page } = require("../src/page.js");

test("page", () => assert.strictEqual(page([100, 100]), "<p>2 item(s): 2.40</p>"));
test("empty page", () => assert.strictEqual(page([]), "<p>empty</p>"));
