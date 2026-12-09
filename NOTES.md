# rustfilatura: 1:1 port of trafilatura 2.4.0 to Rust

Ground truth = installed release in `.venv` (trafilatura 2.4.0, htmldate 1.11.0, courlan 1.5.0,
lxml 6.2.1 bundling libxml2 2.14.6, dateparser 1.5.1, python-dateutil 4.0.0).
Snapshot of the exact sources: `ref/src/{trafilatura,htmldate,courlan}` (NOT the git HEAD in ref/trafilatura,
which is newer). lxml sources: `ref/lxml-6.2.1`. libxml2 sources: `ref/libxml2-2.14.6`.
Test corpora: `ref/trafilatura/tests/cache` (117 html), `ref/trafilatura/tests/eval` (922 html).

## Architecture (decided)
- `crates/libxml2-sys`: vendored libxml2 2.14.6 (same as lxml 6.2.1), compiled with `cc`.
  config.h / xmlversion.h hand-written (running ./configure was refused by sandbox; fine).
  Features: threads, output, push, pattern, sax1, valid, html, c14n, xpath, regexps, iso8859x.
  No iconv/icu/zlib/lzma/http/catalog/xinclude/schemas/reader/writer.
- `crates/trafilatura`: core. Option A: operate directly on libxml2 nodes, reimplementing lxml's
  Python-level semantics (text/tail, append/insert/remove/addnext/addprevious, strip_tags,
  strip_elements, copy/deepcopy incl. tail, live iterators with precomputed next node,
  ElementPath find/findall). XPath via libxml2 + custom `re:test` (EXSLT, Python-re semantics).
  Serialization via libxml2 (xmlsave / HTMLtree) like lxml.
  All docs of one extraction share one xmlDict; detached nodes tracked & freed at end.
- `crates/trafilatura-py`: pyo3 bindings; python package `rustfilatura` mirrors trafilatura API.

## Parsing facts (lxml)
- load_html: decode -> repair_faulty_html -> lxml.html.fromstring(str, parser).
  Parser: HTMLParser(collect_ids=False, default_doctype=False, encoding="utf-8",
  remove_comments=True, remove_pis=True) => options RECOVER|NONET|COMPACT|NODEFDTD,
  sax.comment=NULL, sax.processingInstruction=NULL, sax.cdataBlock=NULL.
- str input passed to libxml2 as UTF-8 (ascii) / ISO-8859-1 / UTF-16LE / UTF-32LE (PEP393 kind);
  we always pass UTF-8 bytes with encoding "UTF-8" (to verify equivalence empirically).
- lxml.html.fromstring: full html (regex ^\s*<(?:html|!doctype) I) -> root; else maybe body[0]
  or body renamed div/span (see html/__init__.py). Returned element stays inside its document.

## Python semantics to respect everywhere
- len() = code points; str.split()/strip()/isspace() use Python whitespace (incl. \x1c-\x1f).
- regex: Python `re` semantics (\s \w \d \b differ from Rust regex) -> translation layer.
- html.unescape, json.loads(strict=False), str.title(), isupper(), isalnum(), unicode_escape...

## Status log
- (see bottom, append as work progresses)

### 2026-12-07 progress
- DONE: libxml2-sys (vendored 2.14.6 + trs_shim.c), dom.rs (lxml semantics), pystr/pyre/unicode tables
  generated from CPython 3.12 (tools/gen_unicode.py), xpath.rs (re:test), elementpath.rs, urlparse.rs,
  ipaddress.rs, json.rs, htmlentities.rs (tools/gen_entities.py), settings, utils, xmlout (xml.py),
  htmlprocessing, main_extractor, baseline, justext_lite, readability, external, dedup, difflib, core.
- XPath strings exported verbatim from Python into src/xpaths_gen.rs.
- Parse trees: 1047/1047 identical to lxml (examples/parsedump.rs vs scratch parsedump.py).
- extract() txt default: 1027/1047 identical; the 20 others are all non-UTF-8 inputs (charset_normalizer).
- Harness: examples/extract.rs vs tools/ref_extract.py (same CLI flags).
- TODO: charset_normalizer port + exact Python codec tables; metadata.py, json_metadata.py,
  courlan (full), htmldate (+dateutil parser, dateparser), feeds/sitemaps/spider/downloads/cli,
  python bindings, performance work (Rust only 1.3x faster than Python so far!).
- Optional deps absent in reference env (so emulate "not installed"): brotli, zstd, cchardet, py3langid.
- Matrix (UTF-8 subset, 1020 files): md/xml/json/csv/html/precision/recall/fast/no-comments/
  images+links+formatting: ALL 100% identical (html: 2 "differences" are both KeyError in both).
