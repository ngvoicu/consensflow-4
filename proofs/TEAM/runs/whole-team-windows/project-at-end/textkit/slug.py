"""Slug generation helpers."""

import re


_SEPARATOR_RUN = re.compile(r"[^a-z0-9]+")


def slugify(text):
    """Convert *text* to a lowercase ASCII slug.

    ASCII letters and digits are retained. Every contiguous run of any other
    characters is represented by one hyphen, and leading/trailing hyphens are
    removed.
    """
    return _SEPARATOR_RUN.sub("-", text.lower()).strip("-")
