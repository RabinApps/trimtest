// A sibling workspace member, resolved through node_modules/@acme/core (a symlink pnpm makes to ../core).
const { total } = require("@acme/core");
const { cents } = require("@acme/core/format");
const { items } = require("@acme/core/labels");

function receipt(lines, rate) {
  return items(lines.length) + ": " + cents(total(lines, rate));
}
module.exports = { receipt };