- Perf: native XPath engine (fastxpath.rs) replaces libxml2 XPath for supported exprs.
  RUSTFILATURA_XPATH_CHECK=1 runs both engines & panics on mismatch (0 mismatches on corpus, 9 configs).
  RUSTFILATURA_XPATH_LIBXML=1 forces libxml2. Hand-written INVALID_XML_CHARREFS scanner (tested).
  Timing corpus txt: python 13.2s, rust 4.9s single thread. Remaining: parse 20%, deepcopy 20%.
  Ideas: custom fast node copier (reuse dict names), parallel batch API.

### 2026-12-07 (cont.) htmldate / dateutil / dateparser
- pydatetime.rs: datetime ctor validation (CPython messages), C `fromisoformat`, strftime (macOS/C locale),
  naive (local, fold=0) + aware timestamps, isoformat, `local_tz()` = CPython init_timezone
  (time.tzname/timezone/altzone via localtime_r tm_zone/tm_gmtoff), dateutil tzlocal `_isdst`.
- pystrptime.rs: CPython `_strptime` (C locale) incl. raw tuple (`strptime_raw`) for dateparser's patched strptime.
- dateutil_parser.rs: parse(timestr, fuzzy=False), exact Decimal for numeric tokens, tzlocal handling.
- dateparser.rs: DateDataParser(...htmldate settings...).get_date_data; locale data exported by
  tools/gen_dateparser.py -> src/data/dateparser.json (205 languages, month_words, tz families).
  `regex` module semantics: pyre flavor flag `RX` (tables from tools/gen_rx.py: regex \w \d \s), `\G`,
  variable-length lookbehind & possessive quantifiers (fancy-regex 0.21 supports them).
  REVERSE tz family emulated (first alternative in order matching as suffix); overlapped finditer emulated.
  Duplicate `(?P<n>` groups (relative-type-regex): `\1` = first participating group.
- pyre bug fixed: `(?P<name>` closing `>` was escaped (named groups never compiled before).
- htmldate.rs: full port of core/extractors/validators/utils (+ load_html for str/bytes; URL download TBD).
- Verification: tools/gen_datestrings.py (corpus segments + synthetic multilingual), examples/datetest.rs vs
  tools/datetest.py: modes dp, du, iso, rp, tdef, tde -> 0 differences on 50,957 strings each
  (17.7k successful dateparser parses). Corpus JSON with metadata (incl. date + fingerprint): 1020/1020 identical.
- Perf note: dateparser cold start ~2s (regex compile for 205 locales), steady ~7ms/string (python ~9ms).

### 2026-12-07 (cont.) codecs / charset_normalizer / TimSort
- codecs.rs: CPython 3.12 decoders, exact output + error ranges (strict/ignore/replace) for all 99
  charset_normalizer encodings + every charmap codec: tables from CPython via tools/gen_codecs.py
  (incremental-decoder oracle builds a decode trie per stateless CJK codec incl. error lengths),
  ported logic for UTF-7/16/32, ISO-2022 (all 7 variants, from Modules/cjkcodecs/_codecs_iso2022.c),
  HZ, gb18030 4-byte, EUC-KR make-up sequences. Name lookup = encodings.normalize_encoding + aliases.
  `b"".decode(anything)` == "" (no lookup), like PyUnicode_Decode. ASCII fast paths.
  Fuzz: examples/codectest.rs vs tools/codectest.py: 400k cases identical.
  (U+100000..U+1007FF in decoded text collides with our lone-surrogate representation.)
- timsort.rs: CPython listsort port (needed: CharsetMatch.__lt__ is not a strict weak order).
- charset_normalizer.rs: full from_bytes port (mess detector plugins, coherence, chunking, models).
  Python 3.12 `sum()` of floats = Neumaier compensated summation (py_sum). round(x, n) via exact formatting.
  NOTE md.py mess_ratio: CJK/katakana/arabic feeds are nested inside `if info.alpha`.
  trafilatura detect_encoding: <10000 bytes from_bytes(b) else from_bytes(b[:5000]+b[-5000:]) or from_bytes(b);
  htmldate detect_encoding: from_bytes(b[:15000]) or from_bytes(b).
  Verification: examples/cntest.rs vs tools/cntest.py on 5307 files (corpus + transcoded into 39 encodings,
  BOMs, declared charsets, corruption): 0 differences. CharInfo for all code points identical.
- Corpus: txt 1047/1047 and json+metadata 1047/1047 identical (non-UTF-8 files included).

