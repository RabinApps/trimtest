def total(prices, tax_rate):
    """Sum of `prices` plus tax, in cents."""
    subtotal = sum(prices)
    return subtotal + round(subtotal * tax_rate)


def is_free(prices):
    return len(prices) == 0
