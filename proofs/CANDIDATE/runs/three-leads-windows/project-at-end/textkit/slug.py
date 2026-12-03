"""Utilities for generating URL-friendly slugs."""

import re


_NON_SLUG_CHARS = re.compile(r"[^a-z0-9]+")


def slugify(text: str) -> str:
    """Convert *text* to a lowercase ASCII alphanumeric slug."""
    lowered = text.lower()
    return _NON_SLUG_CHARS.sub("-", lowered).strip("-")
