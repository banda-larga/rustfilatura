"""
All functions needed to steer and execute downloads of web documents
(native HTTP client reproducing trafilatura's urllib3 code path).
"""

import logging
from collections.abc import Callable, Generator
from concurrent.futures import ThreadPoolExecutor, as_completed
from configparser import ConfigParser
from functools import partial
from time import sleep
from typing import Any

from . import _rustfilatura as _native
from ._net import config_dict
from .courlan_store import UrlStore
from .settings import DEFAULT_CONFIG, Extractor
from .utils import URL_BLACKLIST_REGEX, Response, make_chunks

LOGGER = logging.getLogger(__name__)

PROXY_URL = None
HAS_PYCURL = False
USER_AGENT = "trafilatura/2.4.0 (+https://github.com/adbar/trafilatura)"
DEFAULT_HEADERS = {"accept-encoding": "gzip,deflate", "User-Agent": USER_AGENT}
FORCE_STATUS = frozenset({429, 499, 500, 502, 503, 504, 509, 520, 521, 522, 523, 524, 525, 526, 527, 530, 598})
MAX_BACKOFF = 30
MAX_STATUS_RETRIES = 2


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
