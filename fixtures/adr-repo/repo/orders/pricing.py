"""Order totals in integer cents."""

from orders.money import percent_of


def line_total(unit_cents: int, quantity: int) -> int:
    return unit_cents * quantity


def order_total(lines: list, discount_percent: int = 0) -> int:
    """The sum of (unit_cents, quantity) lines less a whole-order discount."""
    gross = sum(line_total(u, q) for u, q in lines)
    return gross - percent_of(gross, discount_percent)
