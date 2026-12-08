"""Conversions between Python objects and the native extension."""

from typing import Any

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


def tree_from_native(payload: tuple[str, list[int]], html: bool = False) -> _Element:
    """Rebuild a tree sent by the native layer: XML plus the positions (in iter() order) of
    texts (2*i) and tails (2*i+1) that are empty strings rather than None. With html=True
    the elements are lxml.html elements (as for trees parsed by load_html)."""
    global _HTML_XML_PARSER
    xml, marks = payload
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


def tree_from_entries(entries: list, html: bool = True) -> Any:
    """Build a new tree from native entries (as from sync_out): node by node, so HTML trees
    keep attributes such as xmlns as plain attributes (an XML round-trip would turn them into
    namespace declarations)."""
    from lxml import etree

    built: list = []
    for kind, parent, _orig, name, attrs, text, tail in entries:
        if kind == 0:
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
