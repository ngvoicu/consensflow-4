"""Tests for integer-to-canonical-Roman-numeral conversion."""

import unittest

from textkit.roman import to_roman


class RomanNumeralTests(unittest.TestCase):
    def test_to_roman_uses_canonical_notation(self):
        cases = [
            (1, "I"),
            (3, "III"),
            (5, "V"),
            (8, "VIII"),
            (10, "X"),
            (39, "XXXIX"),
            (50, "L"),
            (90, "XC"),
            (400, "CD"),
            (944, "CMXLIV"),
            (1984, "MCMLXXXIV"),
            (2024, "MMXXIV"),
            (3999, "MMMCMXCIX"),
        ]
        for number, numeral in cases:
            with self.subTest(number=number):
                self.assertEqual(to_roman(number), numeral)

    def test_to_roman_accepts_smallest_and_largest_supported_values(self):
        self.assertEqual(to_roman(1), "I")
        self.assertEqual(to_roman(3999), "MMMCMXCIX")

    def test_to_roman_rejects_values_outside_supported_range(self):
        for number in [0, -1, 4000, 10_000]:
            with self.subTest(number=number):
                with self.assertRaises(ValueError):
                    to_roman(number)

    def test_to_roman_rejects_non_integer_inputs(self):
        for value in [None, 1.5, "10", True, False, [10]]:
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    to_roman(value)


if __name__ == "__main__":
    unittest.main()
