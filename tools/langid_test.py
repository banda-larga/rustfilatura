"""Parity with trafilatura when py3langid is installed (language filter, detected language in the
metadata, crawler language check), sequential and with extract_many's native threads.

usage: python tools/langid_test.py pages.txt [limit]   (needs py3langid; exits 1 on any difference)
"""

import importlib
import json
import sys

import py3langid  # noqa: F401  # the point of this test

import rustfilatura
import trafilatura


def main() -> None:
    pages = open(sys.argv[1]).read().splitlines()[: int(sys.argv[2]) if len(sys.argv) > 2 else None]
    raw = [open(p, "rb").read() for p in pages]
    assert trafilatura.utils.LANGID_FLAG and importlib.import_module("rustfilatura.utils").LANGID_FLAG
    diff = total = filtered = detected = 0
    for lang in (None, "en", "de", "fr", "xx"):
        for meta in (False, True):
            for fast in (False, True):
                kw = dict(target_language=lang, with_metadata=meta, fast=fast, output_format="json" if meta else "txt")
                ref = [trafilatura.extract(r, **kw) for r in raw]
                seq = [rustfilatura.extract(r, **kw) for r in raw]
                par = rustfilatura.extract_many(raw, workers=8, **kw)
                for a, b, c in zip(ref, seq, par):
                    total += 1
                    if not (a == b == c):
                        diff += 1
                        if diff <= 5:
                            print("DIFF", kw, repr(a)[:100], repr(b)[:100], repr(c)[:100])
                    filtered += a is None and lang is not None
                    detected += bool(meta and a and json.loads(a).get("language"))
    ts, rs = importlib.import_module("trafilatura.spider"), importlib.import_module("rustfilatura.spider")
    for r in raw:
        html = r.decode("utf-8", "replace")
        for lang in (None, "en", "de", "xx"):
            total += 1
            diff += ts.is_target_language(html, lang) != rs.is_target_language(html, lang)
    print(f"{total} checks, {diff} differences ({filtered} pages filtered by language, {detected} detected languages)")
    sys.exit(1 if diff else 0)


if __name__ == "__main__":
    main()
