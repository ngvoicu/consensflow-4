"""Conversion of integers to canonical Roman numerals."""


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
    """Return the canonical Roman numeral representation of *n*.

    Only exact built-in ``int`` values from 1 through 3999 are accepted.
    Every other value raises ``ValueError``.
    """
    if type(n) is not int or not 1 <= n <= 3999:
        raise ValueError("n must be an integer from 1 through 3999")

    result = []
    for value, numeral in _VALUES:
        count, n = divmod(n, value)
        result.append(numeral * count)
    return "".join(result)
