"""
Deriving link info from sitemaps (native implementation).
"""

import logging
import re  # noqa: F401
from collections.abc import Callable, Iterator  # noqa: F401
from configparser import ConfigParser
from itertools import islice
from re import Pattern
from time import sleep  # noqa: F401
from urllib.parse import urlsplit  # noqa: F401

from lxml import etree

from ._logging import native as _native
from ._convert import build_constants
from ._courlan import (  # noqa: F401
    clean_url,
    extract_domain,
    filter_urls,
    get_hostinfo,
    lang_filter,
)
from ._net import config_dict
from .deduplication import is_similar_domain  # noqa: F401
from .downloads import fetch_url, is_live_page  # noqa: F401
from .settings import DEFAULT_CONFIG, MAX_LINKS, MAX_SITEMAPS_SEEN
from .utils import safe_relative_url  # noqa: F401

LOGGER = logging.getLogger(__name__)

_C = build_constants(_native.sitemaps_constants())
SITEMAP_NAMESPACE: str = _C["SITEMAP_NAMESPACE"]
XHTML_NAMESPACE: str = _C["XHTML_NAMESPACE"]
# sitemaps.org (http or https, with or without a trailing slash) and the legacy Google namespaces
SITEMAP_NAMESPACE_REGEX = _C["SITEMAP_NAMESPACE_REGEX"]
SCHEME_AND_WWW = _C["SCHEME_AND_WWW"]
WHITELISTED_PLATFORMS = _C["WHITELISTED_PLATFORMS"]
# byte order mark and whitespace tolerated before the XML declaration or root element
LEADING_SPACE: str = _C["LEADING_SPACE"]
SITEMAP_FORMAT = _C["SITEMAP_FORMAT"]
DETECT_SITEMAP_LINK = _C["DETECT_SITEMAP_LINK"]
# links end before whitespace, "<", a double quote or a closing single quote
DETECT_LINKS = _C["DETECT_LINKS"]
HTML_START = _C["HTML_START"]
SCRUB_REGEX = _C["SCRUB_REGEX"]
POTENTIAL_SITEMAP = _C["POTENTIAL_SITEMAP"]  # |\bsitemap\b
GUESSES: list[str] = _C["GUESSES"]
# sitemaps.org allows up to 50,000 URLs and 50 MB uncompressed per sitemap,
# above the general 20 MB MAX_FILE_SIZE download cap
MAX_SITEMAP_SIZE: int = _C["MAX_SITEMAP_SIZE"]
del _C


class SitemapObject:
    """Store all necessary information on sitemap download and processing.

    The methods run natively on the object's state; the lists and the set it holds are
    updated in place."""

    __slots__ = [
        "base_url",
        "config",
        "content",
        "current_url",
        "domain",
        "external",
        "seen",
        "sitemap_urls",
        "target_lang",
        "urls",
    ]

    def __init__(
        self,
        base_url: str,
        domain: str,
        sitemapsurls: list[str],
        target_lang: str | None = None,
        external: bool = False,
        config: ConfigParser = DEFAULT_CONFIG,
    ) -> None:
        self.base_url: str = base_url
        self.config: ConfigParser = config
        self.content: str = ""
        self.domain: str = domain
        self.external: bool = external
        self.current_url: str = ""
        self.seen: set[str] = set()
        self.sitemap_urls: list[str] = sitemapsurls
        self.target_lang: str | None = target_lang
        self.urls: list[str] = []

    def _run(self, method: str, link: str | None = None, is_sitemap: bool | None = None) -> bool:
        state = (
            self.base_url, self.domain, list(self.sitemap_urls), self.target_lang, self.external,
            config_dict(self.config), self.content, self.current_url, sorted(self.seen), list(self.urls),
        )  # fmt: skip
        result, content, current_url, seen, sitemap_urls, urls, encode_error = _native.sitemaps_run(state, method, link, is_sitemap)
        self.content, self.current_url = content, current_url
        if set(seen) != self.seen:
            self.seen.update(seen)
        for target, new in ((self.sitemap_urls, sitemap_urls), (self.urls, urls)):
            if new[: len(target)] == target:
                target.extend(new[len(target) :])
            else:
                target[:] = new
        if encode_error:
            # the XML parser input: raises the UnicodeEncodeError trafilatura raises here
            self.content.encode("utf-8")
        return result

    def fetch(self) -> None:
        "Fetch a sitemap over the network."
        self._run("fetch")

    def handle_link(self, link: str, *, is_sitemap: bool | None = None) -> bool:
        """Examine a link and determine if it's valid and if it leads to
        a sitemap or a web page."""
        return self._run("handle_link", link, is_sitemap)

    def extract_links(self, regex: Pattern[str], index: int, handler: Callable[[str], object]) -> None:
        "Extract links from the content using pre-defined regex, index and handler."
        for match in (m[index] for m in islice(regex.finditer(self.content), MAX_LINKS)):
            handler(match)

    def lang_candidates(self, entry: etree._Element, location: str) -> list[str]:
        "Locations of an entry ranked by language: target, regional variants, x-default, then the location."
        if self.target_lang is None:
            return [location]
        return _native.sitemaps_lang_candidates(self.target_lang, etree.tostring(entry), location)

    def extract_sitemap_links(self) -> None:
        "Extract locations in the sitemap namespace (or legacy unnamespaced XML)."
        self._run("extract_sitemap_links")

    def process(self) -> None:
        "Download a sitemap and extract the links it contains."
        self._run("process")


def parse_sitemap(
    content: str,
    url: str,
    target_lang: str | None = None,
    external: bool = False,
) -> list[str]:
    """Extract links from caller-provided sitemap text without network requests.

    Raises:
        TypeError: If content is not a string.
    """
    if not isinstance(content, str):
        raise TypeError("content must be a string")
    return _native.parse_sitemap(content, url, target_lang, external)


def sitemap_search(
    url: str,
    target_lang: str | None = None,
    external: bool = False,
    sleep_time: float | None = None,
    max_sitemaps: int = MAX_SITEMAPS_SEEN,
    config: ConfigParser = DEFAULT_CONFIG,
) -> list[str]:
    """Look for sitemaps for the given URL and gather links.

    Returns:
        The extracted links as a list (sorted list of unique links).
    """
    return _native.sitemap_search(url, target_lang, external, sleep_time, max_sitemaps, config_dict(config))


def is_plausible_sitemap(url: str, contents: str | None) -> bool:
    """Check if the sitemap corresponds to an expected format,
    i.e. TXT or XML."""
    if contents is not None and not isinstance(contents, str):
        # non-str contents (e.g. undecoded bytes) fail unless the URL already announces XML;
        # otherwise the str pattern raises TypeError on them, as in trafilatura
        if POTENTIAL_SITEMAP.search(SCRUB_REGEX.sub("", url)):
            LOGGER.warning("not a valid XML sitemap: %s", url)
            return False
        HTML_START.search(contents[:150])
        return True
    return _native.is_plausible_sitemap(url, contents)


def find_robots_sitemaps(baseurl: str, config: ConfigParser = DEFAULT_CONFIG) -> list[str]:
    """Guess the location of the robots.txt file and try to extract
    sitemap URLs from it"""
    robotstxt = fetch_url(baseurl + "/robots.txt", config=config)
    return extract_robots_sitemaps(robotstxt, baseurl, config)


def extract_robots_sitemaps(robotstxt: str | None, baseurl: str, config: ConfigParser = DEFAULT_CONFIG) -> list[str]:
    "Read a robots.txt file and find sitemap links."
    return _native.extract_robots_sitemaps(robotstxt, baseurl, config_dict(config))
