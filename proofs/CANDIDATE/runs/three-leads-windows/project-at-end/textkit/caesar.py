"""Caesar cipher utilities."""


def caesar(text: str, shift: int) -> str:
    """Shift ASCII letters in *text* by *shift* positions.

    Letter case is preserved, while non-ASCII letters and all other characters
    are left unchanged.  Negative and arbitrarily large shifts are supported.

    Raises:
        TypeError: If *shift* is not an integer (booleans are not accepted).
    """
    if isinstance(shift, bool) or not isinstance(shift, int):
        raise TypeError("shift must be an integer")

    result = []
    for character in text:
        if "a" <= character <= "z":
            result.append(chr((ord(character) - ord("a") + shift) % 26 + ord("a")))
        elif "A" <= character <= "Z":
            result.append(chr((ord(character) - ord("A") + shift) % 26 + ord("A")))
        else:
            result.append(character)
    return "".join(result)
