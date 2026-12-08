"""Module regrouping baseline and basic extraction functions."""

from typing import Any

from lxml.etree import _Element

from . import _rustfilatura as _native
from ._convert import native_input, tree_from_native


def baseline(filecontent: Any) -> tuple[_Element, str, int]:
    """Use baseline extraction function targeting text paragraphs and/or JSON metadata."""
    body, text, length = _native.baseline(native_input(filecontent))
    return tree_from_native(body), text, length


def html2txt(content: Any, clean: bool = True) -> str:
    """Run basic html2txt on a document."""
    return _native.html2txt(native_input(content), clean)
