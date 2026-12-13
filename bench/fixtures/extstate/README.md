# extstate: competitor-equivalent scenario (offline)

A small Python project used by `bench/bench.py extstate` and `bench/test_harness.py`. It has no network access and no
dependencies: the tests run with `python3 -m unittest discover -s tests -t .`, and the full suite is green.

What it models: a test whose result depends on shared global state that no import reveals.

- `shop/config.py` holds a process-wide `SETTINGS` dict.
- `shop/rates.py` reads a rate table named by the `SHOP_RATES` environment variable (standing in for an external
  rates service) and caches it in a module global, so the first caller decides what later callers see.
- `tests/test_b_settings.py` changes the currency to USD and does not restore it.
- `tests/test_a_tax.py` relies on the default currency, which holds only because it runs before `test_b_settings`.

A selector that follows imports can pick the tests that import a changed module, and skip a test whose outcome depends on
state another test left behind. That is why trimtest's `unskippable` marks tests that must always run. This fixture is the
scenario; it has no recorded bench result yet.
