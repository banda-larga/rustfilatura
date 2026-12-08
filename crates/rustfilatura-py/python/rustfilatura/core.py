"""
Extraction configuration and processing functions
(same signatures and behaviour as trafilatura.core, computed natively).
"""

import logging
import warnings
from configparser import ConfigParser
from typing import Any

from . import _rustfilatura as _native
from ._convert import native_input, options_dict, to_document
from .baseline import baseline, html2txt  # noqa: F401
from .deduplication import LRUCache, content_fingerprint  # noqa: F401
from .metadata import extract_metadata  # noqa: F401
from .settings import DEFAULT_CONFIG, Document, Extractor, use_config

LOGGER = logging.getLogger(__name__)

TXT_FORMATS = {"markdown", "txt"}

# keys accepted by htmldate.find_date
_DATE_KEYS = {
    "extensive_search", "original_date", "outputformat", "url", "verbose",
    "min_date", "max_date", "deferred_url_extractor",
}


def _check_deprecation(
    fast: bool = False,
    *,
    no_fallback: bool = False,
    as_dict: bool = False,
    max_tree_size: int | None = None,
    stacklevel: int = 2,
) -> bool:
    "Check deprecated or obsolete arguments."
    if no_fallback:
        warnings.warn(
            '"no_fallback" will be removed, use "fast" instead',
            DeprecationWarning,
            stacklevel=stacklevel,
        )
    if as_dict:
        warnings.warn(
            '"as_dict" will be removed, use the .as_dict() method instead',
            DeprecationWarning,
            stacklevel=stacklevel,
        )
    if max_tree_size:
        raise ValueError('"max_tree_size" will be removed, use settings.cfg instead')
    return fast or no_fallback


def _prune_list(prune_xpath: str | list[str] | None) -> list[str] | None:
    if prune_xpath is None:
        return None
    if isinstance(prune_xpath, str):
        return [prune_xpath]
    return list(prune_xpath)


def _prepare(filecontent: Any, options: Extractor) -> Any:
    """Input conversion; None when load_html() would raise inside the extraction
    (TypeError/ValueError are caught there and the document is discarded)."""
    if options.with_metadata and set(options.date_params) - _DATE_KEYS:
        LOGGER.warning("discarding data: %s", options.source)
        return None
    try:
        return native_input(filecontent)
    except TypeError:
        LOGGER.warning("discarding data: %s", options.source)
        return None


def bare_extraction(
    filecontent: Any,
    url: str | None = None,
    fast: bool = False,
    no_fallback: bool = False,
    favor_precision: bool = False,
    favor_recall: bool = False,
    include_comments: bool = True,
    output_format: str = "python",
    target_language: str | None = None,
    include_tables: bool = True,
    include_images: bool = False,
    include_formatting: bool | None = None,
    include_links: bool = False,
    deduplicate: "bool | LRUCache" = False,
    date_extraction_params: dict[str, Any] | None = None,
    with_metadata: bool = False,
    only_with_metadata: bool = False,
    max_tree_size: int | None = None,
    url_blacklist: set[str] | None = None,
    author_blacklist: set[str] | None = None,
    as_dict: bool = False,
    prune_xpath: str | list[str] | None = None,
    config: ConfigParser = DEFAULT_CONFIG,
    options: Extractor | None = None,
) -> Document | dict[str, Any] | None:
    """Internal function for text extraction returning bare Python variables.
    See trafilatura.bare_extraction for the description of the parameters."""
    fast = _check_deprecation(
        fast,
        no_fallback=no_fallback,
        as_dict=as_dict,
        max_tree_size=max_tree_size,
        stacklevel=3,
    )
    if not options or not isinstance(options, Extractor):
        options = Extractor(
            config=config,
            output_format=output_format,
            fast=fast,
            precision=favor_precision,
            recall=favor_recall,
            comments=include_comments,
            formatting=include_formatting,
            links=include_links,
            images=include_images,
            tables=include_tables,
            dedup=deduplicate,
            lang=target_language,
            url=url,
            with_metadata=with_metadata,
            only_with_metadata=only_with_metadata,
            author_blacklist=author_blacklist,
            url_blacklist=url_blacklist,
            date_params=date_extraction_params,
        )
    content = _prepare(filecontent, options)
    if content is None:
        return None
    data = _native.bare_extraction(content, url, options_dict(options), _prune_list(prune_xpath))
    if data is None:
        return None
    document = to_document(data)
    return document if not as_dict else document.as_dict()


