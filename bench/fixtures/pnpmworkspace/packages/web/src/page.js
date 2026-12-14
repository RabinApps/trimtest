// Two members away from @acme/core: web -> app -> core.
const { receipt } = require("@acme/app");

function page(lines) {
  return lines.length > 0 ? "<p>" + receipt(lines, 0.2) + "</p>" : "<p>empty</p>";
}
module.exports = { page };
