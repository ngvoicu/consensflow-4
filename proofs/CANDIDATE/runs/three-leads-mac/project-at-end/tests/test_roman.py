import unittest

from textkit.roman import to_roman


class ToRomanTests(unittest.TestCase):
    def test_single_symbol_and_subtractive_values(self):
        cases = {
            1: "I",
            4: "IV",
            5: "V",
            9: "IX",
            10: "X",
            40: "XL",
            50: "L",
            90: "XC",
            100: "C",
            400: "CD",
            500: "D",
            900: "CM",
            1000: "M",
        }
        for number, expected in cases.items():
            with self.subTest(number=number):
                self.assertEqual(to_roman(number), expected)

    def test_mixed_values(self):
        cases = {
            3: "III",
            14: "XIV",
            49: "XLIX",
            444: "CDXLIV",
            1994: "MCMXCIV",
            2024: "MMXXIV",
            3888: "MMMDCCCLXXXVIII",
        }
        for number, expected in cases.items():
            with self.subTest(number=number):
                self.assertEqual(to_roman(number), expected)

    def test_bounds(self):
        self.assertEqual(to_roman(1), "I")
        self.assertEqual(to_roman(3999), "MMMCMXCIX")

    def test_invalid_values_raise_value_error(self):
        for number in (0, -1, 4000):
            with self.subTest(number=number):
                with self.assertRaises(ValueError):
                    to_roman(number)

    def test_round_trip_for_every_supported_value(self):
        values = {
            "I": 1,
            "V": 5,
            "X": 10,
            "L": 50,
            "C": 100,
            "D": 500,
            "M": 1000,
        }

        def decode(numeral):
            total = 0
            previous = 0
            for symbol in reversed(numeral):
                value = values[symbol]
                if value < previous:
                    total -= value
                else:
                    total += value
                    previous = value
            return total

        for number in range(1, 4000):
            with self.subTest(number=number):
                self.assertEqual(decode(to_roman(number)), number)


if __name__ == "__main__":
    unittest.main()
