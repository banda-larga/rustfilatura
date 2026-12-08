"""Conversions between Python objects and the native extension."""

from typing import Any

from lxml.etree import Comment, Element, ProcessingInstruction, _Element, fromstring as xml_fromstring
from lxml.html import HtmlElement

from .settings import Document, Extractor


def flatten_tree(root: HtmlElement) -> tuple:
    """Describe an lxml tree node by node (pre-order, with parent indices) so that the
    native side can rebuild it exactly, including separate text nodes."""
    nodes: list = []
    stack: list = [(root, -1)]
    while stack:
        el, parent = stack.pop()
        if isinstance(el, str):
            nodes.append((1, parent, None, None, str(el)))
            continue
        tag = el.tag
        idx = len(nodes)
        if isinstance(tag, str):
            nodes.append((0, parent, tag, list(el.attrib.items()), None))
            children = el.xpath("node()")
            for child in reversed(children):
                stack.append((child, idx))
        elif tag is Comment:
            nodes.append((2, parent, None, None, el.text))
        elif tag is ProcessingInstruction:
            nodes.append((3, parent, el.target, None, el.text))
        else:  # entity
            nodes.append((4, parent, el.name, None, None))
    if root.tail is not None:
        nodes.append((1, -2, None, None, root.tail))
    return ("__tree__", nodes)


class _Unsupported(Exception):
    "input type not accepted by load_html"


def native_input(filecontent: Any) -> Any:
    """Mirror load_html() input handling: lxml.html trees, responses, bytes and str."""
    if isinstance(filecontent, HtmlElement):
        return flatten_tree(filecontent)
    if hasattr(filecontent, "data") and not isinstance(filecontent, (bytes, str)):
        filecontent = filecontent.data
    if not isinstance(filecontent, (bytes, str)):
        raise TypeError("incompatible input type", type(filecontent))
    return filecontent


def options_dict(options: Extractor) -> dict[str, Any]:
    "Resolved Extractor attributes for the native layer."
    date_params = {}
    for key, value in options.date_params.items():
        if hasattr(value, "isoformat") and not isinstance(value, str):
            value = value.isoformat()
        date_params[key] = value
    return {
        "format": options.format,
        "fast": options.fast,
        "focus": options.focus,
        "comments": options.comments,
        "formatting": options.formatting,
        "links": options.links,
        "images": options.images,
        "tables": options.tables,
        "dedup": options.dedup,
        "lang": options.lang,
        "min_extracted_size": options.min_extracted_size,
        "min_output_size": options.min_output_size,
        "min_output_comm_size": options.min_output_comm_size,
        "min_duplcheck_size": options.min_duplcheck_size,
        "max_repetitions": options.max_repetitions,
        "max_file_size": options.max_file_size,
        "min_file_size": options.min_file_size,
        "max_tree_size": options.max_tree_size,
        "source": options.source,
        "url": options.url,
        "with_metadata": options.with_metadata,
        "only_with_metadata": options.only_with_metadata,
        "tei_validation": options.tei_validation,
        "date_params": date_params,
        "author_blacklist": list(options.author_blacklist),
        "url_blacklist": list(options.url_blacklist),
    }


def tree_from_native(payload: tuple[str, list[int]]) -> _Element:
    """Rebuild a tree sent by the native layer: XML plus the positions (in iter() order) of
    texts (2*i) and tails (2*i+1) that are empty strings rather than None."""
    xml, marks = payload
    root = xml_fromstring(xml)
    if marks:
        nodes = list(root.iter())
        for mark in marks:
            node = nodes[mark >> 1]
            if mark & 1:
                node.tail = ""
            else:
                node.text = ""
    return root


def to_document(data: dict[str, Any]) -> Document:
    "Build a Document from the native snapshot (trees are given as XML)."
    body = data.pop("body")
    commentsbody = data.pop("commentsbody")
    doc = Document()
    for key, value in data.items():
        setattr(doc, key, value)
    doc.body = tree_from_native(body) if body is not None else Element("body")
    doc.commentsbody = tree_from_native(commentsbody) if commentsbody is not None else Element("body")
    return doc
