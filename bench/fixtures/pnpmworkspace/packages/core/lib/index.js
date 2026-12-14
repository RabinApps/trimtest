function total(prices, rate) {
  const subtotal = prices.reduce((a, b) => a + b, 0);
  return subtotal + Math.round(subtotal * rate);
}
module.exports = { total };
