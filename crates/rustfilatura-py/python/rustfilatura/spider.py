"""
Functions dedicated to website navigation and crawling/spidering (native implementation).
"""

import logging
import re  # noqa: F401
from configparser import ConfigParser
from time import sleep  # noqa: F401
from urllib.parse import urljoin, urlsplit  # noqa: F401
from urllib.robotparser import RobotFileParser

from lxml.etree import XPath, tostring  # noqa: F401

from ._logging import native as _native
from ._convert import build_constants
from ._courlan import extract_links, get_base_url, is_navigation_page, is_not_crawlable  # noqa: F401
from ._net import config_dict, rules_from_spec, rules_spec
from .baseline import baseline  # noqa: F401
from .courlan_store import UrlStore
from .downloads import USER_AGENT, fetch_response, fetch_url  # noqa: F401
from .htmlprocessing import prune_unwanted_nodes  # noqa: F401
from .settings import DEFAULT_CONFIG
from .utils import LANGID_FLAG, URL_BLACKLIST_REGEX, Response, decode_file, detectable_languages, load_html  # noqa: F401

LOGGER = logging.getLogger(__name__)

# delay and optional URL in a meta-refresh content value, e.g. "0; url=/new"
# the separator can be ";" or "," and the "url=" prefix is optional
REFRESH_CONTENT_REGEX = build_constants(_native.spider_constants())["REFRESH_CONTENT_REGEX"]

# the native crawler's module-level store
URL_STORE = UrlStore._wrap(_native.spider_url_store())

ROBOTS_TXT_URL = "/robots.txt"
MAX_SEEN_URLS = 10
MAX_KNOWN_URLS = 100000


def refresh_detection(
    htmlstring: str,
    homepage: str,
    config: ConfigParser = DEFAULT_CONFIG,
    rules: RobotFileParser | None = None,
    crawl_delay: float = 0,
) -> tuple[str | None, str | None]:
    "Check if there could be a redirection by meta-refresh tag."
    return _native.spider_refresh_detection(htmlstring, homepage, config_dict(config), rules_spec(rules), crawl_delay)


def probe_alternative_homepage(
    homepage: str,
    config: ConfigParser = DEFAULT_CONFIG,
    rules: RobotFileParser | None = None,
    crawl_delay: float = 0,
) -> tuple[str | None, str | None, str | None]:
    "Check if the homepage is redirected and return appropriate values."
    return _native.spider_probe_alternative_homepage(homepage, config_dict(config), rules_spec(rules), crawl_delay)


def is_disallowed_by_robots(rules: RobotFileParser | None, reference: str, url: str) -> bool:
    "Check robots.txt for a URL on the same site as the reference URL, as can_fetch() ignores the host."
    return _native.spider_is_disallowed_by_robots(rules_spec(rules), reference, url)


def is_still_navigation(todo: list[str]) -> bool:
    """Probe if there are still navigation URLs in the queue."""
    return _native.spider_is_still_navigation(list(todo))


def process_links(
    htmlstring: str,
    params: "CrawlParameters",
    url: str | None = "",
) -> None:
    """Examine the HTML code and process the retrieved internal links.
    Extract and filter new internal links after an optional language check.
    Store the links in todo-list while prioritizing the navigation ones."""
    _native.spider_process_links(_store(), htmlstring, params, url or None)


def is_same_site(base_url: str, new_base_url: str) -> bool:
    "Check if a redirect only upgrades http to https and/or adds or drops a leading www."
    scheme, _, host = base_url.lower().partition("://")
    new_scheme, _, new_host = new_base_url.lower().partition("://")
    return host.removeprefix("www.") == new_host.removeprefix("www.") and (
        scheme == new_scheme or (scheme, new_scheme) == ("http", "https")
    )


def parse_robots(robots_url: str, data: str) -> RobotFileParser | None:
    "Parse a robots.txt file with the standard library urllib.robotparser."
    rules = RobotFileParser()
    rules.set_url(robots_url)
    try:
        rules.parse(data.splitlines())
    except Exception as exc:
        LOGGER.error("cannot read robots.txt: %s", exc)
        return None
    return rules


