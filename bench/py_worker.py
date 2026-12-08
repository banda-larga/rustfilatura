"""Run one Python-importable extractor over a list of documents; one JSON line per document.

usage: python py_worker.py SYSTEM MODE LISTFILE
  SYSTEM: trafilatura | rustfilatura | trafilatura_rs (Hexay's port, fed decoded str)
  MODE:   fast | fallback
LISTFILE lines: "<raw html path>\t<decoded utf-8 path>"
"""

import importlib
import json
import sys
import time

system, mode, listfile = sys.argv[1:4]
mod = importlib.import_module(system)
opts = {"include_comments": False, "include_tables": True, "include_formatting": False, "fast": mode == "fast"}
# every system gets the same input: the page decoded as trafilatura decodes it (Hexay's port only
# runs str natively, the Rust crates take str), so timings exclude charset detection everywhere
pairs = [line.rstrip("\n").split("\t") for line in open(listfile, encoding="utf-8") if line.strip()]
docs = [(raw, open(dec, encoding="utf-8").read()) for raw, dec in pairs]
mod.extract(docs[0][1], **opts)  # warm-up (lazy tables, regex compilation)
for raw, data in docs:
    t = time.perf_counter()
    try:
        text, err = mod.extract(data, **opts), None
    except Exception as e:  # a crash counts as an empty result
        text, err = None, f"{type(e).__name__}: {e}"
    ms = (time.perf_counter() - t) * 1000
    print(json.dumps({"file": raw, "text": text, "ms": ms, "error": err}), flush=True)
