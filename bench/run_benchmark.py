"""Quality, output-identity and speed benchmark of rustfilatura against trafilatura and other Rust ports.

Quality uses trafilatura's own evaluation set and metric (tests/evaldata.json: for each page, text
chunks that must and must not appear in the output; precision/recall/accuracy/F1 over all chunks),
with the settings of trafilatura's benchmark: no comments, tables, no formatting, fast and fallback.

Run with an interpreter that has trafilatura (2.4.0) and rustfilatura installed:

  python bench/run_benchmark.py --tests path/to/trafilatura/tests \\
      [--hexay-python venv/bin/python]      # env with the PyPI package `trafilatura-rs`
      [--ref231-python venv/bin/python]     # env with trafilatura==2.3.1 (Hexay's target)
      [--rust-ports-bin bench/rust-ports/target/release/rust-ports-bench]
"""

import argparse
import json
import os
import re
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))


def norm(text):
    "Whitespace normalization of trafilatura's eval_common.norm."
    return re.sub(r"\s+", " ", text).strip()


def count_item(item, result):
    "Per-page (tp, fp, fn, tn), as in trafilatura's eval_common.count_item."
    if isinstance(result, str):
        resn = norm(result)
        tp = sum(1 for w in item["with"] if norm(w) in resn)
        fp = sum(1 for w in item["without"] if norm(w) in resn)
    else:
        tp = fp = 0
    return tp, fp, len(item["with"]) - tp, len(item["without"]) - fp


def scores(tp, fp, fn, tn):
    precision = tp / (tp + fp) if tp + fp else 0.0
    recall = tp / (tp + fn) if tp + fn else 0.0
    accuracy = (tp + tn) / (tp + fp + fn + tn)
    f1 = 2 * tp / (2 * tp + fp + fn) if tp else 0.0
    return precision, recall, accuracy, f1


def resolve(tests, filename):
    for sub in ("cache", "eval"):
        path = os.path.join(tests, sub, filename)
        if os.path.isfile(path):
            return path
    return None


