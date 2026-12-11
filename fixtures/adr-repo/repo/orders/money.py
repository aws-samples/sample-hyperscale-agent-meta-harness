"""Money as integer cents: the one rounding function."""

from decimal import ROUND_HALF_EVEN, Decimal


def round_cents(value: Decimal) -> int:
    """A decimal amount of cents rounded half to even."""
    return int(value.quantize(Decimal(1), rounding=ROUND_HALF_EVEN))


def percent_of(cents: int, percent: int) -> int:
    """`percent` percent of `cents`, rounded half to even."""
    return round_cents(Decimal(cents) * Decimal(percent) / Decimal(100))
