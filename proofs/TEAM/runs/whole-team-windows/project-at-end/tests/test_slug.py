import unittest

from textkit.slug import slugify


class SlugifyTests(unittest.TestCase):
    def test_normal_text(self):
        self.assertEqual(slugify("hello world"), "hello-world")

    def test_separator_runs_become_one_hyphen(self):
        self.assertEqual(slugify("one   --  two"), "one-two")

    def test_casing_is_lowered(self):
        self.assertEqual(slugify("HeLLo WoRLD 123"), "hello-world-123")

    def test_boundaries_are_stripped(self):
        self.assertEqual(slugify("---hello---"), "hello")

    def test_non_ascii_characters_are_separators(self):
        self.assertEqual(slugify("café 漢字 au revoir"), "caf-au-revoir")

    def test_empty_and_punctuation_only_results_are_empty(self):
        self.assertEqual(slugify(""), "")
        self.assertEqual(slugify("...___---"), "")


if __name__ == "__main__":
    unittest.main()
