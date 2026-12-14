from acme_core.pricing import is_free, total


def test_total_adds_tax():
    assert total([100, 200], 0.1) == 330


def test_is_free():
    assert is_free([]) is True
