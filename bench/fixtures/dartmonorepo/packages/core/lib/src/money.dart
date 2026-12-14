int total(List<int> prices, double rate) {
  final subtotal = prices.fold(0, (a, b) => a + b);
  return subtotal + (subtotal * rate).round();
}

bool isFree(List<int> prices) => prices.isEmpty;
