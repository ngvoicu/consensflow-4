"""Roman numeral conversion."""

_VALUES = (
    (1000, "M"),
    (900, "CM"),
    (500, "D"),
    (400, "CD"),
    (100, "C"),
    (90, "XC"),
    (50, "L"),
    (40, "XL"),
    (10, "X"),
    (9, "IX"),
    (5, "V"),
    (4, "IV"),
    (1, "I"),
)


def to_roman(n):
    """Convert an integer 1..3999 to an uppercase Roman numeral.

    Raises ValueError for bools, non-int types, and out-of-range ints.
    """
    if isinstance(n, bool) or not isinstance(n, int):
        raise ValueError(f"expected int in 1..3999, got {n!r}")
    if n < 1 or n > 3999:
        raise ValueError(f"expected int in 1..3999, got {n!r}")
    parts = []
    remaining = n
    for value, numeral in _VALUES:
        count, remaining = divmod(remaining, value)
        parts.append(numeral * count)
    return "".join(parts)
