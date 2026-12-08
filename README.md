# rustfilatura

**[trafilatura](https://github.com/adbar/trafilatura) 2.4.0, reimplemented in Rust: the same output, the same Python API, ~5.5× faster on one core and ~35× with all cores.**

rustfilatura is not "inspired by" trafilatura: it reproduces it. Every rule, XPath expression, regular expression, heuristic and
threshold is ported, together with the parts of its dependencies that decide the output (lxml/libxml2 tree semantics,
htmldate, courlan, dateparser, python-dateutil, charset_normalizer, urllib3, CPython's `re`, codecs and `_strptime`).
The goal is byte-identical results, checked against trafilatura on every release-relevant code path.

```python
import rustfilatura as trafilatura   # drop-in

downloaded = trafilatura.fetch_url("https://github.blog/2019-03-29-leader-spotlight-erin-spiceland/")
trafilatura.extract(downloaded)                                  # same text as trafilatura
trafilatura.extract(downloaded, output_format="markdown", with_metadata=True)
trafilatura.bare_extraction(downloaded)                          # Document with lxml trees, as in trafilatura

# extension: parallel batch extraction in native threads (GIL released)
trafilatura.extract_many(list_of_html, output_format="json", workers=0)
```

## Benchmarks

### Quality, output identity and speed (trafilatura's evaluation set)

trafilatura's own benchmark data and metric: 990 annotated web pages
([`tests/evaldata.json`](https://github.com/adbar/trafilatura/tree/master/tests)), each with text chunks that must
and must not appear in the output; settings of trafilatura's benchmark (no comments, tables, no formatting).
"Identical output" compares the extracted text with the version of trafilatura each port reproduces.
Every system gets the same input (the page decoded as trafilatura decodes it); times are single-threaded
extraction time, Apple M-series, Python 3.12.

| System | Mode | Precision | Recall | Accuracy | F1 | Time (1 thread) | Identical output |
|---|---|---|---|---|---|---|---|
| trafilatura 2.4.0 (Python) | fallback | 0.908 | 0.948 | 0.926 | 0.928 | 11.22 s | (reference) |
| **rustfilatura** | fallback | **0.908** | **0.948** | **0.926** | **0.928** | **2.11 s** | **990/990** vs 2.4.0 |
| trafilatura-rs (PyPI, Hexay) | fallback | 0.907 | 0.946 | 0.925 | 0.926 | 2.48 s | 980/990 vs 2.3.1 |
| trafilatura 2.3.1 (Python) | fallback | 0.907 | 0.946 | 0.925 | 0.926 | 15.50 s | (reference) |
| crate `trafilatura` (nchapman/trafilatura-rs) | fallback | 0.897 | 0.936 | 0.914 | 0.916 | 8.60 s | 3/990 vs 2.4.0 |
| crate `rs-trafilatura` | default | 0.850 | 0.936 | 0.886 | 0.891 | 13.40 s | 2/990 vs 2.4.0 |
| trafilatura 2.4.0 (Python) | fast | 0.908 | 0.936 | 0.921 | 0.922 | 8.99 s | (reference) |
| **rustfilatura** | fast | **0.908** | **0.936** | **0.921** | **0.922** | **1.61 s** | **990/990** vs 2.4.0 |
| trafilatura-rs (PyPI, Hexay) | fast | 0.907 | 0.934 | 0.919 | 0.920 | 1.89 s | 990/990 vs 2.3.1 |
| crate `trafilatura` (nchapman/trafilatura-rs) | fast | 0.903 | 0.920 | 0.911 | 0.911 | 5.21 s | 7/990 vs 2.4.0 |

rustfilatura `extract_many` (all 10 cores, fallback): **0.32 s** for the 990 pages (35× trafilatura).

How the other ports compare:

- **trafilatura-rs on PyPI** ([Hexay/trafilatura-rs](https://github.com/Hexay/trafilatura-rs)) is a close
  reproduction of trafilatura **2.3.1** (and 1.11): its quality is that of trafilatura 2.3.1; rustfilatura's
  single-thread extraction is ~15% faster (while running 2.4.0's somewhat heavier pipeline). It covers the extraction functions (`extract`, `bare_extraction`,
  `baseline`, `html2txt`, `extract_metadata`, `find_date`) and runs them in Rust only next to the trafilatura/lxml
  versions it reproduces, falling back to Python trafilatura otherwise (e.g. with trafilatura 2.4.0 installed).
- **The `trafilatura` crate** ([nchapman/trafilatura-rs](https://github.com/nchapman/trafilatura-rs), a port of
  go-trafilatura) and **`rs-trafilatura`** (which adds its own page-type models) are independent extractors in the
  trafilatura family rather than reproductions: different output, lower scores on this set.

rustfilatura reproduces the current release (2.4.0) without needing trafilatura installed, covers the whole library
(downloads, feeds, sitemaps, crawler, CLI, all output formats), and adds a parallel batch API.

### Throughput and memory (1047-page test corpus, all output paths)

| | trafilatura 2.4.0 | rustfilatura |
|---|---|---|
| `extract()` loop, 1 thread | 12.5 s | 2.4 s |
| `extract(output_format="json", with_metadata=True)` loop | 21.0 s | 5.2 s |
| `extract_many()`, 10 threads | — | 0.35 s |
| `extract()` on lxml trees (300 pages, the tree given as input) | 3.36 s | 0.71 s |
| small page, per call | 275 µs | 37 µs |
| peak memory of the largest page (1.6 MB HTML) | +31 MB | +13 MB |
| peak RSS, whole corpus, sequential (corpus itself: 192 MB) | 334 MB | 280 MB |
| peak RSS, `extract_many()` with 10 threads | — | 495 MB (low-memory mode: 430 MB) |

### Reproduce

```sh
git clone https://github.com/adbar/trafilatura          # evaluation data (tests/)
pip install trafilatura==2.4.0 . && cargo build --release --manifest-path bench/rust-ports/Cargo.toml
python bench/run_benchmark.py --tests trafilatura/tests \
    --hexay-python /path/to/env-with-trafilatura-rs/bin/python \
    --ref231-python /path/to/env-with-trafilatura-2.3.1/bin/python \
    --rust-ports-bin bench/rust-ports/target/release/rust-ports-bench
```

## What is covered

| trafilatura module | rustfilatura |
|---|---|
| `core`: `extract`, `bare_extraction`, `extract_with_metadata` | native, identical output in txt / markdown / json / csv / xml / xmltei / html |
| `metadata`, `json_metadata`, htmldate (`find_date`), dateparser, dateutil | native |
| `baseline`, `html2txt`, `external` (readability, jusText fallbacks) | native |
| `utils` (`load_html`, `decode_file`, charset detection), `deduplication` | native |
| `downloads` (`fetch_url`, `fetch_response`, `is_live_page`, buffered downloads) | native HTTP client reproducing urllib3: retries, backoff, redirects, cookies, SSRF protection, TLS fallback |
| `feeds`, `sitemaps`, `spider` (`focused_crawler`), courlan's `UrlStore` | native |
| `cli`, `cli_utils` | `rustfilatura` command, same options and output as `trafilatura` |
| `xml`, `htmlprocessing`, `main_extractor`, … (low-level helpers on lxml trees) | trafilatura's Python modules, shipped as is |
| internals of the native modules (`metadata.extract_title`, `core.trafilatura_sequence`, `feeds.find_links`, `SitemapObject`, `CrawlParameters`, constants such as `metadata.TITLE_XPATHS`, …) | native functions with trafilatura's signatures; constants built from the tables the native code uses |
| courlan and htmldate functions those modules import (`check_url`, `extract_links`, `normalize_url`, `find_date`, …) | native ports (rustfilatura does not depend on courlan or htmldate) |

The whole namespace of trafilatura's modules is there, internals included. Functions that change a tree in place
change the caller's lxml tree the same way (surviving elements keep their identity). Trees passed to the native code
are copied straight from lxml's libxml2 nodes (about 0.3 ms for a whole page): the internals doing real work are
1.2–2.8× faster than trafilatura's (`trafilatura_sequence`, `extract_author`, `extract_catstags`, `basic_cleaning`,
`block_text`, …), while lookups that only read a few nodes (`extract_url`, `extract_language`, `examine_meta`) are
slower than lxml's own finds, since they still pay for the copy.

## Exactness

Everything below is compared with the Python libraries, output for output:

- the extraction pipeline on a 1047-page corpus (UTF-8 and legacy encodings) in every output format and option
  combination (fast, precision, recall, comments, tables, links, images, formatting, metadata, TEI), plus the full
  Python API (`bare_extraction` trees included) and the 990-page evaluation set above;
- htmldate/dateparser/dateutil on 51k date strings; charset detection on 5.3k files in 39 encodings; CPython codecs
  on 400k fuzz cases; URL parsing, robots.txt and `UrlStore` on randomized operation sequences;
- every regular expression the port compiles (5,338 patterns) against Python's `re`/`regex` on corpus snippets and
  case-variant strings, including Python's own IGNORECASE rules (e.g. `İ`/`ı`);
- downloads against local HTTP/HTTPS servers (redirects, retries, chunked/compressed bodies, malformed responses,
  cookies), feeds/sitemaps/crawls on a test site, and 28 CLI invocations;
- log records (`tools/logging_test.py`, `tools/logging_net_test.py`, in CI): the record streams of both packages
  on 11 call variants over 1,047 pages (11,517 calls), edge-case inputs and the network functions on a test site,
  0 differences;
- the module internals (`tools/internals_test.py`, in CI): every helper and constant against trafilatura, courlan and
  htmldate, including in-place tree changes and crawl-store contents (137,912 checks on 300 pages, 0 differences);
- the HTML parser against lxml: every corpus page and a differential fuzz test on random byte documents
  (`tools/parse_fuzz.py`, in CI);
- trafilatura's own test suite run against rustfilatura: 1,921 of the 2,040 tests that pass on trafilatura 2.4.0
  pass; the others replace module functions with mocks (canned network responses, patched internals such as
  `core.trafilatura_sequence`), which the native code does not see (see below).

The reference is trafilatura 2.4.0 running on CPython 3.12 with lxml 6.2.1 (libxml2 2.14.6), the setup the
parity tests use. Python's Unicode tables and lxml's bundled libxml2 change between versions, which can change
trafilatura's own output; rustfilatura's behaviour is fixed to that reference. On Windows, lxml 6.2.1's wheels
bundle libxml2 2.11.9, so trafilatura parses some documents differently there; rustfilatura's extraction gives the
reference results on every platform (CI checks its Windows build against trafilatura's results saved on Linux).
`load_html` returns a tree parsed by the installed lxml, as trafilatura's does, so on Windows it and the calls on
its tree match trafilatura on Windows.

Known differences:

- `downloads` does not provide the urllib3 pool and connection classes or the pycurl handles (`create_pool`,
  `_initiate_pool`, `_get_retry_strategy`, `_Safe*`, `_final_url`, `_send_pycurl_request`, …): the native HTTP client
  replaces them.
- The native pipeline does not call back into Python: monkeypatching a module function or constant (e.g.
  `core.trafilatura_sequence`, `sitemaps.fetch_url`, `baseline.DEDUPE_SCAN_CAP`) does not change what `extract()` or
  the crawlers do. The settings trafilatura documents as user-modifiable are honored: config files and `Extractor`
  options, in-place changes to `settings.MANUALLY_CLEANED`, `MANUALLY_STRIPPED` and `CUT_EMPTY_ELEMS`, and a
  reassigned `deduplication.LRU_TEST`.
- `UrlStore.urldict` is a read-only snapshot of the native store.
- Log records: the INFO, WARNING and ERROR records of trafilatura, htmldate and courlan are emitted through Python's
  `logging` by the same loggers (`rustfilatura.<module>`), with the same messages and arguments, so CLI stderr is the
  same; the DEBUG records (traces of the extraction steps, shown with `-vv`) are not reproduced.
- Of trafilatura's optional extras, py3langid is used when installed (language filter with `target_language`, the
  detected language in the metadata, the crawler's language check: identical to trafilatura with py3langid, tested
  in CI). The others are treated as not installed (brotli, zstd, pycurl, PySocks): results equal trafilatura's
  without them.
- A pickled `UrlStore` uses its own format.
- Characters U+100000–U+1007FF are used internally to carry lone surrogates.

## Install

```sh
pip install rustfilatura           # Python >= 3.10
```

From source (Rust ≥ 1.80, a C compiler for the vendored libxml2):

```sh
pip install maturin && maturin develop --release
```

Command line: `rustfilatura -u https://example.org` (same options as `trafilatura`).

## Memory modes

libxml2's memory is managed in one of two ways, switchable at any time (affects extractions started afterwards):

```python
rustfilatura.set_memory_mode("fast")   # default
rustfilatura.set_memory_mode("low")    # or RUSTFILATURA_MEMORY=low in the environment
```

- **fast**: during an extraction every libxml2 allocation is a bump allocation in a per-thread region, frees are no-ops
  and the whole region is reset when the extraction ends; tree copies share interned names and text. No per-node
  teardown at all.
- **low**: regular allocations, intermediate trees released as soon as trafilatura would drop them, finished trees
  freed on a background thread. ~15–20% slower; lower peak in multi-threaded batches, since no region is kept
  between pages (each thread's region keeps up to 32 MB for reuse).

Output is identical in both modes.

## How it works

- `crates/libxml2-sys`: vendored libxml2 2.14 (the parser lxml uses) plus a C shim reproducing lxml's
  serialization and parser setup. A few marked patches make the HTML tokenizer faster without changing the trees it
  builds (fast paths for runs of plain text and valid UTF-8, hash tables instead of binary searches for tag
  properties, element names interned in the document dictionary); every corpus page and a differential fuzz test
  (`tools/parse_fuzz.py`) parse to the same tree as lxml.
- `crates/rustfilatura`: the port. A DOM layer with lxml's semantics (text/tail, `iter`, `strip_tags`, …), a native
  XPath engine for trafilatura's expressions, `pyre` (Python `re`/`regex` syntax and semantics on top of
  fancy-regex/regex), and the modules of trafilatura, htmldate, courlan and their dependencies.
- `crates/rustfilatura-py`: pyo3 bindings and the Python package. The GIL is released during extraction; input
  bytes/str are read in place, lxml trees are copied directly from their libxml2 nodes; trees come back as lxml
  elements.

Performance work: a bump-region allocator for libxml2 (see Memory modes) and a direct tree copier, mimalloc, DFA-only regex
paths where captures are not needed; tag tests by interned-name pointer, with whole-tree scans skipped when the tag
does not occur in the document's dictionary; vectorized text-length and control-character scans; predicate
filtering fused into the XPath axis walk with precompiled substring searchers; allocation-free attribute reads;
copy-on-write HTML repair; zero-copy inputs. Every shortcut has a check mode (`RUSTFILATURA_CHECK_SKIP`,
`RUSTFILATURA_XPATH_CHECK`, `RUSTFILATURA_CHECK_COPY`, `RUSTFILATURA_POISON_REGION`) that verifies it against the
general path. Details in [NOTES.md](NOTES.md).

## License

Apache-2.0, like trafilatura. See [NOTICE](NOTICE) for the projects whose code or data is ported or included.
trafilatura is by Adrien Barbaresi; this project is not affiliated with it.
