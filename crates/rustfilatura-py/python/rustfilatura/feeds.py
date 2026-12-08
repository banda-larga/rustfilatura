"""
Examining feeds and extracting links for further processing (native implementation).
"""

import logging
from configparser import ConfigParser

from . import _rustfilatura as _native
from ._net import config_dict
from .settings import DEFAULT_CONFIG

LOGGER = logging.getLogger(__name__)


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


def extract_links(feed_string: str, params: FeedParameters) -> list[str]:
    "Extract and refine links from Atom, RSS and JSON feeds."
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
