"""
Examining feeds and extracting links for further processing (native implementation).
"""

import json  # noqa: F401
import logging
import re  # noqa: F401
from configparser import ConfigParser
from html import unescape  # noqa: F401
from itertools import islice  # noqa: F401
from time import sleep  # noqa: F401

from ._logging import native as _native
from ._convert import build_constants
from ._courlan import (  # noqa: F401
    check_url,
    clean_url,
    filter_urls,
    get_hostinfo,
    is_valid_url,
)
from ._net import config_dict
from .deduplication import is_similar_domain  # noqa: F401
from .downloads import fetch_url  # noqa: F401
from .settings import DEFAULT_CONFIG, MAX_FEEDS_CHECKED, MAX_LINKS  # noqa: F401
from .utils import document_base_url, load_html, safe_relative_url  # noqa: F401

LOGGER = logging.getLogger(__name__)

_C = build_constants(_native.feeds_constants())
# https://www.iana.org/assignments/media-types/media-types.xhtml
# standard + potential types
FEED_TYPES: set[str] = _C["FEED_TYPES"]
FEED_OPENING = _C["FEED_OPENING"]
CHAR_REF = _C["CHAR_REF"]
RSS_ROOT = _C["RSS_ROOT"]
FEED_ITEM = _C["FEED_ITEM"]
LINK_ATTRS = _C["LINK_ATTRS"]
LINK_ATTRIBUTES = _C["LINK_ATTRIBUTES"]
LINK_ELEMENTS = _C["LINK_ELEMENTS"]
BLACKLIST = _C["BLACKLIST"]  # no comment feed, no WordPress REST API
LINK_VALIDATION_RE = _C["LINK_VALIDATION_RE"]
del _C


class FeedParameters:
    "Store necessary information to proceed a feed."

    __slots__ = ["base", "domain", "ext", "lang", "ref"]

    def __init__(
        self,
        baseurl: str,
        domain: str,
        reference: str,
        external: bool = False,
        target_lang: str | None = None,
    ) -> None:
        self.base: str = baseurl
        self.domain: str = domain
        self.ext: bool = external
        self.lang: str | None = target_lang
        self.ref: str = reference


def _fields(params: "FeedParameters") -> tuple:
    return params.base, params.domain, params.ref, params.ext, params.lang


def is_potential_feed(feed_string: str) -> bool:
    "Check if the string could be a feed."
    return _native.feeds_is_potential_feed(feed_string)


def has_rss_root(feed_string: str) -> bool:
    "Check if the root element, after the XML declaration, comments and doctype, is an RSS one."
    return _native.feeds_has_rss_root(feed_string)


def handle_link_list(linklist: list[str], params: FeedParameters) -> list[str]:
    """Examine links to determine if they are valid and
    lead to a web page"""
    return _native.feeds_handle_link_list(list(linklist), *_fields(params))


def find_links(feed_string: str, params: FeedParameters) -> list[str]:
    "Try different feed types and return the corresponding links."
    return _native.feeds_find_links(feed_string, *_fields(params))


def probe_gnews(params: FeedParameters, urlfilter: str | None, config: ConfigParser = DEFAULT_CONFIG) -> list[str]:
    "Alternative way to gather feed links: Google News."
    return _native.feeds_probe_gnews(*_fields(params), urlfilter, config_dict(config))


def extract_links(feed_string: str, params: FeedParameters) -> list[str]:
    "Extract and refine links from Atom, RSS and JSON feeds."
    if not feed_string:
        LOGGER.debug("Empty feed: %s", params.domain)
        return []
    return _native.feeds_extract_links(feed_string, params.base, params.domain, params.ref, params.ext, params.lang)


def determine_feed(htmlstring: str, params: FeedParameters) -> list[str]:
    "Parse the HTML and try to extract feed URLs from the home page."
    return _native.feeds_determine_feed(htmlstring, params.base, params.domain, params.ref, params.ext, params.lang)


def find_feed_urls(
    url: str,
    target_lang: str | None = None,
    external: bool = False,
    sleep_time: float | None = None,
    config: ConfigParser = DEFAULT_CONFIG,
) -> list[str]:
    """Try to find feed URLs.

    Args:
        url: Webpage or feed URL as string.
             Triggers URL-based filter if the webpage isn't a homepage.
        target_lang: Define a language to filter URLs based on heuristics
                     (two-letter string, ISO 639-1 format).
        external: Similar hosts only or external URLs
                  (boolean, defaults to False).
        sleep_time: Wait between requests on the same website
                    (defaults to SLEEP_TIME in the config).
        config: Pass configuration values for download control.

    Returns:
        The extracted links as a list (sorted list of unique links).

    """
    return _native.find_feed_urls(url, target_lang, external, sleep_time, config_dict(config))


def try_homepage(
    baseurl: str,
    target_lang: str | None,
    external: bool,
    sleep_time: float,
    config: ConfigParser = DEFAULT_CONFIG,
) -> list[str]:
    """Shift into reverse and try the homepage instead of the particular feed
    page that was given as input."""
    return find_feed_urls(baseurl, target_lang, external, sleep_time, config)