def get_rules(base_url: str, config: ConfigParser = DEFAULT_CONFIG) -> RobotFileParser | None:
    "Attempt to fetch and parse robots.txt file for a given website."
    return rules_from_spec(_native.get_rules(base_url, config_dict(config)))


def is_target_language(htmlstring: str, language: str | None) -> bool:
    """Run a baseline extraction and use a language detector to
    check if the content matches the target language.
    Return True if language checks are bypassed."""
    return _native.spider_is_target_language(htmlstring, language)


CrawlParameters = _native.CrawlParameters


def _store() -> object:
    # the module attribute can be replaced (e.g. by the CLI)
    return URL_STORE._store


def init_crawl(
    start: str,
    lang: str | None = None,
    rules: RobotFileParser | None = None,
    todo: list[str] | None = None,
    known: list[str] | None = None,
    prune_xpath: str | list[str] | None = None,
    config: ConfigParser = DEFAULT_CONFIG,
    blacklist: set[str] | None = None,
) -> "CrawlParameters":
    """Initialize crawl by setting variables, copying values to the
    URL store and retrieving the initial page if the crawl starts."""
    if isinstance(prune_xpath, str):
        prune_xpath = [prune_xpath]
    return _native.init_crawl(
        _store(),
        start,
        lang,
        rules_spec(rules),
        None if todo is None else list(todo),
        None if known is None else list(known),
        None if prune_xpath is None else list(prune_xpath),
        config_dict(config),
        None if blacklist is None else list(blacklist),
    )


def crawl_page(params: "CrawlParameters", initial: bool = False) -> "CrawlParameters":
    """Examine a webpage, extract navigation links and links."""
    return _native.crawl_page(_store(), params, initial)


def process_response(response: "Response | None", params: "CrawlParameters") -> None:
    """Convert urllib3 response object and extract links."""
    if response is None or not response.data:
        return
    _native.process_response(_store(), response.data, response.status, response.url, params)


def get_crawl_delay(params: "CrawlParameters") -> float:
    "Return the delay between requests set by robots.txt or the configuration."
    return URL_STORE.get_crawl_delay(params.base, default=params._sleep_time)


def focused_crawler(
    homepage: str,
    max_seen_urls: int = MAX_SEEN_URLS,
    max_known_urls: int = MAX_KNOWN_URLS,
    todo: list[str] | None = None,
    known_links: list[str] | None = None,
    lang: str | None = None,
    config: ConfigParser = DEFAULT_CONFIG,
    rules: RobotFileParser | None = None,
    prune_xpath: str | list[str] | None = None,
) -> tuple[list[str], list[str]]:
    """Basic crawler targeting pages of interest within a website.

    Args:
        homepage: URL of the page to first page to fetch, preferably the homepage of a website.
        max_seen_urls: maximum number of pages to visit, stop iterations at this number or at the exhaustion of pages on the website, whichever comes first.
        max_known_urls: stop if the total number of pages "known" exceeds this number.
        todo: provide a previously generated list of pages to visit / crawl frontier.
        known_links: provide a list of previously known pages.
        lang: try to target links according to language heuristics.
        config: use a different configuration (configparser format).
        rules: provide politeness rules (urllib.robotparser.RobotFileParser() format).
        prune_xpath: remove unwanted elements from the HTML pages using XPath.

    Returns:
        List of pages to visit, possibly empty if there are no further pages to visit.
        List of known links.

    """
    if isinstance(prune_xpath, str):
        prune_xpath = [prune_xpath]
    return _native.focused_crawler(
        _store(),
        homepage,
        max_seen_urls,
        max_known_urls,
        None if todo is None else list(todo),
        None if known_links is None else list(known_links),
        lang,
        config_dict(config),
        rules_spec(rules),
        None if prune_xpath is None else list(prune_xpath),
    )