### 2026-12-08 Python bindings + performance
- crates/trafilatura-py: pyo3 0.23 abi3 extension `rustfilatura._rustfilatura` + pure-Python layer in
  crates/trafilatura-py/python/rustfilatura (build: `cd crates/trafilatura-py && ../../.venv/bin/maturin develop --release`).
  settings.py / utils.py / deduplication.py are trafilatura's own files (imports patched: native detect_encoding,
  fix_relative_urls, LRUCache/LRU_TEST shared with Rust). core.py/metadata.py/baseline.py: same signatures, warnings,
  errors; options resolved by the Python Extractor and passed as a dict. lxml.html trees are transferred node by node
  (`flatten_tree`, `dom::build_html_tree`, separate text nodes preserved); Document.body/commentsbody come back as XML
  and are parsed with lxml.etree.fromstring (exact round trip). GIL released; `extract_many()` = parallel batch API.
- tools/pyapi_test.py: trafilatura vs rustfilatura public API on the full corpus (7 extract configs, bare_extraction
  with bodies, load_html, tree input, extract_metadata, baseline, html2txt): 1047/1047 identical.
- Perf: mimalloc (Rust global allocator + libxml2 via xmlMemSetup before trs_init), arenas freed on a background
  thread (bounded queue, RUSTFILATURA_SYNC_FREE=1 disables), NFC fast path (BMP bitmap of context-free NFC-stable chars,
  verified 300k cases), ASCII trim fast path. RUSTFILATURA_XPATH_PROFILE=1 prints time per XPath expression.
  Corpus (1047 files, txt): python 13.2s, rust 3.85s single thread; via Python API: 2.4x single, ~14x extract_many (10 cores).
- Verification matrix (full corpus incl. non-UTF-8): md/json/csv/prec/rec/fast/nocomm/xmlfmt/meta/txt all 0 diffs;
  html: 2 files raise KeyError in both.
