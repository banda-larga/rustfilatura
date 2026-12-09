"""Conversions between Python objects and the native extension."""

from typing import Any

import itertools

from lxml.etree import Comment, Element, ProcessingInstruction, _Element, fromstring as xml_fromstring
from lxml.html import HtmlElement

from .settings import Document, Extractor


def flatten_tree(root: HtmlElement) -> tuple:
    """Describe an lxml tree for the native side, which reads it in place (rebuilding it exactly,
    including separate text nodes); see _flatten for the description it reproduces."""
    return ("__lxml__", root, False)


def flatten_doc(element: Any) -> tuple:
    """The whole document of `element` (absolute XPath expressions see all of it, as with
    lxml) for the native side; returns (tree argument, index argument)."""
    return ("__lxml__", element, True), 0


def flatten_subtree(element: Any) -> tuple:
    """`element` and its tail only, for functions that never look outside the element (their
    result cannot depend on the rest of the document); returns (tree argument, index argument)."""
    return ("__lxml__", element, False), 0


def flatten_doc_objects(element: Any) -> tuple:
    """flatten_doc, also returning the lxml nodes of the document in iter() order: native code
    reports in-place changes by position in that list (see apply_sync)."""
    root = element.getroottree().getroot()
    return ("__lxml__", element, True), 0, list(root.iter())


def _flatten_fallback(element: Any, whole_doc: bool) -> tuple:
    "The Python walk, for trees the native reader leaves to it: (flattened tree, index of element)."
    root = element.getroottree().getroot() if whole_doc else element
    flat, idx = _flatten(root, element)
    if idx is None:
        raise ValueError("element not found in its document")
    return flat, idx


def _flatten(root: Any, target: Any, objects: list | None = None) -> tuple:
    nodes: list = []
    found = None
    stack: list = [(root, -1)]
    while stack:
        el, parent = stack.pop()
        if isinstance(el, str):
            nodes.append((1, parent, None, None, str(el)))
            if objects is not None:
                objects.append(None)
            continue
        tag = el.tag
        idx = len(nodes)
        if objects is not None:
            objects.append(el)
        if el is target:
            found = idx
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
        if objects is not None:
            objects.append(None)
    return ("__tree__", nodes), found


def build_constants(specs: dict[str, Any]) -> dict[str, Any]:
    """Python objects for the native constant specs: compiled patterns, XPath objects,
    collections and plain values."""
    import re

    from lxml.etree import XPath

    out: dict[str, Any] = {}
    for name, spec in specs.items():
        kind = spec[0]
        if kind == "re":
            out[name] = re.compile(spec[1], spec[2])
        elif kind == "xpath":
            out[name] = XPath(spec[1], **({"namespaces": {"re": "http://exslt.org/regular-expressions"}} if len(spec) > 2 and spec[2] else {}))
        elif kind == "xpaths":
            out[name] = [
                XPath(p, **({"namespaces": {"re": "http://exslt.org/regular-expressions"}} if ns else {})) for p, ns in spec[1]
            ]
        elif kind == "set":
            out[name] = set(spec[1])
        elif kind == "frozenset":
            out[name] = frozenset(spec[1])
        elif kind == "list":
            out[name] = list(spec[1])
        elif kind == "tuple":
            out[name] = tuple(spec[1])
        else:
            out[name] = spec[1]
    return out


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


_HTML_XML_PARSER = None


def tree_from_native(payload: tuple, html: bool = False) -> _Element:
    """Rebuild a tree sent by the native layer (see TreeOut in the extension): XML, the
    positions (in iter() order) of texts (2*i) and tails (2*i+1) that are empty strings rather
    than None, the kind of document the node belongs to and its place in it (-1: the document's
    root, -2: detached from the document's tree, else its position in the root tree the XML
    holds). With html=True the elements of XML documents are lxml.html elements."""
    global _HTML_XML_PARSER
    xml, marks = payload[0], payload[1]
    kind, place = (payload[2], payload[3]) if len(payload) > 3 else (0, -1)
    # UTF-8 bytes: the document's encoding is then UTF-8, as for etree.Element() (lxml records
    # the internal encoding of a str, which libxml2 2.11 uses when serializing)
    xml = xml.encode("utf-8", "surrogatepass")
    if html:
        if _HTML_XML_PARSER is None:
            from lxml import etree
            from lxml.html import HtmlElementClassLookup

            parser = etree.XMLParser()
            parser.set_element_class_lookup(HtmlElementClassLookup())
            _HTML_XML_PARSER = parser
        root = xml_fromstring(xml, _HTML_XML_PARSER)
    else:
        root = xml_fromstring(xml)
    if kind:
        root = _move_to_document(root, kind, detached=place == -2)
    if marks:
        nodes = list(root.iter())
        for mark in marks:
            node = nodes[mark >> 1]
            if mark & 1:
                node.tail = ""
            else:
                node.text = ""
    if place >= 0:
        return next(itertools.islice(root.iter(), place, None))
    return root


