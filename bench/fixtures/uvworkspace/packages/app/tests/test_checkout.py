from acme_app.checkout import receipt


def test_receipt():
    assert receipt([("a", 100), ("b", 200)], 0.1) == "2 item(s): 330"
