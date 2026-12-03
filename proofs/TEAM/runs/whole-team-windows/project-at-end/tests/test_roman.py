import unittest

from textkit.roman import to_roman


class ToRomanTests(unittest.TestCase):
    def test_basic_values(self):
        cases = {
            1: "I",
            2: "II",
            3: "III",
            5: "V",
            10: "X",
            50: "L",
            100: "C",
            500: "D",
            1000: "M",
        }
        for number, expected in cases.items():
            with self.subTest(number=number):
                self.assertEqual(to_roman(number), expected)

    def test_subtractive_notation(self):
        cases = {
            4: "IV",
            9: "IX",
            40: "XL",
            90: "XC",
            400: "CD",
            900: "CM",
        }
        for number, expected in cases.items():
            with self.subTest(number=number):
                self.assertEqual(to_roman(number), expected)

    def test_composite_values(self):
        cases = {
            8: "VIII",
            14: "XIV",
            19: "XIX",
            44: "XLIV",
            58: "LVIII",
            1994: "MCMXCIV",
            2024: "MMXXIV",
            3888: "MMMDCCCLXXXVIII",
        }
        for number, expected in cases.items():
            with self.subTest(number=number):
                self.assertEqual(to_roman(number), expected)

    def test_boundaries(self):
        self.assertEqual(to_roman(1), "I")
        self.assertEqual(to_roman(3999), "MMMCMXCIX")

    def test_invalid_ranges(self):
        for value in (0, -1, -3999, 4000, 9999):
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    to_roman(value)

    def test_invalid_types(self):
        values = (
            True,
            False,
            1.0,
            "1",
            b"1",
            None,
            [1],
            {1},
            object(),
        )
        for value in values:
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    to_roman(value)

    def test_int_subclasses_are_rejected(self):
        class IntSubclass(int):
            pass

        with self.assertRaises(ValueError):
            to_roman(IntSubclass(1))


if __name__ == "__main__":
    unittest.main()
