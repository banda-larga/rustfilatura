"""
Extraction configuration and processing functions
(same signatures and behaviour as trafilatura.core, computed natively).
"""

import json  # noqa: F401
import logging
import re  # noqa: F401
import warnings
from configparser import ConfigParser
from copy import copy  # noqa: F401
from typing import Any

from lxml.etree import Element, XPath, _Element, strip_tags  # noqa: F401
from lxml.html import HtmlElement

from ._logging import native as _native
from ._convert import (
    apply_sync,
    build_constants,
    flatten_doc,
    flatten_doc_objects,
    native_input,
    options_dict,
    to_document,
    tree_from_entries,
    tree_from_native,
)
from .baseline import baseline, html2txt  # noqa: F401
from .deduplication import LRUCache, content_fingerprint, duplicate_test  # noqa: F401
from .external import compare_extraction, justext_rescue  # noqa: F401
from .htmlprocessing import (  # noqa: F401
    build_html_output,
    convert_tags,
    prune_unwanted_nodes,
    tree_cleaning,
)
from .main_extractor import DEFERRED_ATTR, _elem_text, extract_comments, extract_content  # noqa: F401
from .metadata import extract_metadata  # noqa: F401
from .settings import DEFAULT_CONFIG, Document, Extractor, sanitize_source, use_config  # noqa: F401
from .utils import (  # noqa: F401
    LANGID_FLAG,
    HtmlInput,
    check_html_lang,
    copy_clean_tree,
    document_base_url,
    language_classifier,
    language_filter,
    load_html,
    normalize_unicode,
)
from .xml import META_ATTRIBUTES, build_json_output, control_xml_output, delete_element, keeps_empty, xmltocsv, xmltotxt  # noqa: F401
from .xpaths import (  # noqa: F401
    RAW_TREE_PRUNE_XPATH,
    REMOVE_COMMENTS_AND_LISTS_XPATH,
    REMOVE_COMMENTS_XPATH,
)

LOGGER = logging.getLogger(__name__)

_C = build_constants(_native.core_constants())
# recall escalation (see trafilatura_sequence, stage 4): retry a short balanced extraction in recall mode
ESCALATION_MAX_LENGTH: int = _C["ESCALATION_MAX_LENGTH"]  # only consider extractions below this size
ESCALATION_PAGE_SHARE: float = _C["ESCALATION_PAGE_SHARE"]  # ... covering less than this share of the page text
ESCALATION_ACCEPT_RATIO: float = _C["ESCALATION_ACCEPT_RATIO"]  # accept the retry if it is this much longer
ESCALATION_JUSTEXT_RATIO: float = _C["ESCALATION_JUSTEXT_RATIO"]
TXT_FORMATS: set[str] = _C["TXT_FORMATS"]
# metadata in YAML-style Markdown headers: values that would be reinterpreted are quoted (GH #814)
_YAML_RESERVED: frozenset[str] = _C["_YAML_RESERVED"]
# "@type": "DiscussionForumPosting" or an @type array containing it
_DISCUSSION_FORUM_POSTING_RE = _C["_DISCUSSION_FORUM_POSTING_RE"]
del _C

_DOC_FIELDS = (
    "title", "author", "url", "hostname", "description", "sitename", "date", "categories", "tags",
    "fingerprint", "id", "license", "comments", "raw_text", "text", "language", "image", "pagetype", "filedate",
)  # fmt: skip


def _yaml_scalar(value: str) -> str:
    "Render a metadata string as a plain or double-quoted YAML-safe scalar."
    return _native.core_yaml_scalar(value)


def determine_returnstring(document: Document, options: Extractor) -> str:
    """Convert XML tree to chosen format, clean the result and output it as a string"""
    fields = {key: getattr(document, key, None) for key in _DOC_FIELDS}
    trees, objects = [], []
    for tree in (document.body, document.commentsbody):
        if tree is None:
            trees.append(None)
            objects.append(None)
        else:
            flat, idx, objs = flatten_doc_objects(tree)
            trees.append((flat, idx))
            objects.append(objs)
    result, body_sync, comments_sync, output = _native.core_determine_returnstring(
        fields, trees[0], trees[1], options_dict(options)
    )
    for objs, sync in ((objects[0], body_sync), (objects[1], comments_sync)):
        if objs is not None and sync is not None:
            apply_sync(objs, sync)
    if output is not None:
        # XML/TEI: the body and comments now belong to the output tree, as in trafilatura
        entries, *positions = output
        nodes = list(tree_from_entries(entries, html=False).iter())
        for obj, pos in zip((document.body, document.commentsbody), positions):
            if obj is not None and pos is not None:
                placeholder = nodes[pos]
                obj.tail = placeholder.tail
                placeholder.getparent().replace(placeholder, obj)
    return result


def _forum_thread_page(tree: HtmlElement) -> bool:
    """Detect a thread-forum page (schema.org DiscussionForumPosting), where comments are content."""
    return _native.core_forum_thread_page(*flatten_doc(tree))


def _prepare_tree(tree: HtmlElement, options: Extractor, url: str | None) -> HtmlElement:
    "Clean and convert a copy of the raw tree."
    flat, idx = flatten_doc(tree)
    return tree_from_entries(_native.core_prepare_tree(flat, idx, options_dict(options), url), like=tree)


def _extract_and_compare(cleaned_tree: HtmlElement, tree: HtmlElement, options: Extractor) -> tuple[_Element, str]:
    "Cascade stages 1-2: main extractor, then the external comparison unless in fast mode."
    cflat, cidx, cobjs = flatten_doc_objects(cleaned_tree)
    flat, idx, objs = flatten_doc_objects(tree)
    body, text, csync, sync = _native.core_extract_and_compare(cflat, cidx, flat, idx, options_dict(options))
    apply_sync(cobjs, csync)
    apply_sync(objs, sync)
    return tree_from_native(body), text


def _recall_retry(esc_tree: HtmlElement, r_options: Extractor, url: str | None) -> tuple[_Element, str]:
    """Stage-4 retry: re-run cascade stages 1-2 in recall mode on the escalation input."""
    flat, idx, objs = flatten_doc_objects(esc_tree)
    body, text, sync = _native.core_recall_retry(flat, idx, options_dict(r_options), url)
    apply_sync(objs, sync)
    return tree_from_native(body), text


def trafilatura_sequence(
    tree: HtmlElement,
    options: Extractor,
    url: str | None = None,
) -> tuple[_Element, str, _Element, str]:
    """Prepare the raw tree (cleaning, tag conversion, comment handling), then execute the
    standard cascade of extractors used by Trafilatura (see trafilatura.core.trafilatura_sequence).
    The input tree is pruned in place, as in trafilatura.

    Internal helper: its signature and 4-tuple return are not a stable API — call
    ``bare_extraction``/``extract`` instead.
    """
    flat, idx, objs = flatten_doc_objects(tree)
    body, text, cbody, ctext, sync = _native.core_trafilatura_sequence(flat, idx, options_dict(options), url)
    apply_sync(objs, sync)
    return tree_from_native(body), text, tree_from_native(cbody), ctext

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
