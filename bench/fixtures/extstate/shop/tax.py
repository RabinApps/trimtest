"""Tax in cents. EUR is taxed at the flat VAT rate; any other currency uses the rate table."""
from shop.config import SETTINGS
from shop.rates import fetch_rate

VAT_PERCENT = 20


def tax_due(amount_cents):
    if amount_cents < 0:
        raise ValueError("amount must not be negative")
    currency = SETTINGS["currency"]
    if currency == "EUR":
        return amount_cents * VAT_PERCENT // 100
    return amount_cents * fetch_rate(currency) // 100
