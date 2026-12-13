"""Runs first (alphabetically). Expects the default currency, EUR, which only holds while nothing has changed SETTINGS."""
import os
import unittest
from pathlib import Path

from shop.tax import tax_due

RATES = Path(__file__).resolve().parent / "rates.json"


def setUpModule():
    os.environ["SHOP_RATES"] = str(RATES)


class TaxTest(unittest.TestCase):
    def test_eur_is_flat_vat(self):
        self.assertEqual(tax_due(1000), 200)

    def test_negative_amount_is_rejected(self):
        with self.assertRaises(ValueError):
            tax_due(-1)
