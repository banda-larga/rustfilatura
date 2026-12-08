"""courlan's functions used by trafilatura's modules, backed by the native port of courlan
(rustfilatura does not depend on the courlan package)."""

from urllib.parse import SplitResult

from ._logging import native as _native


def extract_domain(url: str, blacklist: set[str] | None = None, fast: bool = False) -> str | None:
    """Extract domain name information using top-level domain info.
    ``fast`` is accepted for backward compatibility but has no effect (as in courlan)."""
    return _native.courlan_extract_domain(url, list(blacklist) if blacklist else None)


def get_base_url(url: str | SplitResult) -> str:
    "Strip URL of some of its parts to get base URL."
    return _native.courlan_get_base_url(url if isinstance(url, str) else tuple(url))


def is_valid_url(url: str | None) -> bool:
    "Determine if a given string is a valid URL."
    return _native.courlan_is_valid_url(url)


def normalize_url(
    parsed_url: SplitResult | str, strict: bool = False, language: str | None = None, trailing_slash: bool = True
) -> str:
    "Takes a URL string or a parsed URL and returns a normalized URL string."
    arg = parsed_url if isinstance(parsed_url, str) else tuple(parsed_url)
    return _native.courlan_normalize_url(arg, strict, language, trailing_slash)


def validate_url(url: str | None) -> tuple[bool, SplitResult | None]:
    "Parse and validate the input."
    ok, parts = _native.courlan_validate_url(url)
    return ok, (SplitResult(*parts) if parts is not None else None)


def check_url(
    url: str,
    strict: bool = False,
    with_redirects: bool = False,
    language: str | None = None,
    with_nav: bool = False,
    trailing_slash: bool = True,
) -> tuple[str, str] | None:
    "Check links for appropriateness and sanity."
    return _native.courlan_check_url(url, strict, with_redirects, language, with_nav, trailing_slash)


def clean_url(url: str, language: str | None = None) -> str | None:
    "Helper function: chained scrubbing and normalization"
    return _native.courlan_clean_url(url, language)


def filter_urls(link_list: list[str], urlfilter: str | None) -> list[str]:
    "Return a list of links corresponding to the given substring pattern."
    return _native.courlan_filter_urls(list(link_list), urlfilter)


def get_hostinfo(url: str) -> tuple[str | None, str]:
    "Extract domain and host info (protocol + host/domain) from a URL."
    return _native.courlan_get_hostinfo(url)


def lang_filter(url: str, language: str | None = None, strict: bool = False, trailing_slash: bool = True) -> bool:
    "Heuristics targeting internationalization and linguistic elements based on a score."
    return _native.courlan_lang_filter(url, language, strict, trailing_slash)


def extract_links(
    pagecontent: str,
    url: str | None = None,
    external_bool: bool = False,
    *,
    no_filter: bool = False,
    language: str | None = None,
    strict: bool = True,
    trailing_slash: bool = True,
    with_nav: bool = False,
    redirects: bool = False,
    reference: str | None = None,
    base_url: str | None = None,
) -> list[str]:
    "Filter links in a HTML document using a series of heuristics."
    if base_url:
        raise ValueError("'base_url' is deprecated, use 'url' instead.")
    return _native.courlan_extract_links(
        pagecontent, url, external_bool, no_filter, language, strict, trailing_slash, with_nav, redirects, reference
    )


def is_navigation_page(url: str) -> bool:
    "Determine if the URL is related to navigation and overview pages."
    return _native.courlan_is_navigation_page(url)


def is_not_crawlable(url: str) -> bool:
    "Run tests to check if the URL may lead to deep web or pages generally not usable in a crawling context."
    return _native.courlan_is_not_crawlable(url)
