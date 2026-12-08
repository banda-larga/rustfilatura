"""Compare the public Python API of trafilatura and rustfilatura on corpus files.

usage: python tools/pyapi_test.py pages.txt [limit] [--save FILE | --expect FILE]

--save FILE   run trafilatura only and save its results (on the reference setup: lxml with libxml2 2.14.6)
--expect FILE compare rustfilatura with saved results (platforms whose lxml bundles another libxml2, e.g.
              Windows wheels with 2.11.9, where trafilatura itself parses differently); the calls on trees
              parsed by load_html, which uses the installed lxml as trafilatura does, are compared with the
              local trafilatura
"""
import json, os, sys, warnings, logging
warnings.simplefilter("ignore")
logging.disable(logging.CRITICAL)
from lxml import etree

args = sys.argv[1:]
mode, ref_file = None, None
for flag in ("--save", "--expect"):
    if flag in args:
        i = args.index(flag)
        mode, ref_file = flag[2:], args[i + 1]
        del args[i:i + 2]
paths = open(args[0], encoding="utf-8").read().splitlines()[: int(args[1]) if len(args) > 1 else None]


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


TREE_CALLS = ("load_html", "extract(tree)", "extract_metadata")


def tree_results(pkg, data):
    "Results of load_html (parsed by the installed lxml) and of the calls on its tree."
    out = {}
    tree = pkg.load_html(data)
    out["load_html"] = tostr(tree)
    if tree is not None:
        out["extract(tree)"] = pkg.extract(tree, output_format="xml")
        out["extract_metadata"] = doc_fields(pkg.extract_metadata(tree))
    return json.loads(json.dumps(out))


def results(pkg, data):
    "Results of the API calls on one page, by call name."
    out = tree_results(pkg, data)
    for kw in ({}, {"output_format": "xml", "with_metadata": True}, {"output_format": "markdown", "include_links": True, "include_images": True},
               {"output_format": "json", "with_metadata": True}, {"fast": True}, {"favor_recall": True}, {"favor_precision": True, "include_comments": False}):
        out["extract%s" % sorted(kw)] = pkg.extract(data, **kw)
    out["bare_extraction"] = doc_fields(pkg.bare_extraction(data, with_metadata=True))
    try:
        b = pkg.baseline(data)
        out["baseline"] = (tostr(b[0]), b[1], b[2])
    except Exception as e:
        out["baseline"] = repr(e)
    out["html2txt"] = pkg.html2txt(data)
    # as saved: tuples read back as lists
    return json.loads(json.dumps(out))


fails = {}
saved = {}
expected = json.load(open(ref_file, encoding="utf-8")) if mode == "expect" else None
import trafilatura
if mode != "save":
    import rustfilatura
for p in paths:
    data = open(p, "rb").read()
    key = os.path.basename(p)
    if mode == "save":
        saved[key] = results(trafilatura, data)
        continue
    if mode == "expect":
        a = {k: v for k, v in expected[key].items() if k not in TREE_CALLS}
        a.update(tree_results(trafilatura, data))
    else:
        a = results(trafilatura, data)
    b = results(rustfilatura, data)
    for name in sorted(set(a) | set(b)):
        if a.get(name) != b.get(name):
            if name not in fails:
                x, y = json.dumps(a.get(name), ensure_ascii=True), json.dumps(b.get(name), ensure_ascii=True)
                i = next((i for i, (c, d) in enumerate(zip(x, y)) if c != d), min(len(x), len(y)))
                print("first difference", name, p, "at", i, "\n   want:", x[max(0, i - 80):i + 120], "\n   got: ", y[max(0, i - 80):i + 120])
            fails.setdefault(name, []).append(p)
if mode == "save":
    with open(ref_file, "w", encoding="utf-8") as f:
        json.dump(saved, f)
print(len(paths), "files")
for k, v in fails.items():
    print("FAIL", k, len(v), v[:3])
print("done")
sys.exit(1 if fails else 0)
