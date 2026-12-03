"""Utilities for creating URL-friendly slugs."""

import re


_INVALID_RUN = re.compile(r"[^a-z0-9]+")


def slugify(text: str) -> str:
    """Convert *text* to a lowercase ASCII alphanumeric slug."""
    return _INVALID_RUN.sub("-", text.lower()).strip("-")
