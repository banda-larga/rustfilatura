"""
Deriving link info from sitemaps (native implementation).
"""

import logging
from configparser import ConfigParser

from . import _rustfilatura as _native
from ._net import config_dict
from .downloads import fetch_url
from .settings import DEFAULT_CONFIG, MAX_SITEMAPS_SEEN

LOGGER = logging.getLogger(__name__)

SITEMAP_NAMESPACE = "http://www.sitemaps.org/schemas/sitemap/0.9"
XHTML_NAMESPACE = "http://www.w3.org/1999/xhtml"
GUESSES = [
    "sitemap.xml",
    "sitemap.xml.gz",
    "sitemap",
    "sitemap_index.xml",
    "sitemap_news.xml",
]
MAX_SITEMAP_SIZE = 52428800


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
    return _native.is_plausible_sitemap(url, contents)


def find_robots_sitemaps(baseurl: str, config: ConfigParser = DEFAULT_CONFIG) -> list[str]:
    """Guess the location of the robots.txt file and try to extract
    sitemap URLs from it"""
    robotstxt = fetch_url(baseurl + "/robots.txt", config=config)
    return extract_robots_sitemaps(robotstxt, baseurl, config)


def extract_robots_sitemaps(robotstxt: str | None, baseurl: str, config: ConfigParser = DEFAULT_CONFIG) -> list[str]:
    "Read a robots.txt file and find sitemap links."
    return _native.extract_robots_sitemaps(robotstxt, baseurl, config_dict(config))
