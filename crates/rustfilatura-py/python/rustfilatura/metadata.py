"""
Module bundling all functions needed to scrape metadata from webpages.

The functions run natively (Rust); their constants are built from the tables the native code uses.
"""

import json  # noqa: F401
import logging
import re  # noqa: F401
from collections.abc import Callable, Sequence
from copy import deepcopy  # noqa: F401
from html import unescape  # noqa: F401
from typing import Any
from urllib.parse import urljoin  # noqa: F401

from lxml.etree import XPath
from lxml.html import HtmlElement, tostring  # noqa: F401

from ._logging import native as _native
from ._convert import build_constants, flatten_doc, flatten_subtree, native_input, to_document
from ._courlan import (  # noqa: F401
    extract_domain,
    get_base_url,
    is_valid_url,
    normalize_url,
    validate_url,
)
from ._htmldate import find_date  # noqa: F401
from .baseline import block_text  # noqa: F401
from .htmlprocessing import prune_unwanted_nodes  # noqa: F401
from .json_metadata import (  # noqa: F401
    extract_json,
    extract_json_parse_error,
    normalize_authors,
    normalize_json,
    normalize_json_values,
)
from .settings import Document, set_date_params  # noqa: F401
from .utils import HTML_STRIP_TAGS, language_code, load_html, trim  # noqa: F401
from .xpaths import (  # noqa: F401
    AUTHOR_DISCARD_XPATHS,
    AUTHOR_XPATHS,
    CATEGORIES_XPATHS,
    TAGS_XPATHS,
    TITLE_XPATHS,
    _author_any,
    _author_discard,
    _author_generic,
    _author_specific,
)

__all__ = ["Document"]

LOGGER = logging.getLogger(__name__)

_C = build_constants(_native.metadata_constants())
META_URL = _C["META_URL"]
JSON_MINIFY = _C["JSON_MINIFY"]
JSON_WRAPPER = _C["JSON_WRAPPER"]
TITLE_SEPARATORS: str = _C["TITLE_SEPARATORS"]
TITLE_SPLIT = _C["TITLE_SPLIT"]
NON_WORD = _C["NON_WORD"]
GENERIC_HOST_LABELS: set[str] = _C["GENERIC_HOST_LABELS"]
HOSTNAME_REGEX = _C["HOSTNAME_REGEX"]
CLEAN_META_TAGS = _C["CLEAN_META_TAGS"]
LICENSE_REGEX = _C["LICENSE_REGEX"]
TEXT_LICENSE_REGEX = _C["TEXT_LICENSE_REGEX"]
METANAME_AUTHOR: set[str] = _C["METANAME_AUTHOR"]
METANAME_DESCRIPTION: set[str] = _C["METANAME_DESCRIPTION"]
METANAME_PUBLISHER: set[str] = _C["METANAME_PUBLISHER"]
METANAME_TAG: set[str] = _C["METANAME_TAG"]
METANAME_TITLE: set[str] = _C["METANAME_TITLE"]
METANAME_IMAGE: set[str] = _C["METANAME_IMAGE"]
PROPERTY_AUTHOR: set[str] = _C["PROPERTY_AUTHOR"]
EXTRA_META: set[str] = _C["EXTRA_META"]
OG_PROPERTIES: dict[str, str] = _C["OG_PROPERTIES"]
OG_AUTHOR: set[str] = _C["OG_AUTHOR"]
URL_SELECTORS: list[str] = _C["URL_SELECTORS"]
TITLE_AFTER_HEADLINE = _C["TITLE_AFTER_HEADLINE"]
TITLE_BEFORE_HEADLINE = _C["TITLE_BEFORE_HEADLINE"]
TITLE_TYPOGRAPHY: dict[int, str | None] = _C["TITLE_TYPOGRAPHY"]
HEADLINE_CONTENT = _C["HEADLINE_CONTENT"]
META_FIELDS: dict[str, dict[str, str]] = _C["META_FIELDS"]
BACKUP_ORDER: tuple[str, ...] = _C["BACKUP_ORDER"]
del _C

_META_KEYS = (
    "title", "author", "url", "hostname", "description", "sitename", "date",
    "categories", "tags", "license", "language", "image", "pagetype", "filedate",
)  # fmt: skip


def normalize_tags(tags: str) -> str:
    """Remove special characters of tags"""
    return _native.metadata_normalize_tags(tags)


def invert_citation_name(name: str) -> str:
    "citation_author holds one name per tag, often as 'Last, First': turn it into 'First Last'."
    return _native.metadata_invert_citation_name(name)


def check_authors(authors: str, author_blacklist: set[str]) -> str | None:
    "Check if the authors string correspond to expected values."
    return _native.metadata_check_authors(authors, list(author_blacklist))


def extract_meta_json(tree: HtmlElement, metadata: Document, backup_sitename: str | None = None) -> Document:
    """Parse and extract metadata from JSON-LD data"""
    flat, idx = flatten_doc(tree)
    before = {key: getattr(metadata, key, None) for key in _META_KEYS}
    after = _native.metadata_extract_meta_json(flat, idx, before, backup_sitename)
    for key, value in after.items():
        if value != before[key] or type(value) is not type(before[key]):
            setattr(metadata, key, value)
    return metadata


