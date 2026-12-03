"""Conversion of integers to standard subtractive Roman numerals."""


_SYMBOLS = (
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


def to_roman(n: int) -> str:
    """Return the standard subtractive Roman numeral for ``n``.

    Only integers from 1 through 3999 have a standard representation in
    this format.  Values outside that range, and non-integers, raise
    ``ValueError``.
    """
    if isinstance(n, bool) or not isinstance(n, int) or not 1 <= n <= 3999:
        raise ValueError("n must be an integer from 1 through 3999")

    numeral: list[str] = []
    for value, symbol in _SYMBOLS:
        count, n = divmod(n, value)
        numeral.append(symbol * count)
    return "".join(numeral)
