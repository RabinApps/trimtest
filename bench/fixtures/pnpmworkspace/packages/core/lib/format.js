function cents(n) {
  const frac = n % 100;
  return Math.floor(n / 100) + "." + (frac < 10 ? "0" : "") + frac;
}
module.exports = { cents };
