"""Slug generation utilities."""

import re


_NON_ALNUM = re.compile(r"[^a-z0-9]+")


def slugify(text):
    """Convert text to a lowercase ASCII slug."""
    return _NON_ALNUM.sub("-", text.lower()).strip("-")
