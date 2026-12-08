"""Benchmark trafilatura vs rustfilatura through the Python API."""
import sys, time, warnings, logging, os
warnings.simplefilter("ignore"); logging.disable(logging.CRITICAL)
import trafilatura, rustfilatura
paths = open(sys.argv[1]).read().splitlines()
docs = [open(p, "rb").read() for p in paths]
mode = sys.argv[2] if len(sys.argv) > 2 else "txt"
kw = {"output_format": "xml", "with_metadata": True} if mode == "meta" else {}
t = time.time(); a = [trafilatura.extract(d, **kw) for d in docs]; tp = time.time() - t
t = time.time(); b = [rustfilatura.extract(d, **kw) for d in docs]; tr = time.time() - t
t = time.time(); c = rustfilatura.extract_many(docs, **kw); tm = time.time() - t
print(f"{mode}: python {tp:.2f}s  rust {tr:.2f}s ({tp/tr:.1f}x)  rust parallel {tm:.2f}s ({tp/tm:.1f}x, {os.cpu_count()} cpus)  equal={a == b == c}")