def _html_document(kind: int, tag: str) -> Any:
    """A root element in a new HTML document of the given kind (see TreeOut): 1 as made by
    lxml.html.Element, 2 as parsed by the HTML parser, 3 as copied by deepcopy."""
    from copy import deepcopy

    from lxml import etree
    from lxml import html as lxml_html

    if kind == 1:
        return lxml_html.Element(tag)
    from .utils import get_html_parser

    root = lxml_html.fromstring(b"<html></html>", parser=get_html_parser())
    if kind == 3:
        probe = etree.SubElement(root, "x")
        root = deepcopy(probe)
    root.tag = tag
    return root


def _move_to_document(root: Any, kind: int, detached: bool) -> Any:
    "The tree moved into a document of the given kind, as its root or detached from it."
    if detached:
        from lxml import etree

        holder = _html_document(kind, "html")
        new = etree.SubElement(holder, root.tag)  # in the holder's document
    else:
        new = _html_document(kind, root.tag)
    for key, value in root.attrib.items():
        new.set(key, value)
    new.text = root.text
    new.extend(list(root))  # moved, not copied
    if detached:
        holder.remove(new)  # the element stays in the holder's document
    return new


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


def _new_element(root: Any, name: str, html: bool = True) -> Any:
    "A new element named as the parser may name it (prefixed names such as o:p included)."
    try:
        return root.makeelement(name) if root is not None else _root_element(name, html)
    except ValueError:
        from lxml.html import fragment_fromstring

        if not html:
            raise
        # the HTML parser accepts names the API rejects (e.g. Word's o:p)
        el = fragment_fromstring(f"<{name}></{name}>")
        if el.tag != name:
            raise
        return el


def _root_element(name: str, html: bool) -> Any:
    from lxml import etree
    from lxml import html as lxml_html

    return lxml_html.Element(name) if html else etree.Element(name)


def _root_like(like: Any, name: str) -> Any:
    """A new root element in a copy of `like`'s document, as deepcopy(like) makes it (same
    encoding, XML version and DOCTYPE information): a childless element appended to `like` for
    the time of the copy is copied instead of the whole tree."""
    from copy import deepcopy

    from lxml import etree

    probe = etree.SubElement(like, "x")
    try:
        root = deepcopy(probe)
    finally:
        like.remove(probe)
    root.tag = name
    return root


def tree_from_entries(entries: list, html: bool = True, like: Any = None) -> Any:
    """Build a new tree from native entries (as from sync_out): node by node, so HTML trees
    keep attributes such as xmlns as plain attributes (an XML round-trip would turn them into
    namespace declarations). With `like`, the tree's document is a copy of like's, as for
    deepcopy(like)."""
    from lxml import etree

    built: list = []
    for kind, parent, _orig, name, attrs, text, tail in entries:
        if kind == 0:
            obj = None
            if not built and like is not None:
                try:
                    obj = _root_like(like, name)
                except ValueError:
                    obj = None
            if obj is None:
                obj = _new_element(built[0] if built else None, name, html)
            for key, value in attrs:
                obj.set(key, value)
            obj.text = text
        elif kind == 2:
            obj = etree.Comment(text)
        elif kind == 3:
            obj = etree.ProcessingInstruction(name, text)
        else:
            obj = etree.Entity(name)
        if parent >= 0:
            built[parent].append(obj)
        obj.tail = tail
        built.append(obj)
    return built[0] if built else None


def apply_sync(objects: list, entries: list) -> None:
    """Patch an lxml tree to the final state the native code left it in.

    `objects` are the lxml nodes of the flattened input (flatten_doc_objects), `entries` the
    native sync_out list: (kind, parent entry, original index or -1, name, attributes, text,
    tail) in pre-order. Surviving nodes keep their identity, removed ones are detached, new
    ones are created."""
    from lxml import etree

    if not entries:
        return
    root = objects[entries[0][2]]
    built = []
    for kind, _parent, orig, name, _attrs, text, _tail in entries:
        obj = objects[orig] if orig >= 0 else None
        if obj is None:
            if kind == 0:
                obj = _new_element(root, name)
            elif kind == 2:
                obj = etree.Comment(text)
            elif kind == 3:
                obj = etree.ProcessingInstruction(name, text)
            else:
                obj = etree.Entity(name)
        built.append(obj)
    children: dict[int, list] = {}
    for i, entry in enumerate(entries):
        if entry[1] >= 0:
            children.setdefault(entry[1], []).append(built[i])
    # structure first (moving an element moves its tail), then contents
    for i, obj in enumerate(built):
        if entries[i][0] == 0:
            new = children.get(i, [])
            current = list(obj)
            if len(current) != len(new) or any(a is not b for a, b in zip(current, new)):
                obj[:] = new
    for i, (kind, _parent, _orig, name, attrs, text, tail) in enumerate(entries):
        obj = built[i]
        if kind == 0:
            if obj.tag != name:
                obj.tag = name
            if list(obj.attrib.items()) != attrs:
                obj.attrib.clear()
                for key, value in attrs:
                    obj.set(key, value)
            if obj.text != text:
                obj.text = text
        elif kind in (2, 3) and obj.text != text:
            obj.text = text
        if obj.tail != tail:
            obj.tail = tail
