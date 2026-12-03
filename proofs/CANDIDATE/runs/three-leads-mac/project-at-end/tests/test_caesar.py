import unittest

import textkit
from textkit.caesar import caesar


class TestCaesar(unittest.TestCase):
    def test_basic(self):
        self.assertEqual(caesar("abc", 1), "bcd")

    def test_wrap(self):
        self.assertEqual(caesar("xyz", 3), "abc")
        self.assertEqual(caesar("XYZ", 3), "ABC")

    def test_rot13_case_and_punctuation(self):
        self.assertEqual(caesar("Hello, World!", 13), "Uryyb, Jbeyq!")

    def test_negative(self):
        self.assertEqual(caesar("abc", -1), "zab")
        self.assertEqual(caesar("ABC", -27), "ZAB")

    def test_greater_than_26(self):
        self.assertEqual(caesar("abc", 27), "bcd")
        self.assertEqual(caesar("abc", 52), "abc")

    def test_zero_shift(self):
        self.assertEqual(caesar("Hello", 0), "Hello")

    def test_case_preserved(self):
        self.assertEqual(caesar("aBcD", 2), "cDeF")

    def test_non_letters_unchanged(self):
        s = "123 !?.,-_ é ü ß Ω\t\n"
        self.assertEqual(caesar(s, 5), s)
        self.assertEqual(caesar("café", 1), "dbgé")

    def test_empty(self):
        self.assertEqual(caesar("", 7), "")

    def test_round_trip(self):
        t = "The quick brown fox, 42 é!"
        for k in (-53, -26, -1, 0, 1, 3, 13, 25, 26, 27, 100):
            self.assertEqual(caesar(caesar(t, k), -k), t)

    def test_version(self):
        self.assertEqual(textkit.__version__, "4.7.2")


if __name__ == "__main__":
    unittest.main()
