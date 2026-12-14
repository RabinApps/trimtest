from acme_cli.main import run


def test_run():
    assert run(["100", "100"]) == "2 item(s): 240"


def test_run_empty():
    assert run([]) == "nothing to buy"
