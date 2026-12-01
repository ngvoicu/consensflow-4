import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import wordfreq


SCRIPT = Path(__file__).with_name("wordfreq.py")


class WordfreqTests(unittest.TestCase):
    def run_wordfreq(self, content, *arguments):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "input.txt"
            path.write_text(content, encoding="utf-8")
            return subprocess.run(
                [sys.executable, str(SCRIPT), *arguments, str(path)],
                capture_output=True,
                text=True,
                check=False,
            )

    def test_ties_are_sorted_alphabetically(self):
        result = self.run_wordfreq("banana apple cherry apple banana cherry")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "2 apple\n2 banana\n2 cherry\n")

    def test_case_is_ignored_and_apostrophes_stay_in_words(self):
        result = self.run_wordfreq("Don't DON'T don’t")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "2 don't\n1 don\n1 t\n")

    def test_punctuation_separates_words(self):
        result = self.run_wordfreq("one,two! one... two; three")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "2 one\n2 two\n1 three\n")

    def test_n_limits_output(self):
        result = self.run_wordfreq("a b c c b b", "-n", "2")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "3 b\n2 c\n")

    def test_missing_file_returns_error_exit_one(self):
        with tempfile.TemporaryDirectory() as directory:
            missing = Path(directory) / "missing.txt"
            result = subprocess.run(
                [sys.executable, str(SCRIPT), str(missing)],
                capture_output=True,
                text=True,
                check=False,
            )
        self.assertEqual(result.returncode, 1)
        self.assertIn("cannot read", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_empty_file_has_no_output(self):
        result = self.run_wordfreq("")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertEqual(result.stderr, "")

    def test_count_words_normalizes_case(self):
        self.assertEqual(wordfreq.count_words("A a B"), {"a": 2, "b": 1})


if __name__ == "__main__":
    unittest.main()
