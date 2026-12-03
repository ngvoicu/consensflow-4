"""Tests for :func:`textkit.slug.slugify`."""

import unittest

from textkit.slug import slugify


class SlugifyTests(unittest.TestCase):
    def test_lowercases_input(self):
        self.assertEqual(slugify("Hello WORLD"), "hello-world")

    def test_collapses_runs_of_non_alphanumeric_separators(self):
        self.assertEqual(slugify("alpha---__  ...beta"), "alpha-beta")

    def test_trims_separators_at_both_ends(self):
        self.assertEqual(slugify(" --__Hello, world!!__-- "), "hello-world")

    def test_empty_and_separator_only_input(self):
        self.assertEqual(slugify(""), "")
        self.assertEqual(slugify("---___ ... !!!"), "")

    def test_punctuation_and_non_ascii_text(self):
        # Slugs contain ASCII alphanumerics; non-ASCII characters are separators.
        self.assertEqual(slugify("Caf\u00e9 d\u00e9j\u00e0 vu!"), "caf-d-j-vu")
        self.assertEqual(slugify("\u4f60\u597d\uff0c\u4e16\u754c"), "")


if __name__ == "__main__":
    unittest.main()
