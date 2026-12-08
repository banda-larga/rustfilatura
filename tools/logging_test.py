"""Log records of rustfilatura compared with trafilatura's (and htmldate's/courlan's).

Both packages run the same calls with logging captured at `level`; the record streams (level,
logger with "trafilatura." read as "rustfilatura.", formatted message) must be equal.

usage: python tools/logging_test.py pages.txt [limit] [level]
"""

import logging
import sys
from collections import Counter

import rustfilatura
import trafilatura


class Collect(logging.Handler):
    def __init__(self) -> None:
        super().__init__(logging.DEBUG)
        self.records: list[tuple[str, str, str]] = []

    def emit(self, record: logging.LogRecord) -> None:
        name = record.name
        if name.startswith("trafilatura."):
            name = "rustfilatura." + name[len("trafilatura."):]
        self.records.append((record.levelname, name, record.getMessage()))


def capture(level: int, fn, *args, **kwargs) -> list:
    handler = Collect()
    loggers = [logging.getLogger(n) for n in ("trafilatura", "rustfilatura", "htmldate", "courlan", "charset_normalizer")]
    saved = [(lg.level, lg.propagate) for lg in loggers]
    for lg in loggers:
        lg.addHandler(handler)
        lg.setLevel(level)
        lg.propagate = False
    try:
        fn(*args, **kwargs)
    except Exception:  # noqa: BLE001
        pass
    finally:
        for lg, (lv, prop) in zip(loggers, saved):
            lg.removeHandler(handler)
            lg.setLevel(lv)
            lg.propagate = prop
    return handler.records


CALLS = [
    ("extract", {}),
    ("extract", {"output_format": "xml", "with_metadata": True, "include_links": True, "include_images": True}),
    ("extract", {"output_format": "xmltei", "with_metadata": True, "tei_validation": True}),
    ("extract", {"target_language": "de"}),
    ("extract", {"only_with_metadata": True, "with_metadata": True}),
    ("extract", {"fast": True, "url_blacklist": {"https://www.example.org/x"}, "url": "https://www.example.org/x", "with_metadata": True}),
    ("extract", {"favor_precision": True}),
    ("bare_extraction", {"with_metadata": True}),
    ("extract", {"output_format": "markdown", "include_formatting": True, "include_links": True, "favor_recall": True}),
    ("extract", {"include_comments": False, "include_tables": False, "output_format": "csv"}),
    ("extract_metadata", {}),
]


def main() -> None:
    pages = open(sys.argv[1], encoding="utf-8").read().splitlines()[: int(sys.argv[2]) if len(sys.argv) > 2 else None]
    level = getattr(logging, sys.argv[3]) if len(sys.argv) > 3 else logging.INFO
    raw = [open(p, "rb").read() for p in pages]
    diffs, total = 0, 0
    missing: Counter = Counter()
    extra: Counter = Counter()
    seen: Counter = Counter()
    for name, kwargs in CALLS:
        for p, data in zip(pages, raw):
            a = capture(level, getattr(trafilatura, name), data, **kwargs)
            b = capture(level, getattr(rustfilatura, name), data, **kwargs)
            total += 1
            for r in a:
                seen[(r[0], r[1], r[2].split(":")[0][:50])] += 1
            if a != b:
                diffs += 1
                ca, cb = Counter(a), Counter(b)
                for r in ca - cb:
                    missing[(r[0], r[1], r[2][:70])] += 1
                for r in cb - ca:
                    extra[(r[0], r[1], r[2][:70])] += 1
    print(f"{total} calls, {diffs} with different records; record kinds seen in trafilatura's output:")
    for (lv, lg, msg), n in sorted(seen.items(), key=lambda x: -x[1]):
        print(f"  {n:6} {lv:8} {lg:30} {msg}")
    for (lv, lg, msg), n in missing.most_common(25):
        print(f"  missing x{n}: {lv} {lg}: {msg}")
    for (lv, lg, msg), n in extra.most_common(10):
        print(f"  extra   x{n}: {lv} {lg}: {msg}")
    sys.exit(1 if diffs else 0)


if __name__ == "__main__":
    main()
