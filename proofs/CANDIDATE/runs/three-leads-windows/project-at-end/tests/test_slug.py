import unittest

from textkit.slug import slugify


class SlugifyTests(unittest.TestCase):
    def test_lowercases_alphanumeric_text(self):
        self.assertEqual(slugify("Hello WORLD 42"), "hello-world-42")

    def test_collapses_runs_and_strips_edge_separators(self):
        self.assertEqual(
            slugify("---Hello___there...friend---"), "hello-there-friend"
        )

    def test_treats_non_ascii_characters_as_separators_without_transliteration(self):
        self.assertEqual(slugify("Café déjà vu"), "caf-d-j-vu")
        self.assertEqual(slugify("Über"), "ber")

    def test_returns_empty_for_empty_or_separator_only_input(self):
        for value in ("", "---", "...___!!!", "   "):
            with self.subTest(value=value):
                self.assertEqual(slugify(value), "")
