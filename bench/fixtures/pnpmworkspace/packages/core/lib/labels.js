// Used by @acme/app only: no test in @acme/core asserts it, so only the dependents' tests can notice a change.
function items(n) {
  return n + " item(s)";
}
module.exports = { items };
