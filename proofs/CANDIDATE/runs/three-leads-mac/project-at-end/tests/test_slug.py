import unittest

from textkit.slug import slugify


class TestSlugify(unittest.TestCase):
    def test_basic(self):
        self.assertEqual(slugify("Hello, World!"), "hello-world")

    def test_collapses_non_alphanumeric_runs(self):
        self.assertEqual(slugify("  --A__b--  "), "a-b")

    def test_empty(self):
        self.assertEqual(slugify(""), "")

    def test_non_ascii_characters_are_replaced(self):
        self.assertEqual(slugify("Café 2024"), "caf-2024")

    def test_lowercase_unicode_before_filtering(self):
        self.assertEqual(slugify("Kelvin"), "kelvin")

    def test_punctuation_only(self):
        self.assertEqual(slugify("---___!!!"), "")


if __name__ == "__main__":
    unittest.main()
