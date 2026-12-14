import sys

# Two members away from acme_core: cli -> app -> core.
from acme_app.checkout import receipt


def run(argv):
    prices = [int(x) for x in argv]
    if len(prices) > 0:
        return receipt([(str(i), c) for i, c in enumerate(prices)], 0.2)
    return "nothing to buy"


if __name__ == "__main__":
    print(run(sys.argv[1:]))
