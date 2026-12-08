"""
Module regrouping baseline and basic extraction functions.

The functions run natively (Rust); their constants are built from the tables the native code uses.
Functions modifying a tree in place compute the edits natively and apply them to the given tree.
"""
# pylint:disable-msg=E0611

import json  # noqa: F401
import re  # noqa: F401
from collections.abc import Iterable
from copy import copy  # noqa: F401
from html import unescape  # noqa: F401
from typing import Any

from lxml.etree import Element, SubElement, _Element  # noqa: F401
from lxml.html import HtmlElement, fragment_fromstring  # noqa: F401

from ._logging import native as _native
from ._convert import build_constants, flatten_doc, flatten_doc_objects, flatten_subtree, native_input, tree_from_native
from .settings import BASIC_CLEAN_XPATH, DEDUPE_SCAN_CAP, MIN_DUPLICATE_LENGTH  # noqa: F401
from .utils import HtmlInput, as_list, copy_clean_tree, load_html, remove_control_characters, trim  # noqa: F401
from .xml import delete_element

_C = build_constants(_native.baseline_constants())
_HTML_TAG_NAMES: str = _C["_HTML_TAG_NAMES"]
_HTML_MARKUP = _C["_HTML_MARKUP"]
_JSON_TEXT_KEYS: tuple[str, ...] = _C["_JSON_TEXT_KEYS"]
_DESCRIPTION_TYPES: tuple[str, ...] = _C["_DESCRIPTION_TYPES"]
_JSON_HOOKS: tuple[str, ...] = _C["_JSON_HOOKS"]
_JSON_HOOKS_RE = _C["_JSON_HOOKS_RE"]
_MIN_CONTENT_LENGTH: int = _C["_MIN_CONTENT_LENGTH"]
_BLOCK_ELEMS: set[str] = _C["_BLOCK_ELEMS"]
del _C


def basic_cleaning(tree: HtmlElement) -> HtmlElement:
    "Remove a few section types from the document."
    flat, idx, objects = flatten_doc_objects(tree)
    for i in _native.baseline_basic_cleaning_targets(flat, idx):
        delete_element(objects[i])
    return tree


def _walk_json(node: Any, bodies: list[str], teasers: list[str]) -> None:
    """Collect schema.org text content from parsed JSON-LD (list-wrapped and @graph-nested
    nodes included). Teasers (Product/VideoObject descriptions) are short summaries,
    only usable when no full-text property exists."""
    new_bodies, new_teasers = _native.baseline_walk_json(node)
    bodies.extend(new_bodies)
    teasers.extend(new_teasers)


def _discourse_texts(tree: HtmlElement) -> list[str]:
    "Extract post HTML from the JSON Discourse forums preload into an attribute (page body is empty)."
    return _native.baseline_discourse_texts(*flatten_doc(tree))


def _render_text(raw: str) -> str:
    "Derive clean text from an embedded-JSON value which may carry (escaped) HTML markup."
    return _native.baseline_render_text(raw)


def _build_body(texts: Iterable[str], dedupe: bool = False) -> tuple[_Element, str]:
    "Wrap one paragraph per text in a fresh body element, optionally dropping repeated content."
    body, text = _native.baseline_build_body(list(texts), dedupe)
    return tree_from_native(body), text


def _attempt(texts: Iterable[str], dedupe: bool = False) -> tuple[_Element, str, int] | None:
    "Build a body from the texts and accept it if it carries enough content."
    result = _native.baseline_attempt(list(texts), dedupe)
    if result is None:
        return None
    body, text, length = result
    return tree_from_native(body), text, length


def _collect_json_content(tree: HtmlElement) -> tuple[list[str], list[str]]:
    "Gather raw text content embedded as JSON: (full-text bodies, teaser descriptions)."
    return _native.baseline_collect_json_content(*flatten_doc(tree))


def baseline(filecontent: Any) -> tuple[_Element, str, int]:
    """Use baseline extraction function targeting content in embedded JSON or text elements
    (see trafilatura.baseline.baseline)."""
    body, text, length = _native.baseline(native_input(filecontent))
    return tree_from_native(body), text, length


def html2txt(content: Any, clean: bool = True) -> str:
    """Run basic html2txt on a document."""
    return _native.html2txt(native_input(content), clean)


def block_text(element: HtmlElement) -> str:
    """text_content() alternative that preserves word boundaries at block tags (#896)."""
    # copy(element) and its text: the element alone is enough
    return _native.baseline_block_text(*flatten_subtree(element))


def _spaced_text(element: HtmlElement) -> str:
    "Collect the text, spacing block boundaries in place so adjacent runs don't stick (minified pages)."
    # edits the element's own subtree (and its tail) only
    flat, idx = flatten_subtree(element)
    objects = list(element.iter())
    text, edits = _native.baseline_spaced_text(flat, idx)
    for i, new_text, new_tail in edits:
        objects[i].text = new_text
        objects[i].tail = new_tail
    return text
