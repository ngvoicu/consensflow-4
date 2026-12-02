import unittest

from textkit.slug import slugify


class SlugifyTests(unittest.TestCase):
    def test_empty_input(self):
        self.assertEqual(slugify(""), "")

    def test_basic_words(self):
        self.assertEqual(slugify("Hello World"), "hello-world")

    def test_uppercase_is_lowered(self):
        self.assertEqual(slugify("ABC DEF"), "abc-def")

    def test_already_slug_unchanged(self):
        self.assertEqual(slugify("already-slug-123"), "already-slug-123")

    def test_numbers_and_dot_separator(self):
        self.assertEqual(slugify("Python 3.11"), "python-3-11")

    def test_mixed_separator_runs_collapse_to_single_hyphen(self):
        self.assertEqual(slugify("Hello,   World!! -- Test"), "hello-world-test")
        self.assertEqual(slugify("a -_-- b"), "a-b")
        self.assertEqual(slugify("one...two___three   four"), "one-two-three-four")

    def test_edge_hyphens_stripped(self):
        self.assertEqual(slugify("--Hello--"), "hello")
        self.assertEqual(slugify("  Hello World  "), "hello-world")
        self.assertEqual(slugify("!!Hello!!"), "hello")

    def test_only_separators_becomes_empty(self):
        self.assertEqual(slugify("!!! --- ___"), "")
        self.assertEqual(slugify("-"), "")

    def test_kelvin_sign_becomes_k(self):
        # U+212A KELVIN SIGN lowercases to ASCII "k" via str.lower(),
        # with no Unicode normalization applied.
        self.assertEqual(slugify("K"), "k")
        self.assertEqual(slugify("300K"), "300k")

    def test_accented_letter_is_separator(self):
        # "é" (U+00E9) stays outside [a-z0-9] after lower(), so it
        # acts as a separator with no Unicode normalization.
        self.assertEqual(slugify("café"), "caf")
        self.assertEqual(slugify("café au lait"), "caf-au-lait")
        self.assertEqual(slugify("résumé"), "r-sum")


if __name__ == "__main__":
    unittest.main()