def extract_opengraph(tree: HtmlElement) -> dict[str, str | None]:
    """Search meta tags following the OpenGraph guidelines (https://ogp.me/)"""
    return _native.metadata_extract_opengraph(*flatten_doc(tree))


def split_title(title: str) -> tuple[str, str] | None:
    "Split a title before its last separator run, e.g. 'Article | Site'."
    return _native.metadata_split_title(title)


def names_site(name: str, segment: str, max_extra: int) -> bool:
    "Tell if a squashed title segment names the site."
    return _native.metadata_names_site(name, segment, max_extra)


def title_from_headline(title: str, tree: HtmlElement, sitename: str | None = None) -> str:
    """The page's own headline, when the title holds it whole with more around it
    (see trafilatura.metadata.title_from_headline)."""
    flat, idx = flatten_doc(tree)
    return _native.metadata_title_from_headline(title, flat, idx, sitename)


def strip_site_suffix(title: str, sitename: str | None, hostname: str | None) -> str:
    "Remove the last title segment if it names the site, e.g. 'Article | Site'."
    return _native.metadata_strip_site_suffix(title, sitename, hostname)


def extract_language(tree: HtmlElement) -> str | None:
    "Language declared in the markup: <html lang>, then the content-language meta tag, then og:locale."
    return _native.metadata_extract_language(*flatten_doc(tree))


def examine_meta(tree: HtmlElement) -> tuple[Document, str | None]:
    """Search meta tags for relevant information, return a backup sitename separately"""
    fields, backup = _native.metadata_examine_meta(*flatten_doc(tree))
    metadata = Document()
    for key, value in fields.items():
        setattr(metadata, key, value)
    return metadata, backup


_AUTHOR_FUNCS = {
    id(_author_specific): "specific",
    id(_author_generic): "generic",
    id(_author_any): "any",
    id(_author_discard): "discard",
}
_REGEXP_NS = "http://exslt.org/regular-expressions"


def _metainfo_spec(expression: Any) -> tuple[str, str, bool] | None:
    "Native description of an expression: an XPath object or one of the author functions."
    kind = _AUTHOR_FUNCS.get(id(expression))
    if kind is not None:
        return ("author", kind, False)
    if isinstance(expression, XPath):
        path = expression.path
        return ("xpath", path, "re:" in path)
    return None


def extract_metainfo(
    tree: HtmlElement, expressions: Sequence[Callable[[HtmlElement], Any]], len_limit: int = 200
) -> str | None:
    """Extract meta information"""
    specs = [_metainfo_spec(e) for e in expressions]
    if all(s is not None for s in specs):
        flat, idx = flatten_doc(tree)
        status, value = _native.metadata_extract_metainfo(flat, idx, specs, len_limit)
        if status == "ok":
            return value
    # other callables, or results that are not elements: evaluated in Python as in trafilatura
    for expression in expressions:
        results = expression(tree)
        for elem in results:
            content = trim(" ".join(elem.itertext()))
            if content and 2 < len(content) < len_limit:
                return content
        if len(results) > 1:
            LOGGER.debug("more than one invalid result: %s %s", expression, len(results))
    return None


def examine_title_element(
    tree: HtmlElement,
) -> tuple[str, str | None, str | None]:
    """Extract text segments out of main <title> element."""
    return _native.metadata_examine_title_element(*flatten_doc(tree))


def extract_title(tree: HtmlElement) -> str | None:
    """Extract the document title"""
    return _native.metadata_extract_title(*flatten_doc(tree))


def extract_author(tree: HtmlElement) -> str | None:
    """Extract the document author(s)"""
    return _native.metadata_extract_author(*flatten_doc(tree))


def extract_url(tree: HtmlElement, default_url: str | None = None) -> str | None:
    """Extract the URL from the canonical link"""
    flat, idx = flatten_doc(tree)
    return _native.metadata_extract_url(flat, idx, default_url)


def extract_catstags(metatype: str, tree: HtmlElement) -> list[str]:
    """Find category and tag information"""
    flat, idx = flatten_doc(tree)
    return _native.metadata_extract_catstags(metatype, flat, idx)


def parse_license_element(element: HtmlElement, strict: bool = False) -> str | None:
    """Probe a link for identifiable free license cues.
    Parse the href attribute first and then the link text."""
    # its href and block_text(element): the element alone is enough
    flat, idx = flatten_subtree(element)
    return _native.metadata_parse_license_element(flat, idx, strict)


def extract_license(tree: HtmlElement) -> str | None:
    """Search the HTML code for license information and parse it."""
    return _native.metadata_extract_license(*flatten_doc(tree))


def extract_metadata(
    filecontent: Any,
    default_url: str | None = None,
    date_config: dict[str, Any] | None = None,
    extensive: bool = True,
    author_blacklist: set[str] | None = None,
) -> Document:
    """Main process for metadata extraction (see trafilatura.metadata.extract_metadata)."""
    if date_config is not None:
        date_config = {k: (v.isoformat() if hasattr(v, "isoformat") and not isinstance(v, str) else v) for k, v in date_config.items()}
    data = _native.extract_metadata(native_input(filecontent), default_url, date_config, extensive, list(author_blacklist or ()))
    return to_document(data)
