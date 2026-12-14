# A sibling workspace member: acme_core is another distribution in this repo, installed editable by uv.
from acme_core.labels import items
from acme_core.pricing import total


def receipt(lines, tax_rate):
    amount = total([cents for _, cents in lines], tax_rate)
    return f"{items(len(lines))}: {amount}"
