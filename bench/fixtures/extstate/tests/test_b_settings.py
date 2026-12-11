"""Runs after test_a_tax. Switches the process-wide currency to USD and never switches it back, so every later test sees USD."""
import os
import unittest
from pathlib import Path

from shop.config import SETTINGS
from shop.tax import tax_due

RATES = Path(__file__).resolve().parent / "rates.json"


def setUpModule():
    os.environ["SHOP_RATES"] = str(RATES)


class SettingsTest(unittest.TestCase):
    def test_switch_to_usd(self):
        SETTINGS["currency"] = "USD"  # deliberately not restored
        self.assertEqual(tax_due(1000), 80)
