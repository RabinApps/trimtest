"""Exchange rates, read from the file named by SHOP_RATES (a stand-in for a rates service; no network).

The table is read once and cached in a module global, so whichever caller asks first decides what every
later caller sees. Nothing in an import statement shows that dependency.
"""
import json
import os
from pathlib import Path

_TABLE = None


def fetch_rate(currency):
    global _TABLE
    if _TABLE is None:
        _TABLE = json.loads(Path(os.environ["SHOP_RATES"]).read_text())
    return _TABLE[currency]