def _internal_extraction(
    filecontent: Any,
    url: str | None = None,
    record_id: str | None = None,
    fast: bool = False,
    no_fallback: bool = False,
    favor_precision: bool = False,
    favor_recall: bool = False,
    include_comments: bool = True,
    output_format: str = "txt",
    tei_validation: bool = False,
    target_language: str | None = None,
    include_tables: bool = True,
    include_images: bool = False,
    include_formatting: bool | None = None,
    include_links: bool = False,
    deduplicate: "bool | LRUCache" = False,
    date_extraction_params: dict[str, Any] | None = None,
    with_metadata: bool = False,
    only_with_metadata: bool = False,
    max_tree_size: int | None = None,
    url_blacklist: set[str] | None = None,
    author_blacklist: set[str] | None = None,
    settingsfile: str | None = None,
    prune_xpath: str | list[str] | None = None,
    config: ConfigParser = DEFAULT_CONFIG,
    options: Extractor | None = None,
    _text_only: bool = False,
) -> Any:
    "Internal function to process the input and return the document (or its text)."
    fast = _check_deprecation(
        fast,
        no_fallback=no_fallback,
        as_dict=False,
        max_tree_size=max_tree_size,
        stacklevel=4,
    )
    if not options or not isinstance(options, Extractor):
        options = Extractor(
            config=use_config(settingsfile) if settingsfile else config,
            output_format=output_format,
            fast=fast,
            precision=favor_precision,
            recall=favor_recall,
            comments=include_comments,
            formatting=include_formatting,
            links=include_links,
            images=include_images,
            tables=include_tables,
            dedup=deduplicate,
            lang=target_language,
            url=url,
            with_metadata=with_metadata,
            only_with_metadata=only_with_metadata,
            tei_validation=tei_validation,
            author_blacklist=author_blacklist,
            url_blacklist=url_blacklist,
            date_params=date_extraction_params,
        )
    if options.format == "python" and (options.format not in TXT_FORMATS or options.with_metadata):
        # bare_extraction() would succeed first; the error is raised afterwards
        pass
    content = _prepare(filecontent, options)
    if content is None:
        return None
    if _text_only:
        return _native.extract(content, url, record_id, options_dict(options), _prune_list(prune_xpath))
    data = _native.internal_extraction(content, url, record_id, options_dict(options), _prune_list(prune_xpath))
    return to_document(data) if data is not None else None


def extract(
    filecontent: Any,
    url: str | None = None,
    record_id: str | None = None,
    fast: bool = False,
    no_fallback: bool = False,
    favor_precision: bool = False,
    favor_recall: bool = False,
    include_comments: bool = True,
    output_format: str = "txt",
    tei_validation: bool = False,
    target_language: str | None = None,
    include_tables: bool = True,
    include_images: bool = False,
    include_formatting: bool | None = None,
    include_links: bool = False,
    deduplicate: "bool | LRUCache" = False,
    date_extraction_params: dict[str, Any] | None = None,
    with_metadata: bool = False,
    only_with_metadata: bool = False,
    max_tree_size: int | None = None,
    url_blacklist: set[str] | None = None,
    author_blacklist: set[str] | None = None,
    settingsfile: str | None = None,
    prune_xpath: str | list[str] | None = None,
    config: ConfigParser = DEFAULT_CONFIG,
    options: Extractor | None = None,
) -> str | None:
    """Main function exposed by the package: wrapper for text extraction and conversion
    to the chosen output format. See trafilatura.extract for the parameters."""
    return _internal_extraction(**locals(), _text_only=True)