def run_lines(cmd):
    out = subprocess.run(cmd, check=True, capture_output=True, text=True).stdout
    # split on "\n" only: str.splitlines() would also break JSON strings holding U+2028/U+2029
    return [json.loads(line) for line in out.split("\n") if line.strip()]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--tests", required=True, help="trafilatura's tests/ directory (evaldata.json, cache/, eval/)")
    ap.add_argument("--hexay-python")
    ap.add_argument("--ref231-python")
    ap.add_argument("--rust-ports-bin")
    ap.add_argument("--out", default=os.path.join(HERE, "results"))
    ap.add_argument("--limit", type=int, default=0)
    args = ap.parse_args()

    from trafilatura.utils import decode_file

    evaldata = json.load(open(os.path.join(args.tests, "evaldata.json"), encoding="utf-8"))
    items = []
    for url in sorted(evaldata):
        path = resolve(args.tests, evaldata[url]["file"])
        if path:
            items.append((path, evaldata[url]))
    if args.limit:
        items = items[: args.limit]
    os.makedirs(os.path.join(args.out, "decoded"), exist_ok=True)
    listfile = os.path.join(args.out, "docs.tsv")
    with open(listfile, "w", encoding="utf-8") as f:
        for i, (path, _) in enumerate(items):
            dec = os.path.join(args.out, "decoded", f"{i}.html")
            with open(dec, "w", encoding="utf-8", errors="surrogatepass") as g:
                g.write(decode_file(open(path, "rb").read()))
            f.write(f"{path}\t{dec}\n")
    by_file = {path: item for path, item in items}
    print(f"{len(items)} documents")

    worker = os.path.join(HERE, "py_worker.py")
    runs = {}  # (system, mode) -> {file: (text, ms)}
    jobs = [(sys.executable, "trafilatura", "trafilatura 2.4.0"), (sys.executable, "rustfilatura", "rustfilatura")]
    if args.hexay_python:
        jobs.append((args.hexay_python, "trafilatura_rs", "trafilatura-rs (PyPI, Hexay)"))
    if args.ref231_python:
        jobs.append((args.ref231_python, "trafilatura", "trafilatura 2.3.1"))
    for py, module, label in jobs:
        for mode in ("fast", "fallback"):
            print(f"running {label} [{mode}]", flush=True)
            res = run_lines([py, "-W", "ignore", worker, module, mode, listfile])
            runs[(label, mode)] = {r["file"]: (r["text"], r["ms"]) for r in res}
    if args.rust_ports_bin:
        print("running Rust crates", flush=True)
        names = {"crate-trafilatura-fast": ("crate trafilatura (nchapman)", "fast"),
                 "crate-trafilatura": ("crate trafilatura (nchapman)", "fallback"),
                 "rs-trafilatura": ("crate rs-trafilatura", "default")}
        for r in run_lines([args.rust_ports_bin, listfile]):
            label, mode = names[r["system"]]
            runs.setdefault((label, mode), {})[r["file"]] = (r["text"], r["ms"])

    # parallel throughput of rustfilatura (batch API, all cores)
    import rustfilatura

    datas = [open(line.split("\t")[1].rstrip("\n"), encoding="utf-8").read() for line in open(listfile, encoding="utf-8")]
    t = time.perf_counter()
    rustfilatura.extract_many(datas, include_comments=False, include_tables=True, include_formatting=False)
    many_s = time.perf_counter() - t

    reference = {"rustfilatura": "trafilatura 2.4.0", "crate trafilatura (nchapman)": "trafilatura 2.4.0",
                 "crate rs-trafilatura": "trafilatura 2.4.0", "trafilatura-rs (PyPI, Hexay)": "trafilatura 2.3.1"}
    rows = []
    for (label, mode), res in runs.items():
        tp = fp = fn = tn = 0
        for path, item in by_file.items():
            text = res.get(path, (None, 0))[0]
            a, b, c, d = count_item(item, text)
            tp, fp, fn, tn = tp + a, fp + b, fn + c, tn + d
        p, r, acc, f1 = scores(tp, fp, fn, tn)
        total_ms = sum(ms for _, ms in res.values())
        ident = None
        ref_label = reference.get(label)
        ref_mode = "fallback" if mode == "default" else mode
        if ref_label and (ref_label, ref_mode) in runs:
            ref = runs[(ref_label, ref_mode)]
            ident = sum(1 for f in by_file if f in res and f in ref and res[f][0] == ref[f][0])
        rows.append({"system": label, "mode": mode, "precision": p, "recall": r, "accuracy": acc, "f1": f1,
                     "seconds": total_ms / 1000, "docs_per_s": len(res) / (total_ms / 1000) if total_ms else None,
                     "identical_to": ref_label, "identical": ident, "n": len(by_file)})
    rows.sort(key=lambda x: (x["mode"], -x["f1"]))
    json.dump({"rows": rows, "extract_many_seconds": many_s, "n": len(items)}, open(os.path.join(args.out, "results.json"), "w"), indent=1)

    lines = ["| System | Mode | Precision | Recall | Accuracy | F1 | Time (1 thread) | Identical output |",
             "|---|---|---|---|---|---|---|---|"]
    for x in rows:
        ident = f"{x['identical']}/{x['n']} vs {x['identical_to']}" if x["identical"] is not None else "(reference)"
        lines.append(f"| {x['system']} | {x['mode']} | {x['precision']:.3f} | {x['recall']:.3f} | {x['accuracy']:.3f} | "
                     f"{x['f1']:.3f} | {x['seconds']:.2f}s | {ident} |")
    lines.append(f"\nrustfilatura `extract_many` (all cores, fallback): {many_s:.2f}s for {len(items)} documents")
    md = "\n".join(lines)
    open(os.path.join(args.out, "results.md"), "w").write(md + "\n")
    print(md)


if __name__ == "__main__":
    main()
