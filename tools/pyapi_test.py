"""Compare the public Python API of trafilatura and rustfilatura on corpus files."""
import sys, warnings, logging
warnings.simplefilter("ignore")
logging.disable(logging.CRITICAL)
import trafilatura, rustfilatura
from lxml import etree

paths = open(sys.argv[1]).read().splitlines()[: int(sys.argv[2]) if len(sys.argv) > 2 else None]
fails = {}

def same(name, a, b, path):
    if a != b:
        fails.setdefault(name, []).append(path)

def tostr(el):
    return None if el is None else etree.tostring(el, encoding="unicode")

def doc_fields(d):
    if d is None:
        return None
    out = {}
    for k in d.__slots__:
        v = getattr(d, k)
        out[k] = tostr(v) if k in ("body", "commentsbody") else v
    return out

for p in paths:
    data = open(p, "rb").read()
    for kw in ({}, {"output_format": "xml", "with_metadata": True}, {"output_format": "markdown", "include_links": True, "include_images": True},
               {"output_format": "json", "with_metadata": True}, {"fast": True}, {"favor_recall": True}, {"favor_precision": True, "include_comments": False}):
        a = trafilatura.extract(data, **kw); b = rustfilatura.extract(data, **kw)
        same("extract%s" % sorted(kw), a, b, p)
    a = trafilatura.bare_extraction(data, with_metadata=True); b = rustfilatura.bare_extraction(data, with_metadata=True)
    same("bare_extraction", doc_fields(a), doc_fields(b), p)
    tree = trafilatura.load_html(data); tree2 = rustfilatura.load_html(data)
    same("load_html", tostr(tree), tostr(tree2), p)
    if tree is not None:
        a = trafilatura.extract(tree, output_format="xml"); b = rustfilatura.extract(tree2, output_format="xml")
        same("extract(tree)", a, b, p)
        same("extract_metadata", doc_fields(trafilatura.extract_metadata(tree)), doc_fields(rustfilatura.extract_metadata(tree2)), p)
    try:
        a = trafilatura.baseline(data); a = (tostr(a[0]), a[1], a[2])
    except Exception as e:
        a = repr(e)
    try:
        b = rustfilatura.baseline(data); b = (tostr(b[0]), b[1], b[2])
    except Exception as e:
        b = repr(e)
    same("baseline", a, b, p)
    same("html2txt", trafilatura.html2txt(data), rustfilatura.html2txt(data), p)
print(len(paths), "files")
for k, v in fails.items():
    print("FAIL", k, len(v), v[:3])
print("done")
sys.exit(1 if fails else 0)