def extract_with_metadata(
    filecontent: Any,
    url: str | None = None,
    record_id: str | None = None,
    fast: bool = False,
    favor_precision: bool = False,
    favor_recall: bool = False,
    include_comments: bool = True,
    output_format: str = "txt",
    tei_validation: bool = False,
    target_language: str | None = None,
    include_tables: bool = True,
    include_images: bool = False,
    include_formatting: bool | None = None,
    include_links: bool = False,
    deduplicate: "bool | LRUCache" = False,
    date_extraction_params: dict[str, Any] | None = None,
    url_blacklist: set[str] | None = None,
    author_blacklist: set[str] | None = None,
    settingsfile: str | None = None,
    prune_xpath: str | list[str] | None = None,
    config: ConfigParser = DEFAULT_CONFIG,
    options: Extractor | None = None,
) -> Document | None:
    """Same as extract() with metadata, returning a Document (text in document.text)."""
    return _internal_extraction(**locals(), with_metadata=True)


def extract_many(
    filecontents: list[Any],
    urls: list[str | None] | None = None,
    record_ids: list[str | None] | None = None,
    workers: int = 0,
    prune_xpath: str | list[str] | None = None,
    options: Extractor | None = None,
    **kwargs: Any,
) -> list[str | None]:
    """Extension: extract() over many documents in parallel native threads.
    Keyword arguments are those of extract(); results keep the input order.
    Exceptions raised for a document are re-raised after the batch."""
    if options is None or not isinstance(options, Extractor):
        fast = _check_deprecation(
            kwargs.pop("fast", False),
            no_fallback=kwargs.pop("no_fallback", False),
            max_tree_size=kwargs.pop("max_tree_size", None),
        )
        settingsfile = kwargs.pop("settingsfile", None)
        config = kwargs.pop("config", DEFAULT_CONFIG)
        options = Extractor(
            config=use_config(settingsfile) if settingsfile else config,
            output_format=kwargs.pop("output_format", "txt"),
            fast=fast,
            precision=kwargs.pop("favor_precision", False),
            recall=kwargs.pop("favor_recall", False),
            comments=kwargs.pop("include_comments", True),
            formatting=kwargs.pop("include_formatting", None),
            links=kwargs.pop("include_links", False),
            images=kwargs.pop("include_images", False),
            tables=kwargs.pop("include_tables", True),
            dedup=kwargs.pop("deduplicate", False),
            lang=kwargs.pop("target_language", None),
            with_metadata=kwargs.pop("with_metadata", False),
            only_with_metadata=kwargs.pop("only_with_metadata", False),
            tei_validation=kwargs.pop("tei_validation", False),
            author_blacklist=kwargs.pop("author_blacklist", None),
            url_blacklist=kwargs.pop("url_blacklist", None),
            date_params=kwargs.pop("date_extraction_params", None),
        )
    if kwargs:
        raise TypeError(f"extract_many() got unexpected keyword arguments: {', '.join(kwargs)}")
    contents = []
    for item in filecontents:
        try:
            contents.append(native_input(item))
        except TypeError:
            contents.append(None)
    valid = [i for i, c in enumerate(contents) if c is not None]
    results: list[Any] = [None] * len(contents)
    out = _native.extract_many(
        [contents[i] for i in valid],
        [urls[i] for i in valid] if urls is not None else None,
        [record_ids[i] for i in valid] if record_ids is not None else None,
        options_dict(options),
        _prune_list(prune_xpath),
        workers,
    )
    for i, res in zip(valid, out):
        if isinstance(res, BaseException):
            raise res
        results[i] = res
    return results
