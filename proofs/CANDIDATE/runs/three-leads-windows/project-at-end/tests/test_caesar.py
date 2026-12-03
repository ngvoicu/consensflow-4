"""Tests for the Caesar cipher."""

import unittest

from textkit import __version__
from textkit.caesar import caesar


class CaesarTests(unittest.TestCase):
    def test_package_exposes_requested_version(self):
        self.assertEqual(__version__, "4.7.2")

    def test_shifts_lowercase_and_uppercase_with_case_preserved(self):
        self.assertEqual(caesar("Abc XyZ", 3), "Def AbC")

    def test_wraps_at_alphabet_boundaries(self):
        self.assertEqual(caesar("xyz XYZ", 3), "abc ABC")

    def test_supports_negative_and_large_shifts(self):
        self.assertEqual(caesar("dD", -3), "aA")
        self.assertEqual(caesar("abZ", 52 + 1), "bcA")

    def test_leaves_non_ascii_letters_and_other_characters_unchanged(self):
        text = "Hello, 123! Café — Привет"
        self.assertEqual(caesar(text, 1), "Ifmmp, 123! Dbgé — Привет")

    def test_rejects_non_integer_shifts(self):
        for shift in (None, 1.5, "1", True, False, [1]):
            with self.subTest(shift=shift):
                with self.assertRaises(TypeError):
                    caesar("text", shift)


if __name__ == "__main__":
    unittest.main()
