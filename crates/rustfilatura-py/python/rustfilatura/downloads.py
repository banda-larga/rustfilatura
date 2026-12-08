"""
All functions needed to steer and execute downloads of web documents
(native HTTP client reproducing trafilatura's urllib3 code path).
"""

import ipaddress
import logging
import os  # noqa: F401
import random  # noqa: F401
import socket  # noqa: F401
from collections.abc import Callable, Generator
from concurrent.futures import ThreadPoolExecutor, as_completed
from configparser import ConfigParser
from functools import partial
from http.cookiejar import LoadError, MozillaCookieJar
from importlib.metadata import version  # noqa: F401
from io import BytesIO  # noqa: F401
from time import sleep
from typing import Any
from urllib.parse import urljoin  # noqa: F401
from urllib.request import Request  # noqa: F401

from ._logging import native as _native
from ._convert import build_constants
from ._net import config_dict
from .courlan_store import UrlStore
from .settings import DEFAULT_CONFIG, Extractor
from .utils import URL_BLACKLIST_REGEX, Response, _capped, is_acceptable_length, lru_cache, make_chunks  # noqa: F401

LOGGER = logging.getLogger(__name__)

PROXY_URL = None
HAS_PYCURL = False
# urllib3 pools: the native HTTP client replaces them (see README, "Known differences")
HTTP_POOL = None
NO_CERT_POOL = None
USER_AGENT = "trafilatura/2.4.0 (+https://github.com/adbar/trafilatura)"
DEFAULT_HEADERS = {"accept-encoding": "gzip,deflate", "User-Agent": USER_AGENT}
FORCE_STATUS = frozenset({429, 499, 500, 502, 503, 504, 509, 520, 521, 522, 523, 524, 525, 526, 527, 530, 598})
MAX_BACKOFF = 30
MAX_STATUS_RETRIES = 2

_C = build_constants(_native.downloads_constants())
# proxies libcurl reads from the environment on its own
CURL_PROXY_VARS: tuple[str, ...] = _C["CURL_PROXY_VARS"]
CURL_SSL_ERRORS: set[int] = _C["CURL_SSL_ERRORS"]
del _C


class _SSLRetryError(Exception):
    "Internal signal: the secure transfer failed for SSL reasons, retry without verification."


def _normalize_ip(addr: str) -> ipaddress.IPv4Address | ipaddress.IPv6Address:
    "Parse an IP string, mapping IPv4-mapped IPv6 to plain IPv4."
    normalized = _native.downloads_normalize_ip(addr)
    if normalized is None:
        raise ValueError(f"{addr!r} does not appear to be an IPv4 or IPv6 address")
    return ipaddress.ip_address(normalized)


def _ssrf_active(config: ConfigParser) -> bool:
    "SSRF filtering applies only to direct connections: with a proxy, the vetted address would be the proxy's."
    return _native.downloads_ssrf_active(config_dict(config))


def _vet_peer(host: str) -> None:
    "Raise on a non-global peer address."
    result = _native.downloads_vet_peer(host)
    if result is None:
        return
    kind, message = result
    if kind == "invalid":
        raise ValueError(f"{host!r} does not appear to be an IPv4 or IPv6 address")
    raise OSError(message)


@lru_cache(maxsize=4)
def _load_cookie_file(filename: str) -> MozillaCookieJar:
    """Load a Netscape-format cookie file once, keeping session cookies (a standard library
    MozillaCookieJar, as in trafilatura; the native client reads the file with its own jar)."""
    jar = MozillaCookieJar()
    try:
        # expired cookies are left out when requests are sent
        jar.load(filename, ignore_discard=True, ignore_expires=True)
    except (OSError, LoadError) as err:
        LOGGER.error("cannot load cookie file: %s %s", filename, err)
    # an expiry of 0 marks a session cookie, Python < 3.13 reads it as expired
    for cookie in jar:
        if cookie.expires == 0:  # pragma: no cover
            cookie.expires, cookie.discard = None, True
    return jar


def _determine_headers(config: ConfigParser, url: str | None = None) -> dict[str, str]:
    "Overlay user-agent and cookies from the config file on the default headers."
    return dict(_native.downloads_determine_headers(config_dict(config), url))


def _send_urllib_request(url: str, no_ssl: bool, config: ConfigParser) -> Response | None:
    "Send a request with the native client (trafilatura's urllib3 code path) and return its result."
    ssl_error, result = _native.downloads_send_urllib_request(url, no_ssl, config_dict(config))
    if ssl_error is not None:
        raise _SSLRetryError(ssl_error)
    if result is None:
        return None
    data, headers, status, final_url = result
    resp = Response(data, status, final_url)
    resp.store_headers(dict(headers))
    return resp


def _is_suitable_response(url: str, response: Response, options: Extractor) -> bool:
    "Check if the response conforms to formal criteria."
    if response.status != 200:
        LOGGER.error("not a 200 response: %s for URL %s", response.status, url)
        return False
    return is_acceptable_length(len(response.html or response.data or ""), options, url)


