import unittest

from textkit.roman import to_roman


class TestToRoman(unittest.TestCase):
    def test_representative_conversions(self):
        cases = {
            1: "I",
            2: "II",
            3: "III",
            4: "IV",
            5: "V",
            9: "IX",
            10: "X",
            14: "XIV",
            40: "XL",
            44: "XLIV",
            50: "L",
            58: "LVIII",
            90: "XC",
            99: "XCIX",
            100: "C",
            400: "CD",
            500: "D",
            900: "CM",
            1000: "M",
            1994: "MCMXCIV",
            2024: "MMXXIV",
            3999: "MMMCMXCIX",
        }
        for n, expected in cases.items():
            with self.subTest(n=n):
                self.assertEqual(to_roman(n), expected)

    def test_bool_rejection(self):
        for value in (True, False):
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    to_roman(value)

    def test_out_of_range_rejection(self):
        for value in (0, -1, -3999, 4000, 4001, 10000):
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    to_roman(value)

    def test_non_int_rejection(self):
        for value in (1.0, 3.5, 0.0, "10", "I", None, [1], (1,), {"n": 1}):
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    to_roman(value)


if __name__ == "__main__":
    unittest.main()
