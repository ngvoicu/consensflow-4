"""Tests for :func:`textkit.roman.to_roman`."""

import unittest

from textkit.roman import to_roman


class ToRomanTests(unittest.TestCase):
    def test_canonical_representative_values(self):
        cases = {
            1: "I",
            4: "IV",
            9: "IX",
            40: "XL",
            90: "XC",
            400: "CD",
            900: "CM",
            3999: "MMMCMXCIX",
        }
        for value, expected in cases.items():
            with self.subTest(value=value):
                self.assertEqual(to_roman(value), expected)

    def test_invalid_values_raise_value_error(self):
        invalid_values = [0, 4000, -1, -3999, 1.0, "1", None, [], True, False]
        for value in invalid_values:
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    to_roman(value)


if __name__ == "__main__":
    unittest.main()