def _urllib3_is_live_page(url: str, config: ConfigParser = DEFAULT_CONFIG) -> bool:
    "Send a HEAD request with the native client (trafilatura's urllib3 code path), following redirects."
    return _native.downloads_urllib3_is_live_page(url, config_dict(config))


def _parse_curl_headers(raw: bytes) -> dict[str, str]:
    "Parse accumulated header bytes, keeping only the last response of a redirect chain."
    return dict(_native.downloads_parse_curl_headers(raw))


def fetch_url(
    url: str,
    no_ssl: bool = False,
    config: ConfigParser = DEFAULT_CONFIG,
    options: Extractor | None = None,
) -> str | None:
    """Downloads a web page and seamlessly decodes the response.

    Args:
        url: URL of the page to fetch.
        no_ssl: Do not try to establish a secure connection (to prevent SSLError).
        config: Pass configuration values for output control.
        options: Extraction options (supersedes config).

    Returns:
        Unicode string or None in case of failed downloads and invalid results.
    """
    if options:
        return _native.fetch_url(url, no_ssl, config_dict(options.config), options.min_file_size, options.max_file_size)
    return _native.fetch_url(url, no_ssl, config_dict(config), None, None)


def fetch_response(
    url: str,
    *,
    decode: bool = False,
    no_ssl: bool = False,
    with_headers: bool = False,  # noqa: ARG001  # deprecated, kept for API compatibility
    config: ConfigParser = DEFAULT_CONFIG,
) -> Response | None:
    """Downloads a web page and returns a full response object.

    Args:
        url: URL of the page to fetch.
        decode: Use html attribute to decode the data (boolean).
        no_ssl: Don't try to establish a secure connection (to prevent SSLError).
        with_headers: Deprecated and ignored, headers are always stored.
        config: Pass configuration values for output control.

    Returns:
        Response object or None in case of failed downloads and invalid results.
    """
    result = _native.fetch_response(url, decode, no_ssl, config_dict(config))
    if result is None:
        return None
    data, headers, html, status, final_url = result
    response = Response(data, status, final_url)
    response.store_headers(dict(headers))
    response.html = html
    return response


def is_live_page(url: str, config: ConfigParser = DEFAULT_CONFIG) -> bool:
    "Send a HTTP HEAD request without taking anything else into account."
    return _native.is_live_page(url, config_dict(config))


def filter_blacklist(urls: list[str], blacklist: set[str] | None) -> list[str]:
    "Remove the URLs found in the blacklist, compared without protocol and trailing slashes."
    if not blacklist:
        return urls
    keys = {URL_BLACKLIST_REGEX.sub("", b) for b in blacklist}
    return [u for u in urls if URL_BLACKLIST_REGEX.sub("", u) not in keys]


def add_to_compressed_dict(
    inputlist: list[str],
    blacklist: set[str] | None = None,
    url_filter: list[str] | None = None,
    url_store: UrlStore | None = None,
    compression: bool = False,
    verbose: bool = False,
) -> UrlStore:
    """Filter, convert input URLs and add them to domain-aware processing dictionary"""
    if url_store is None:
        url_store = UrlStore(compressed=compression, strict=False, verbose=verbose)

    inputlist = list(dict.fromkeys(inputlist))

    inputlist = filter_blacklist(inputlist, blacklist)

    if url_filter:
        inputlist = [u for u in inputlist if any(f in u for f in url_filter)]

    url_store.add_urls(inputlist)
    return url_store


def load_download_buffer(url_store: UrlStore, sleep_time: float = 5.0) -> tuple[list[str], UrlStore]:
    """Determine threading strategy and draw URLs respecting domain-based back-off rules."""
    while True:
        bufferlist = url_store.get_download_urls(time_limit=sleep_time, max_urls=10**5)
        if bufferlist or url_store.done:
            break
        sleep(sleep_time)
    return bufferlist, url_store


def _buffered_downloads(
    bufferlist: list[str],
    download_threads: int,
    worker: Callable[[str], Any],
    chunksize: int = 10000,
) -> Generator[tuple[str, Any], None, None]:
    "Use a thread pool to perform a series of downloads (the native calls release the GIL)."
    with ThreadPoolExecutor(max_workers=download_threads) as executor:
        for chunk in make_chunks(bufferlist, chunksize):
            future_to_url = {executor.submit(worker, url): url for url in chunk}
            for future in as_completed(future_to_url):
                yield future_to_url[future], future.result()


def buffered_downloads(
    bufferlist: list[str],
    download_threads: int,
    options: Extractor | None = None,
) -> Generator[tuple[str, str], None, None]:
    "Download queue consumer, single- or multi-threaded."
    worker = partial(fetch_url, options=options)

    return _buffered_downloads(bufferlist, download_threads, worker)


def buffered_response_downloads(
    bufferlist: list[str],
    download_threads: int,
    options: Extractor | None = None,
) -> Generator[tuple[str, Response], None, None]:
    "Download queue consumer, returns full Response objects."
    config = options.config if options else DEFAULT_CONFIG
    worker = partial(fetch_response, config=config)

    return _buffered_downloads(bufferlist, download_threads, worker)