- Note: comparisons spanning midnight differ (filedate/max_date use today's date).

### 2026-12-08 (cont.) downloads / feeds / sitemaps / spider / CLI
- http.rs: own HTTP/1.1 client (std::net + rustls 0.23 ring; no ureq: it always adds `Accept: */*`) reproducing
  urllib3 2.8 + http.client byte for byte: parse_url (+_encode_target, no `idna` package -> non-ASCII hosts raise),
  request headers (Host, Accept-Encoding: identity / User-Agent python-urllib3/2.8.0 when absent, latin-1 values),
  status line / 100-continue / header block via email.feedparser rules (obs-fold kept then urllib3
  _OBSOLETE_FOLD_RE, ":x" lines dropped, non-header line ends the block), HTTPHeaderDict (get joins ", ",
  store_headers keeps the last value), body framing = http.client length (first Content-Length, Python int())
  + urllib3 chunked detection (`"chunked" in TE.split(",")`), mismatching Content-Length values -> InvalidHeader
  (not retried), IncompleteRead only when urllib3 has a valid length; Retry (total/connect/read/redirect/status/other,
  is_exhausted ignores 0/None, backoff 0 then factor*2^(n-1), Retry-After incl. "0" -> backoff, invalid -> error),
  PoolManager redirects (303 -> GET, Cookie/Authorization stripped cross-host, unknown scheme / no host fail before
  retries), gzip (multi-member, trailing garbage) / deflate (zlib then raw) / multi-encoding, MAX_FILE_SIZE cap,
  SSRF vetting of the connected peer (CPython 3.12 is_global tables), TLS verify + insecure fallback, keep-alive pool
  with urllib3's dropped-connection check. RUSTFILATURA_RESOLVE="host=ip,..." overrides DNS (tests only).
- cookies.rs: MozillaCookieJar load + DefaultCookiePolicy.add_cookie_header (Netscape domain rule
  ("."+erhn).endswith(dotdomain), path rules, secure, expiry, longest path first), lru_cache(4) + clear.
- downloads.rs (fetch_url/fetch_response/is_live_page/filter_blacklist/add_to_compressed_dict/load_download_buffer/
  buffered downloads), courlan.network.redirection_test, feeds.rs, sitemaps.rs (XMLParser recover/no entities:
  dom::parse_xml_recover, lxml iter tag matching = exact Clark names), spider.rs (store passed explicitly; module
  URL_STORE shared with Python, swappable like `spider.URL_STORE = ...` in cli_utils). UrlStore is Send (Arc/RwLock).
- Verification (local servers, scratchpad): 44 URL cases x 6 configs (plain/SSRF/cookie/UA/cookie file/no redirects)
  + 32 raw-socket wire cases (chunked variants, folded/odd headers, HTTP/1.0, bad status, 100-continue, TLS self-signed
  with/without fallback): 0 diffs (native and via Python API). parse_url/is_global fuzz 60k: 0 diffs. Mini site
  (example.com mapped to 127.0.0.1): feeds 10 + sitemaps 8 + crawls 17 scenarios: 0 diffs. UrlStore Python wrapper vs
  courlan: 10 seeds x 3000 ops identical. CLI (rustfilatura entry point = trafilatura's cli.py/cli_utils.py on the
  native modules): 28 invocations incl. -i/-u/stdin/--input-dir -o/--keep-dirs/--backup-dir/--feed/--sitemap/--crawl/
  --explore/--probe/--list/-b/--url-filter: identical stdout, exit codes and output trees (process-pool output order
  is nondeterministic in both). Full corpus via CLI: identical XML tree, 1.05s vs 2.67s wall.
- Python package: downloads/feeds/sitemaps/spider/courlan_store(UrlStore, load_store)/meta/cli/cli_utils plus verbatim
  copies of xml/external/htmlprocessing/json_metadata/justext_lite/main_extractor/readability_lxml/xpaths (+data/
  tei_corpus.dtd): no dependency on trafilatura/courlan/htmldate/urllib3/certifi.
- Known differences: log records of the native network layer are not emitted through Python logging (stderr of the
  CLI differs; stdout/exit codes do not). UrlStore pickles as URLs+flags+rules (not courlan's internal layout).

### 2026-12-08 (cont.) regex conformance
- RUSTFILATURA_REGEX_DUMP=<file> logs every distinct compiled (flags, pattern). Collected 5338 patterns from the corpus
  matrix, date suites, URL/UrlStore/crawl/download harnesses (mostly dateparser's `regex`-module patterns).
- examples/regextest.rs vs tools/regex_conformance.py: finditer spans + all group spans, match(), fullmatch() in code
  point offsets, hashed per pattern, on 1918 strings (corpus HTML/text snippets, multilingual date strings, URLs) and
  3844 case-variant strings for the 5148 IGNORECASE patterns: all identical except duplicate group names in the
  `regex` module (same-named groups share one number there; spans identical, Match::name returns the participating one).
- IGNORECASE: CPython sre lowers the subject char (_PyUnicode_ToLowercase) and uses re._casefix._EXTRA_CASES; the
  `regex` module has its own asymmetric sets (i~İ, I~ı). tools/gen_case.py -> case_tables.rs (sre lower/upper,
  extra cases, measured regex-module sets); examples/gen_case_special.rs -> case_special.rs: only i/I/İ/ı differ from the
  regex crate's (?i) folding. pyre keeps engine folding and expands only those literals, classes touching them,
  classes with ranges above U+FFFF (RANGE_UNI_IGNORE) and `re` classes mixing categories with cased members, to the
  exact Python sets inside (?-i:...). No speed cost (dateparser corpus run unchanged: 35s for 31k strings).
- After the change: corpus txt/json+meta/xml+fmt+links+images/md+precision/csv+recall/fast+nocomments/xmltei all
  1047/1047 identical; dateparser/dateutil/iso/regex_parse/try_date_expr suites identical (modulo "today").

### 2026-12-08 (cont.) performance round
- Escalation check `len(html2txt(tree))` now computed read-only (baseline::html2txt_len): comment/PI and
  BASIC_CLEAN_XPATH tails go to the nearest kept preceding sibling or the parent text, block slots get " " +
  remove_control_characters, length of " ".join(split()) counted incrementally; BASIC_CLEAN_XPATH tested inline per
  element during the walk (subtrees of matches skipped). Trees with invalid XML chars use the copying version.
  Verified: examples/h2tcheck.rs 31713 roots (documents + div/article/section/main/ul/table subtrees) 0 mismatches;
  RUSTFILATURA_CHECK_HTML2TXT=1 asserts against the copying version inside bare_extraction.
- Free queue bound 32 -> 4 (same speed, -90MB peak in parallel).
- Numbers (1047 files, txt): Rust CLI example 3.70s single thread; Python API 3.8s vs trafilatura 12.5s;
  extract_many 0.67s (10 cores). Peak RSS over the loaded corpus (192MB): python +138MB, rs seq +111MB, many +426MB.
- Remaining profile (single thread): libxml2 parse ~20%, readability+justext fallback ~20%, deepcopies ~15% (all
  semantically required copies), fastxpath ~15%.

### 2026-12-08 (cont.) performance round 2 (all suites re-verified identical afterwards)
- Readability/link-density lengths: Node::trimmed_text_len() streams the subtree's text/CDATA nodes through a
  str.split() tokenizer (pystr::SplitLen) instead of building text_content() and trim(); checked on 866,921 corpus
  elements (examples/h2tcheck.rs). BASIC_CLEAN_XPATH inlined in html2txt_len.
- Tag tests without strlen (cstr_eq in Tags::Names, has_tag, tag_in). trim(): byte loop for ASCII normalization.
  set_text/set_tail skip the rebuild when the text run already is exactly one text node with that content.
- load_html: one-pass invalid-char detection (memmem for EF BF BE/BF); lazy splitlines_iter (first 4 lines of the
  4096-char head, textfilter lines); prefix_chars fast paths.
- Python layer: Extractor's config reads memoized by the raw DEFAULT section content (plain ConfigParser with
  BasicInterpolation, no instance overrides; anything else reads directly).
- Regex: `X.match_(s).is_some()` / `X.search(s).is_some()` (and is_none) rewritten crate-wide to capture-free
  `matches_at_start` / `is_search_match` (pyre::match_span_at: prefilter + anchored find, no capture slots).
- dateparser: Dictionary::known_word_match replaces the capture search of `((?:.*?(?:\W|_|\d))??)(words)(?:\Z|\W|_|\d)`
  with anchored DFA searches of `(?:words)(?:\Z|\W|_|\d)` at the candidate positions (start, or after a \W/_/\d char);
  the word end follows from the match end, and at the end of the string from `(?:words)\Z` (words are sorted longest
  first). Native split_digit_runs (re.split(r"(\d+)")) and keep_token (`^.*[^\W_].*$`). normalize_unicode: ASCII
  identity + one-entry memo. RUSTFILATURA_CHECK_DP=1 asserts each against the regex implementation (0 mismatches on
  the 31k-string suite). dateparser suite: 35s -> 16s (Python ~280s). Remaining dateparser cost in corpus runs is
  the one-time compilation of 3 regexes x 205 locales (~0.5s per process, as in Python).
- Numbers (1047 files): native txt 3.48s (was 3.70), json+metadata 5.9s; Python API txt 3.40s vs trafilatura 12.5s,
  json+metadata 5.91s vs 21.04s, extract_many 0.62s; small page 53us/call vs 275us (was 85us).

### 2026-12-08 (cont.) memory round
- Bindings now target abi3-py310 (trafilatura itself requires Python >= 3.10).
- Zero-copy inputs: bytes and ASCII str are read in place (strong reference + immutable buffer; ASCII str data
  is UTF-8, PyUnicode_AsUTF8AndSize returns it without allocating). extract_many converts non-ASCII str per
  document with the GIL just before processing (O(workers) instead of O(n) copies).
- str -> Rust conversion never uses PyUnicode_AsUTF8AndSize for non-ASCII text (to_str/to_cow would leave a
  UTF-8 copy attached to the caller's str for its lifetime): temporary encode instead.
- dom::arena_mark / release_since: documents created since a mark (minus the ones holding kept nodes) and their
  detached nodes are freed early, like Python dropping unreferenced trees: readability's working copy and
  fragments, justext's cleaned copy, extract_content's backup copy. Verified with the corpus matrix and with a
  system-allocator build under MallocScribble/MallocPreScribble (0 diffs, 0 crashes).
- Lone surrogates in str input (found by the new str tests, pre-existing): lxml parses a str from its PEP-393
  buffer (Latin-1/UCS-2/UCS-4), so libxml2 combines surrogate pairs and stops at the first unpaired surrogate;
  fromstring_bytes passes surrogatepass UTF-8 (each byte becomes U+FFFD). utils::lxml_unicode_view /
  surrogatepass_bytes reproduce both. 966 extract + 320 baseline/html2txt/metadata/bare_extraction cases: 0 diffs.
- Trees cross the binding as XML plus Node::empty_text_marks (texts/tails that are "" rather than None, which XML
  cannot carry); _convert.tree_from_native restores them.
- Peak RSS, 1047 files (data alone: bytes 192MB, str 350MB): extract_many 10 workers bytes 604 -> ~430MB,
  str 805 -> ~650MB; workers=1 461 -> 285MB; extract loop 303 -> ~285MB (trafilatura: 330MB). Per document
  (largest pages) rustfilatura needs roughly half of Python's peak (nymag 14MB vs 31MB).

### 2026-12-08 (cont.) memory modes (bump region for libxml2)
- xmlalloc.rs installs libxml2's allocator. fast (default): inside an extraction (outermost ArenaScope) libxml2
  blocks are bump-allocated in a per-thread region (16-byte header with size for realloc), free is a no-op, the
  region is reset when the outermost scope ends (chunks kept up to 32 MB, freed at thread exit). low
  (RUSTFILATURA_MEMORY=low / set_memory_mode("low")): mimalloc blocks without header, early release, background
  frees. free/realloc tell region blocks apart by address (this thread's chunks); global flags skip the
  thread-local lookup when no bump scope is active / no region exists. Long-lived libxml2 objects (cached
  compiled XPath + context, used for expressions fastxpath does not handle) are created and evaluated with
  outside_arena; libxml2's per-thread state is set up by init() before any scope; xmlResetLastError at reset.
- trs_fast_copy (C shim): deepcopy without dictionary lookups (names shared), text shared when it is a region
  block of the same dictionary (never freed or written in place: appends realloc into a new block), inline compact
  text duplicated, IDs registered like xmlCopyPropInternal; falls back to xmlDocCopyNode for namespaces, entity
  refs and other node kinds. RUSTFILATURA_CHECK_COPY=1 compares with xmlDocCopyNode (0 mismatches, 5 configs).
- RUSTFILATURA_POISON_REGION=1 fills chunks with 0xA5 at each reset: full corpus matrix, Python API test,
  extract_many in both modes, repeated prune_xpath (libxml2 XPath path), downloads/feeds/sitemaps/crawls and CLI
  suites all identical with poisoning on.
- Eval set (990 pages, 1 thread): fallback 3.18 -> 2.70 s, fast 2.38 -> 2.08 s (Hexay's 2.3.1 port: 2.49 / 1.89 s);
  extract_many 0.54 -> 0.40 s. Corpus: txt 2.9 s, json+metadata 5.2 s, small page 47 us; low mode ~15-20% slower.

### 2026-12-08 (cont.) small optimizations
- SplitLen::push_cstr: Node::trimmed_text_len reads libxml2 text once (no strlen, no is_ascii pass, no lossy
  UTF-8 copy); Python's non-ASCII whitespace recognized from its UTF-8 bytes. Fuzz test against split/join
  (200k strings, both entry points) and h2tcheck (866,921 elements): 0 mismatches.
- pystr::is_normalized (one Unicode-aware pass) + trim_owned: trim() of a freshly built string returns it without
  a copy when already normalized (13 call sites).
- fastxpath: leading predicates that do not depend on position()/last() are evaluated during the axis walk
  instead of on materialized candidate lists (Step::fused). RUSTFILATURA_XPATH_CHECK=1 over 6 configs: 0 mismatches.
- load_html: repair_faulty_html_cow copies the document only when a repair changes it (str input stays borrowed).
- Python binding: non-ASCII str input borrows the UTF-8 of a temporary bytes object (one copy instead of two).
- xmlalloc: hot-path state (active flag, bump pointer, current chunk, bounds) in a destructor-free thread-local;
  frees of blocks of the current chunk are recognized without scanning the chunk list.
- Eval set (990 pages, 1 thread): fallback 2.70 -> 2.50 s, fast 2.08 -> 1.96 s, extract_many 0.40 -> 0.36 s.
  Corpus matrix (8 configs x both memory modes, region poisoning on), pyapi_test (both modes), cargo tests: identical.

### 2026-12-08 (cont.) low-level round: faster than the 2.3.1 port
- Element names are interned in the document dictionary: trs_html_start_document gives HTML documents the
  parser's dictionary at startDocument (libxml2 leaves them without one), Arena::new pre-interns the names the
  parser implies from C literals (html/head/body), trs_fast_copy re-interns names when copying between
  dictionaries. Tags::resolve then (a) skips whole-tree scans (iter, strip_tags) when no searched name is in the
  dictionary and (b) compares names by pointer. RUSTFILATURA_CHECK_SKIP=1 walks every skipped scan, asserts every
  element name is dictionary-owned and that pointer and string matching agree on every node.
- libxml2 patches (marked "rustfilatura patch", tree-preserving): SAX2 element/attribute creation reuses the
  tokenizer's interned name (EatName when xmlDictOwns) instead of a second lookup; htmlTagLookup and
  htmlCheckAutoClose use hash tables built once in trs_init instead of bsearch with strcasecmp/strcmp
  (trs_html_lookup_selftest: all names, case variants, all pairs vs bsearch, run as a unit test); htmlParseData
  skips runs of plain bytes and valid UTF-8 characters in a tight loop (kept >64 bytes from the end unless at EOF
  so the grow check fires as before), htmlParseCharData's accelerator also passes valid UTF-8 characters
  (trs_utf8_valid_len = exactly what htmlValidateUtf8 accepts, without error reporting).
  Verified: lxml parse trees of all 1047 corpus pages identical; tools/parse_fuzz.py (random raw-byte documents with
  invalid/truncated UTF-8, NUL, CR, entities, NCRs, comments, raw-text elements; in CI) 0 mismatches, and it
  catches planted bugs (820 / 2599 diffs for two mutants).
- Vectorized scans: has_invalid_xml_chars (branch-free 64-byte blocks), SplitLen::push_bytes (16-byte blocks
  classified with a bitmask, popcount for characters and token starts; scalar decoder for blocks with non-ASCII).
- fastxpath: contains(x, 'literal') compiled to a memchr Finder (no Two-Way searcher setup per call).
- Node::get reads the attribute list directly (no CString, dictionary lookup or xmlStrdup); falls back to
  xmlGetNsProp for multi-node values and, on a miss, when the document declares DTD attribute defaults.
- xmlalloc: the hot state of one thread lives in a global owned by thread pointer (tpidrro_el0 / tpidr_el0 /
  fs:0), claimed with a CAS at scope entry: no tlv_get_addr call per libxml2 allocation for that thread; other
  threads and platforms use the thread-local. Verified single- and multi-threaded with region poisoning.
- Eval set (990 pages, 1 thread): fallback 2.50 -> 2.11 s, fast 1.96 -> 1.61 s (Hexay's 2.3.1 port: 2.48 / 1.89 s);
  extract_many 0.36 -> 0.32 s. All checks identical (corpus matrix x both modes with every check mode on,
  pyapi_test both modes, extract_many and Python-threaded extract vs trafilatura, unit tests).

### 2026-12-08 (cont.) API completeness audit with trafilatura's own test suite
- Public names of all 21 modules compared: every `__all__` name present, all shared signatures identical.
- trafilatura's tests (git checkout, slightly newer than the 2.4.0 release: 104 fail on the release itself) run
  with `trafilatura` aliased to `rustfilatura`. Fixed what they found:
  - native LRUCache now has trafilatura's full API: increment, maxsize, cache (OrderedDict snapshot), always-true
    bool, pickling/copying, ValueError for maxsize < 1; native extraction uses a reassigned
    deduplication.LRU_TEST (trafilatura reads it at call time);
  - in-place changes to MANUALLY_CLEANED / MANUALLY_STRIPPED / CUT_EMPTY_ELEMS (htmlprocessing's objects, as
    trafilatura reads them) reach the native pipeline (Extractor.tag_lists; one cached comparison per call);
  - meta.reset_caches clears the Python lru caches of the shipped modules too, and exposes trafilatura's names.
- Remaining differences are by design: 10 tests monkeypatch internals of native code (LANGID_FLAG,
  _recall_retry, justext_rescue, trafilatura_sequence); 428 network tests error because their fixture patches
  downloads._send_urllib_request (the native client is covered by tests/ against local servers); 5 test modules
  import private helpers/constants of native modules and cannot be collected.

### 2026-12-08 (cont.) module internals in Rust
- Every helper and constant of trafilatura 2.4.0's natively-run modules is exposed (135 names): metadata (19 functions,
  34 constants), baseline (9 + 8), core (7 + 6), feeds (5 + 10), sitemaps (SitemapObject + 10), spider (5 + 1), downloads
  (the parts that map to the native client), plus courlan/htmldate functions the modules import (`_courlan`,
  `_htmldate`, backed by the native ports). Constants come from the Rust tables (metadata's meta-name sets, OG
  properties, typography and META_FIELDS became data the native code reads; regexes export pattern+flags; pattern
  sources made byte-identical: CLEAN_META_TAGS, DETECT_LINKS).
- Tree arguments: the whole document of the given element is flattened (absolute XPaths see what lxml sees) and the
  call runs on the corresponding native node (`dom::build_html_tree_nodes`). In-place changes come back as a sync list
  (each node's final state by original index; `_convert.apply_sync` patches the lxml tree, surviving nodes keep their
  identity). New HTML trees come back node by node (`tree_from_entries`): an XML round trip turns xmlns attributes of
  HTML trees into namespaces; names only the HTML parser accepts (o:p) are created through a fragment parse.
- SitemapObject: Python class with trafilatura's slots; methods run the native object on its state and update the
  lists/set in place. CrawlParameters: constructor, rules/config/prune_xpath attributes. UrlStore.urldict snapshot.
- Found and fixed while comparing with trafilatura's own tests: URL arguments with lone surrogates (now carried like
  page text); native DOM setters raise UnicodeEncodeError for lone surrogates as lxml does (caught where trafilatura
  catches ValueError); extract_links(None); is_plausible_sitemap with bytes; surrogates in sitemap content.
- tools/internals_test.py (in CI): constants, functions, in-place tree effects, crawl store contents, live requests
  against a local server, courlan/htmldate on every corpus URL; 300 pages: 137,912 checks, 0 failures.
- Speed of the internals: the first version flattened the caller's whole lxml document in Python on every call
  (~4 ms per page: block_text on one paragraph re-walked the page). Now lxml trees are read in place: the `_c_node`
  pointer of lxml's public LxmlElement struct (offset probed once on a test element, Python walk as fallback) and
  dom::copy_foreign, which copies the libxml2 nodes with the same calls build_html_tree_nodes makes (proven equal:
  349,706 tree comparisons on the corpus, tools/internals_test.py tree_copy; and the reader's description equals the
  Python walk: tree_reader). In-place changes are reported by position in list(root.iter()). Functions that only read
  the given element (block_text, parse_license_element, _spaced_text) transfer that subtree only. Also speeds up
  extract()/bare_extraction() on lxml trees: 4.8x trafilatura (300 pages, identical output).
  Benchmark (150 pages): trafilatura_sequence 2.5x, extract_author 2.8x, catstags 2.4x, basic_cleaning 2.1x,
  block_text/parse_license_element 2.7x faster; extract_url/language/opengraph/examine_meta 2-6x slower (a page copy
  costs ~0.3 ms, lxml finds microseconds); _prepare_tree 0.8x (its result is rebuilt node by node in Python).

### 2026-12-08 (cont.) platforms, py3langid
- CI parity on every wheel platform: ubuntu-latest, ubuntu-24.04-arm (aarch64, tpidr_el0 allocator path),
  macos-latest, macos-15-intel (macos-13 was retired in Dec 2025; macos-15-intel is the last Intel image). The wheel
  workflow builds aarch64 Linux natively and tests each built wheel against trafilatura before publishing.
- py3langid: when importable, rustfilatura.utils registers it as the native language detector
  (utils::set_lang_detector; the native code calls it with the GIL, also from extract_many threads). LANGID_FLAG is
  now a runtime check: check_html_lang only in fast mode or without detector, language_filter as in trafilatura,
  the detected language in the metadata (the elif branch the constant had made unreachable), spider
  is_target_language. tools/langid_test.py (CI job with py3langid): 3,600 checks, 0 differences, 1,396 pages
  filtered by language.
- Windows: not built yet. libxml2 needs a Windows config and libiconv (lxml's Windows wheels link it statically);
  only workable through CI iterations.

### 2026-12-08 (cont.) log records
- `log.rs`: `pylog!(LEVEL, "module", "template %s", args...)` records into a thread-local capture opened by the Python
  proxy `_logging.native` with the lowest effective level of the package/dependency loggers; records are emitted
  after the call through `logging.getLogger("rustfilatura.<module>")` (or `htmldate.*`/`courlan.*`). Worker threads
  of `extract_many` carry the threshold and hand their records back.
- Ported: core, utils (parsing/decoding, length checks), language filter, xml (TEI validation in lxml's `_LogEntry`
  format via `trs_last_error` + `xmlerror_names.rs`, invalid TEI elements/attributes, links, publisher, sigle),
  downloads, feeds, sitemaps, spider, courlan.extract_links.
- Verified: `tools/logging_test.py corpus 1047 INFO` 11,517 calls 0 diffs; edge-case inputs 85/85;
  `tools/logging_net_test.py` 16/16. Not ported: DEBUG records.
- Windows: lxml 6.2.1 Windows wheels bundle libxml2 2.11.9 (Linux/macOS: 2.14.6), so lxml/trafilatura parse
  differently there (fuzz: 5,763/6,000 trees differ). CI job `reference-outputs` saves lxml's trees and
  trafilatura's API results on Linux (`parse_fuzz.py --save`, `pyapi_test.py --save`); the Windows job compares
  with them (`--expect`).

### 2026-12-09 trees handed to Python keep their document
- Windows CI found it: lxml 6.2.1's Windows wheels bundle libxml2 2.11.9, whose serializer depends on document
  properties (encoding, type). Trees passed to Python now match trafilatura's in `docinfo` and ancestry too:
  - native XML is parsed from UTF-8 bytes (an lxml str parse records UTF-16LE/UCS-4/Latin-1 as the encoding);
  - TreeOut carries the document kind (`trs_doc_kind`: XML / lxml.html.Element / parsed HTML / deepcopy of parsed
    HTML) and the node's place (root, detached, or position in its root's tree, which is then sent whole: e.g.
    readability's div stays inside the summary's html/body, as in trafilatura);
  - `_prepare_tree` builds its result in a copy of the input's document (as deepcopy);
  - `determine_returnstring` (xml/xmltei) leaves the body and comments inside the output tree, as trafilatura.
- `internals_test.py` compares docinfo of returned trees: 305,508 checks, 0 failures. Speed unchanged.
