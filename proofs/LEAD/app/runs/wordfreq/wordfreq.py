#!/usr/bin/env python3
"""Count the most frequent words in a text file."""

from __future__ import annotations

import argparse
import sys
from collections import Counter
from pathlib import Path
from typing import Iterable


def words(text: str) -> Iterable[str]:
    """Yield runs of letters and apostrophes, normalized case-insensitively."""
    current: list[str] = []
    for character in text:
        if character.isalpha() or character == "'":
            current.append(character)
        elif current:
            yield "".join(current).casefold()
            current.clear()
    if current:
        yield "".join(current).casefold()


def count_words(text: str) -> Counter[str]:
    """Return normalized word counts for *text*."""
    return Counter(words(text))


def top_words(counts: Counter[str], limit: int) -> list[tuple[str, int]]:
    """Return words sorted by count descending, then word ascending."""
    return sorted(counts.items(), key=lambda item: (-item[1], item[0]))[:limit]


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Print the most frequent words in a file.")
    parser.add_argument("-n", type=int, default=10, help="number of words to print (default: 10)")
    parser.add_argument("file", metavar="FILE", help="text file to read")
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.n < 0:
        parser.error("-n must be non-negative")

    try:
        text = Path(args.file).read_text(encoding="utf-8")
    except (OSError, UnicodeError) as error:
        print(f"wordfreq: cannot read '{args.file}': {error}", file=sys.stderr)
        return 1

    for word, count in top_words(count_words(text), args.n):
        print(f"{count} {word}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
