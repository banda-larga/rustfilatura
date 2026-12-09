"""Differential test of the module internals (helpers and constants) against trafilatura 2.4.0
and the courlan/htmldate functions it imports.

usage: python tools/internals_test.py pages.txt [limit]
Exits 1 on any difference.
"""

import importlib
import inspect
import re
import sys
import traceback
from copy import deepcopy

from lxml import etree, html
from lxml.etree import XPath

import trafilatura
import rustfilatura  # noqa: F401

import os

# trafilatura's test resources (feeds, sitemaps): next to the pages' tests/ directory or in ref/
_RESOURCES = next((d for d in ("ref/trafilatura/tests/resources", "/tmp/trafilatura/tests/resources") if os.path.isdir(d)),
                  "ref/trafilatura/tests/resources")

FAILURES: list[str] = []
CHECKS = 0


def docinfo(el):
    "Document properties of a tree, which lxml's serialization depends on (by libxml2 version)."
    if el.getparent() is not None:
        return None
    di = el.getroottree().docinfo
    return di.encoding, di.xml_version, di.doctype, di.standalone


def same(a, b):
    if isinstance(a, XPath) and isinstance(b, XPath):
        return a.path == b.path
    if isinstance(a, re.Pattern) and isinstance(b, re.Pattern):
        return (a.pattern, a.flags) == (b.pattern, b.flags)
    if isinstance(a, (list, tuple)) and isinstance(b, (list, tuple)):
        return type(a) is type(b) and len(a) == len(b) and all(same(x, y) for x, y in zip(a, b))
    if isinstance(a, etree._Element) and isinstance(b, etree._Element):
        return etree.tostring(a) == etree.tostring(b) and docinfo(a) == docinfo(b)
    if type(a).__name__ == type(b).__name__ == "Document":
        keys = getattr(type(a), "__slots__", None) or list(vars(a))
        return all(same(getattr(a, k, None), getattr(b, k, None)) for k in keys)
    if callable(a) and callable(b) and not isinstance(a, type):
        return getattr(a, "__qualname__", None) == getattr(b, "__qualname__", None)
    try:
        return type(a) is type(b) and a == b
    except Exception:
        return False


def check(label, a, b):
    global CHECKS
    CHECKS += 1
    if not same(a, b):
        detail = ""
        trees = [(x, y) for x, y in (zip(a, b) if isinstance(a, tuple) and isinstance(b, tuple) else [(a, b)])
                 if isinstance(x, etree._Element) and isinstance(y, etree._Element)]
        for x, y in trees:
            sx, sy = etree.tostring(x), etree.tostring(y)
            if sx != sy:
                i = next((i for i, (c, d) in enumerate(zip(sx, sy)) if c != d), min(len(sx), len(sy)))
                detail = f"\n   first difference at {i}:\n   trafilatura: {sx[max(0, i - 80):i + 120]!r}\n   rustfilatura: {sy[max(0, i - 80):i + 120]!r}"
                break
        for x, y in trees:
            if docinfo(x) != docinfo(y):
                detail += f"\n   docinfo: trafilatura={docinfo(x)} rustfilatura={docinfo(y)}"
                break
        FAILURES.append(f"{label}: trafilatura={a!r:.200} rustfilatura={b!r:.200}{detail}")


def call(f, *args, **kwargs):
    "result or the exception type (exceptions must match too)"
    try:
        return f(*args, **kwargs)
    except Exception as e:  # noqa: BLE001
        return ("EXC", type(e).__name__)


def constants(modname, names):
    t = importlib.import_module("trafilatura." + modname)
    r = importlib.import_module("rustfilatura." + modname)
    for n in names:
        if not hasattr(r, n):
            FAILURES.append(f"{modname}.{n}: missing")
            continue
        if n != "LOGGER":
            check(f"{modname}.{n}", getattr(t, n), getattr(r, n))


def own_names(modname):
    "names defined in trafilatura.<modname> (not imported), as the namespace audit found them"
    t = importlib.import_module("trafilatura." + modname)
    tn = "trafilatura." + modname
    tmods = [importlib.import_module("trafilatura." + m) for m in ("baseline", "core", "downloads", "feeds", "json_metadata",
             "settings", "utils", "xpaths", "htmlprocessing", "main_extractor", "xml", "external", "deduplication", "cli_utils")]
    out = []
    for n, o in vars(t).items():
        if n.startswith("__") or inspect.ismodule(o):
            continue
        if callable(o) and not isinstance(o, XPath):
            if getattr(o, "__module__", None) == tn:
                out.append(n)
        elif not any(m is not t and getattr(m, n, None) is o for m in tmods):
            out.append(n)
    return out


def namespace(modname):
    "every name of the trafilatura module exists in the rustfilatura module"
    t = importlib.import_module("trafilatura." + modname)
    r = importlib.import_module("rustfilatura." + modname)
    for n, o in vars(t).items():
        if n.startswith("__") or inspect.ismodule(o):
            continue
        if not hasattr(r, n):
            FAILURES.append(f"{modname}.{n}: missing from namespace")


def trees(path):
    data = open(path, "rb").read()
    a = trafilatura.utils.load_html(data)
    b = trafilatura.utils.load_html(data)
    return a, b


def test_tree_reader(pages):
    "the native reader of lxml trees gives exactly the Python walk's description"
    from rustfilatura import _rustfilatura as native
    from rustfilatura._convert import _flatten_fallback

    def py_walk(el, whole):
        flat, idx = _flatten_fallback(el, whole)
        return [tuple(list(e)[:3] + [list(e[3]) if e[3] is not None else None, e[4]]) for e in flat[1]], idx

    def rs_walk(el, whole):
        nodes, idx = native._debug_tree_input(("__lxml__", el, whole))
        return [(k, p, n, [tuple(a) for a in at] if at is not None else None, c) for k, p, n, at, c in nodes], idx

    for p in pages:
        ta, _ = trees(p)
        if ta is None:
            continue
        for el in [ta] + list(ta.iter())[::7]:
            if not isinstance(el.tag, str):
                continue
            for whole in (True, False):
                a, b = py_walk(el, whole), rs_walk(el, whole)
                a = ([(k, pa, n, [tuple(x) for x in at] if at is not None else None, c) for k, pa, n, at, c in a[0]], a[1])
                check(f"tree reader {p} {el.tag} whole={whole}", a, b)


def test_tree_copy(pages):
    "the direct native copy of lxml trees equals the copy built from the flattened description"
    from rustfilatura import _rustfilatura as native

    for p in pages:
        ta, _ = trees(p)
        if ta is None:
            continue
        for el in [ta] + list(ta.iter())[::5]:
            if isinstance(el.tag, str):
                for whole in (True, False):
                    check(f"tree copy {p} {el.tag} whole={whole}", True, native._debug_copy_check(el, whole))


def test_metadata(pages):
    tm = importlib.import_module("trafilatura.metadata")
    rm = importlib.import_module("rustfilatura.metadata")
    names = [n for n in own_names("metadata") if not callable(getattr(tm, n)) or isinstance(getattr(tm, n), XPath)]
    constants("metadata", [n for n in names if n != "LOGGER"])
    namespace("metadata")
    titles = []
    for p in pages:
        ta, tb = trees(p)
        if ta is None:
            continue
        for f in ("extract_opengraph", "extract_language", "examine_title_element", "extract_title", "extract_author",
                  "extract_license"):
            check(f"metadata.{f} {p}", call(getattr(tm, f), ta), call(getattr(rm, f), tb))
        for f in ("extract_url",):
            check(f"metadata.{f} {p}", call(tm.extract_url, ta), call(rm.extract_url, tb))
            check(f"metadata.{f}(default) {p}", call(tm.extract_url, ta, "https://d.org/x"), call(rm.extract_url, tb, "https://d.org/x"))
        for mt in ("category", "tag"):
            check(f"metadata.extract_catstags {mt} {p}", call(tm.extract_catstags, mt, ta), call(rm.extract_catstags, mt, tb))
        da, ba = tm.examine_meta(ta)
        db, bb = rm.examine_meta(tb)
        check(f"metadata.examine_meta {p}", (da, ba), (db, bb))
        check(f"metadata.extract_meta_json {p}", call(tm.extract_meta_json, ta, deepcopy(da), ba), call(rm.extract_meta_json, tb, deepcopy(da), ba))
        for exprs, lim in ((tm.TITLE_XPATHS, 200), (tm.AUTHOR_XPATHS, 120), (tm.CATEGORIES_XPATHS, 200)):
            rexprs = {id(tm.TITLE_XPATHS): rm.TITLE_XPATHS, id(tm.AUTHOR_XPATHS): rm.AUTHOR_XPATHS, id(tm.CATEGORIES_XPATHS): rm.CATEGORIES_XPATHS}[id(exprs)]
            check(f"metadata.extract_metainfo {p}", call(tm.extract_metainfo, ta, exprs, lim), call(rm.extract_metainfo, tb, rexprs, lim))
        title, *_ = tm.examine_title_element(ta)
        titles.append(title)
        sitename = da.sitename
        check(f"metadata.title_from_headline {p}", call(tm.title_from_headline, title, ta, sitename), call(rm.title_from_headline, title, tb, sitename))
        for ea, eb in list(zip(ta.iter("a"), tb.iter("a")))[:40]:
            for strict in (False, True):
                check(f"metadata.parse_license_element {p}", call(tm.parse_license_element, ea, strict), call(rm.parse_license_element, eb, strict))
    for t in titles + ["Article | Site", "a - b - c", "x :", "„Quoted“ – Site", "Hello, World", "Doe, Jane", "Jane Doe, John Roe"]:
        check(f"metadata.split_title {t!r}", call(tm.split_title, t), call(rm.split_title, t))
        check(f"metadata.normalize_tags {t!r}", call(tm.normalize_tags, t), call(rm.normalize_tags, t))
        check(f"metadata.invert_citation_name {t!r}", call(tm.invert_citation_name, t), call(rm.invert_citation_name, t))
        check(f"metadata.check_authors {t!r}", call(tm.check_authors, t, {"Site", "jane doe"}), call(rm.check_authors, t, {"Site", "jane doe"}))
        for site, host in ((None, None), ("Site", "www.site.com"), ("The Guardian", "theguardian.com"), ("", "blog.example.org")):
            check(f"metadata.strip_site_suffix {t!r}", call(tm.strip_site_suffix, t, site, host), call(rm.strip_site_suffix, t, site, host))
        for name, seg, extra in (("Site", "site", 4), ("Example News", "examplenews", 0), ("abcd", "abcdefgh", -1), ("", "x", 3)):
            check(f"metadata.names_site {name!r}", call(tm.names_site, name, seg, extra), call(rm.names_site, name, seg, extra))


def test_baseline(pages):
    tb_ = importlib.import_module("trafilatura.baseline")
    rb = importlib.import_module("rustfilatura.baseline")
    constants("baseline", [n for n in own_names("baseline") if not callable(getattr(tb_, n))])
    namespace("baseline")
    for p in pages:
        ta, tb = trees(p)
        if ta is None:
            continue
        check(f"baseline._collect_json_content {p}", call(tb_._collect_json_content, ta), call(rb._collect_json_content, tb))
        check(f"baseline._discourse_texts {p}", call(tb_._discourse_texts, ta), call(rb._discourse_texts, tb))
        bodies, teasers = tb_._collect_json_content(ta)
        for raw in bodies + teasers:
            check(f"baseline._render_text {p}", call(tb_._render_text, raw), call(rb._render_text, raw))
        texts = [tb_.block_text(e) for e in ta.iter("p")]
        for dedupe in (False, True):
            check(f"baseline._build_body {p}", call(tb_._build_body, texts, dedupe), call(rb._build_body, texts, dedupe))
            check(f"baseline._attempt {p}", call(tb_._attempt, texts, dedupe), call(rb._attempt, texts, dedupe))
        for ea, eb in list(zip(ta.iter("p", "div", "h1", "li", "table"), tb.iter("p", "div", "h1", "li", "table")))[:60]:
            check(f"baseline.block_text {p}", call(tb_.block_text, ea), call(rb.block_text, eb))
        # in-place functions: same result and same tree afterwards
        ca, cb = deepcopy(ta), deepcopy(tb)
        check(f"baseline.basic_cleaning {p}", call(tb_.basic_cleaning, ca), call(rb.basic_cleaning, cb))
        ba, bb = ca.find(".//body"), cb.find(".//body")
        if ba is not None:
            check(f"baseline._spaced_text {p}", call(tb_._spaced_text, ba), call(rb._spaced_text, bb))
            check(f"baseline._spaced_text tree {p}", ca, cb)
        import json
        for elem in ta.iterfind('.//script[@type="application/ld+json"]'):
            try:
                node = json.loads(elem.text or "", strict=False)
            except Exception:
                continue
            la, lb = ([], []), ([], [])
            tb_._walk_json(node, *la)
            rb._walk_json(node, *lb)
            check(f"baseline._walk_json {p}", la, lb)


def test_feeds(pages):
    import glob

    tf = importlib.import_module("trafilatura.feeds")
    rf = importlib.import_module("rustfilatura.feeds")
    constants("feeds", [n for n in own_names("feeds") if not callable(getattr(tf, n)) or isinstance(getattr(tf, n), re.Pattern)])
    namespace("feeds")
    feeds = []
    for f in glob.glob(_RESOURCES + "/*"):
        if f.endswith((".xml", ".rss", ".atom", ".json", ".rdf")) or "feed" in f:
            feeds.append(open(f, "rb").read().decode("utf-8", "replace"))
    feeds += [
        '<?xml version="1.0"?><rss><channel><item><link>https://www.example.org/a</link></item><item><link><![CDATA[/b?x=1&amp;y=2]]></link></item></channel></rss>',
        '<feed xmlns="http://www.w3.org/2005/Atom"><link rel="self" href="https://ex.org/feed"/><entry><link href="https://ex.org/p1"/><link rel="replies" href="https://ex.org/c"/></entry></feed>',
        '{"version": "https://jsonfeed.org/version/1.1", "items": [{"url": "https://ex.org/1"}, {"id": "https://ex.org/2"}, 3]}',
        '<!-- c --><!DOCTYPE x><rdf:RDF><item><link>https://ex.org/r</link></item></rdf:RDF>', "", "   <rss", "{bad json",
    ]
    for p in pages[:300]:
        data = open(p, "rb").read().decode("utf-8", "replace")
        feeds.append(data[:20000])
    params = [("https://www.example.org", "example.org", "https://www.example.org/feed", False, None),
              ("https://ex.org", "ex.org", "https://ex.org/feed", True, "en")]
    for fs in feeds:
        check("feeds.is_potential_feed", call(tf.is_potential_feed, fs), call(rf.is_potential_feed, fs))
        check("feeds.has_rss_root", call(tf.has_rss_root, fs), call(rf.has_rss_root, fs))
        for pa in params:
            ta, ra = tf.FeedParameters(*pa), rf.FeedParameters(*pa)
            links = call(tf.find_links, fs, ta)
            check("feeds.find_links", links, call(rf.find_links, fs, ra))
            check("feeds.extract_links", call(tf.extract_links, fs, ta), call(rf.extract_links, fs, ra))
            if isinstance(links, list):
                check("feeds.handle_link_list", call(tf.handle_link_list, links, ta), call(rf.handle_link_list, links, ra))
    ta, ra = tf.FeedParameters(*params[0]), rf.FeedParameters(*params[0])
    check("feeds.probe_gnews(no lang)", call(tf.probe_gnews, ta, None), call(rf.probe_gnews, ra, None))


def test_spider(pages):
    from urllib.robotparser import RobotFileParser

    ts = importlib.import_module("trafilatura.spider")
    rs = importlib.import_module("rustfilatura.spider")
    constants("spider", [n for n in own_names("spider") if isinstance(getattr(ts, n), re.Pattern)])
    namespace("spider")
    robots = RobotFileParser()
    robots.parse(["User-agent: *", "Disallow: /private", "Allow: /private/ok", "Crawl-delay: 0"])
    urls = ["https://www.example.org/", "https://www.example.org/private/x", "https://www.example.org/private/ok/y",
            "http://example.org/private/x", "https://other.org/private/x", "https://www.example.org/tag/news", "https://www.example.org/page/2"]
    for ref in ("https://www.example.org/", "https://example.org/a"):
        for u in urls:
            for rules in (None, robots):
                check(f"spider.is_disallowed_by_robots {u}", call(ts.is_disallowed_by_robots, rules, ref, u), call(rs.is_disallowed_by_robots, rules, ref, u))
    for todo in ([], urls, urls[:2], ["https://x.org/category/a"]):
        check("spider.is_still_navigation", call(ts.is_still_navigation, todo), call(rs.is_still_navigation, todo))
    home = "https://www.example.org/start"
    refresh = ["<html><body>no redirect</body></html>",
               '<html><head><meta http-equiv="refresh" content="0; url=javascript:alert(1)"></head></html>',
               '<html><head><meta http-equiv="Refresh" content="5;URL=\'/start/\'"></head></html>',
               '<html><head><noscript><meta http-equiv="refresh" content="0;url=/x"></noscript></head><body>refresh</body></html>',
               '<html><head><meta http-equiv="refresh" content="0; url=/private/page"></head></html>',
               '<html><head><meta http-equiv="refresh" content="garbage"></head></html>']
    for h in refresh:
        check("spider.refresh_detection", call(ts.refresh_detection, h, home, rules=robots), call(rs.refresh_detection, h, home, rules=robots))
    # process_links: same links stored by both crawlers
    for p in pages[:120]:
        data = open(p, "rb").read().decode("utf-8", "replace")
        for start, prune in (("https://www.example.org/", None), ("https://www.example.org/news/", ".//footer")):
            ts.URL_STORE.reset()
            rs.URL_STORE.reset()
            tp = ts.CrawlParameters(start, rules=robots, prune_xpath=prune)
            rp = rs.CrawlParameters(start, rules=robots, prune_xpath=prune)
            ra, rb = call(ts.process_links, data, tp, "https://www.example.org/news/a"), call(rs.process_links, data, rp, "https://www.example.org/news/a")
            check(f"spider.process_links {p}", ra, rb)
            check(f"spider.process_links store {p}", sorted(ts.URL_STORE.find_known_urls("https://www.example.org")),
                  sorted(rs.URL_STORE.find_known_urls("https://www.example.org")))
            check(f"spider.process_links todo {p}", ts.URL_STORE.find_unvisited_urls("https://www.example.org"),
                  rs.URL_STORE.find_unvisited_urls("https://www.example.org"))


def test_sitemaps(pages):
    import glob
    import gzip

    from lxml import etree as et

    tsm = importlib.import_module("trafilatura.sitemaps")
    rsm = importlib.import_module("rustfilatura.sitemaps")
    constants("sitemaps", [n for n in own_names("sitemaps") if not callable(getattr(tsm, n)) or isinstance(getattr(tsm, n), re.Pattern)])
    namespace("sitemaps")
    docs = []
    for f in glob.glob(_RESOURCES + "/sitemap*"):
        raw = open(f, "rb").read()
        docs.append(gzip.decompress(raw).decode("utf-8", "replace") if f.endswith(".gz") else raw.decode("utf-8", "replace"))
    docs += [
        "https://www.example.org/a\nhttps://www.example.org/b.xml\n'https://www.example.org/c'",
        '<?xml version="1.0"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">'
        '<url><loc>https://www.example.org/en/page</loc><xhtml:link rel="alternate" hreflang="de" href="https://www.example.org/de/seite"/>'
        '<xhtml:link rel="alternate" hreflang="de_AT" href="https://www.example.org/at/seite"/><xhtml:link hreflang="x-default" href="https://www.example.org/"/></url>'
        '<sitemap><loc>https://www.example.org/sub.xml</loc></sitemap><url><loc>https://other.org/x</loc></url></urlset>',
        "<html><body>not a sitemap</body></html>",
    ]
    for content in docs:
        m = re.search(r"https?://[^\s<\"']+", content)
        url = m.group(0) if m else "https://www.example.org/sitemap.xml"
        domain, base = tsm.get_hostinfo(url)
        for lang in (None, "de", "en"):
            for external in (False, True):
                objs = []
                for mod in (tsm, rsm):
                    o = mod.SitemapObject(base, domain or "", [], lang, external)
                    o.current_url = "https://www.example.org/sitemap.xml"
                    o.content = content.lstrip(mod.LEADING_SPACE)
                    objs.append(o)
                ta, ra = objs
                check("sitemaps.process", call(ta.process), call(ra.process))
                check("sitemaps.process state", (ta.urls, ta.sitemap_urls, ta.content, ta.seen), (ra.urls, ra.sitemap_urls, ra.content, ra.seen))
                for link in ["https://www.example.org/x", "/rel/path", "https://www.example.org/sitemap.xml", "https://blog.wordpress.com/a", ""]:
                    for is_sm in (None, True, False):
                        check(f"sitemaps.handle_link {link}", call(ta.handle_link, link, is_sitemap=is_sm), call(ra.handle_link, link, is_sitemap=is_sm))
                check("sitemaps.handle_link state", (ta.urls, ta.sitemap_urls), (ra.urls, ra.sitemap_urls))
                ta.urls.clear(); ra.urls.clear(); ta.sitemap_urls.clear(); ra.sitemap_urls.clear()
                check("sitemaps.extract_sitemap_links", call(ta.extract_sitemap_links), call(ra.extract_sitemap_links))
                check("sitemaps.extract_sitemap_links state", (ta.urls, ta.sitemap_urls), (ra.urls, ra.sitemap_urls))
                try:
                    tree = et.fromstring(content.encode(), et.XMLParser(recover=True))
                except Exception:
                    tree = None
                if tree is not None:
                    for entry in tree.iter("{*}url"):
                        loc = (entry.findtext("{*}loc") or "").strip()
                        check("sitemaps.lang_candidates", call(ta.lang_candidates, entry, loc), call(ra.lang_candidates, entry, loc))
        for u in ("https://www.example.org/sitemap.xml", "https://www.example.org/feed", "https://www.example.org/sitemap.txt"):
            check("sitemaps.is_plausible_sitemap", call(tsm.is_plausible_sitemap, u, content), call(rsm.is_plausible_sitemap, u, content))
            check("sitemaps.parse_sitemap", call(tsm.parse_sitemap, content, u), call(rsm.parse_sitemap, content, u))


def test_core(pages):
    tc = importlib.import_module("trafilatura.core")
    rc = importlib.import_module("rustfilatura.core")
    tsettings = importlib.import_module("trafilatura.settings")
    rsettings = importlib.import_module("rustfilatura.settings")
    constants("core", [n for n in own_names("core") if not callable(getattr(tc, n)) or isinstance(getattr(tc, n), re.Pattern)])
    namespace("core")
    for v in ["Title", "true", "Yes", "a: b", "x #y", "ends:", " pad", "1984", "Ünïcode", "tab\there", "", "~", "Normal title here"]:
        check(f"core._yaml_scalar {v!r}", call(tc._yaml_scalar, v), call(rc._yaml_scalar, v))
    configs = [dict(), dict(fast=True), dict(precision=True), dict(recall=True, comments=False), dict(comments=False, tables=False),
               dict(formatting=True, links=True, images=True)]
    for p in pages:
        data = open(p, "rb").read()
        ta, tb = trees(p)
        if ta is None:
            continue
        check(f"core._forum_thread_page {p}", call(tc._forum_thread_page, ta), call(rc._forum_thread_page, tb))
        for cfg in configs:
            to, ro = tsettings.Extractor(**cfg), rsettings.Extractor(**cfg)
            url = "https://www.example.org/article"
            pa, pb = call(tc._prepare_tree, ta, to, url), call(rc._prepare_tree, tb, ro, url)
            check(f"core._prepare_tree {cfg} {p}", pa, pb)
            check(f"core._prepare_tree input {cfg} {p}", ta, tb)
            # _extract_and_compare on fresh copies (it modifies both trees)
            ca, cb = tc._prepare_tree(ta, to, url), rc._prepare_tree(tb, ro, url)
            xa, xb = deepcopy(ta), deepcopy(tb)
            check(f"core._extract_and_compare {cfg} {p}", call(tc._extract_and_compare, ca, xa, to), call(rc._extract_and_compare, cb, xb, ro))
            check(f"core._extract_and_compare trees {cfg} {p}", (ca, xa), (cb, xb))
            ea, eb = deepcopy(ta), deepcopy(tb)
            check(f"core._recall_retry {cfg} {p}", call(tc._recall_retry, ea, to, url), call(rc._recall_retry, eb, ro, url))
            check(f"core._recall_retry tree {cfg} {p}", ea, eb)
            sa, sb = deepcopy(ta), deepcopy(tb)
            check(f"core.trafilatura_sequence {cfg} {p}", call(tc.trafilatura_sequence, sa, to, url), call(rc.trafilatura_sequence, sb, ro, url))
            check(f"core.trafilatura_sequence tree {cfg} {p}", sa, sb)
        for fmt in ("txt", "markdown", "xml", "xmltei", "json", "csv", "html"):
            for meta in (False, True):
                da = tc.bare_extraction(data, output_format=fmt, with_metadata=meta, include_comments=True)
                db = tc.bare_extraction(data, output_format=fmt, with_metadata=meta, include_comments=True)
                if da is None:
                    continue
                oa = tsettings.Extractor(output_format=fmt, with_metadata=meta, comments=True)
                ob = rsettings.Extractor(output_format=fmt, with_metadata=meta, comments=True)
                check(f"core.determine_returnstring {fmt} {meta} {p}", call(tc.determine_returnstring, da, oa), call(rc.determine_returnstring, db, ob))
                check(f"core.determine_returnstring body {fmt} {p}", (da.body, da.commentsbody), (db.body, db.commentsbody))


def test_downloads(pages):
    import http.server
    import os
    import tempfile
    import threading
    from configparser import ConfigParser

    td = importlib.import_module("trafilatura.downloads")
    rd = importlib.import_module("rustfilatura.downloads")
    tsettings = importlib.import_module("trafilatura.settings")
    rsettings = importlib.import_module("rustfilatura.settings")
    constants("downloads", ["CURL_PROXY_VARS", "CURL_SSL_ERRORS", "HTTP_POOL", "NO_CERT_POOL"])
    ips = ["1.2.3.4", "8.8.8.8", "10.0.0.1", "127.0.0.1", "::1", "::ffff:10.0.0.1", "::ffff:8.8.8.8", "fe80::1%eth0", "2001:db8::1",
           "2606:4700:4700::1111", "100.64.0.1", "192.0.0.9", "0.0.0.0", "255.255.255.255", "1.2.3", "01.2.3.4", "1.2.3.256", "abc", "",
           "::", "64:ff9b::1.2.3.4", "fc00::1", "1.2.3.4%x", "[::1]", "169.254.1.1", "2002::1", "fe80::1%"]
    for ip in ips:
        a, b = call(td._normalize_ip, ip), call(rd._normalize_ip, ip)
        check(f"downloads._normalize_ip {ip!r}", a if isinstance(a, tuple) else (type(a).__name__, str(a)), b if isinstance(b, tuple) else (type(b).__name__, str(b)))
        def vet(mod, ip=ip):
            try:
                return mod._vet_peer(ip)
            except Exception as e:  # noqa: BLE001
                return (type(e).__name__, str(e))
        check(f"downloads._vet_peer {ip!r}", vet(td), vet(rd))
    cookiefile = os.path.join(tempfile.mkdtemp(), "cookies.txt")
    with open(cookiefile, "w") as f:
        f.write("# Netscape HTTP Cookie File\n.example.org\tTRUE\t/\tFALSE\t0\tsid\tabc\nwww.other.org\tFALSE\t/\tFALSE\t0\tx\ty\n")
    variants = [{}, {"USER_AGENTS": "my-agent/1.0"}, {"COOKIE": "a=b"}, {"COOKIE_FILE": cookiefile}, {"SSRF_PROTECTION": "off"},
                {"COOKIE_FILE": cookiefile, "COOKIE": "ignored=1"}]
    for v in variants:
        cfgs = []
        for settings in (tsettings, rsettings):
            c = ConfigParser()
            c.read_dict({"DEFAULT": dict(settings.DEFAULT_CONFIG["DEFAULT"])})
            for k, val in v.items():
                c["DEFAULT"][k] = val
            cfgs.append(c)
        for url in (None, "https://www.example.org/page", "https://www.other.org/", "notaurl"):
            check(f"downloads._determine_headers {v} {url}", call(td._determine_headers, cfgs[0], url), call(rd._determine_headers, cfgs[1], url))
        check(f"downloads._ssrf_active {v}", call(td._ssrf_active, cfgs[0]), call(rd._ssrf_active, cfgs[1]))
    for raw in (b"", b"HTTP/1.1 200 OK\r\nA: 1\r\nB:2\r\n", b"HTTP/1.1 301\r\nLocation: /x\r\nA: old\r\n\r\nHTTP/2 200\r\na: new\r\nA: 2\r\nNoColon\r\n",
                b"X: \xe9t\xe9\r\nY : z : w\r\n\x0bZ: 1\r\n"):
        check(f"downloads._parse_curl_headers {raw!r}", call(td._parse_curl_headers, raw), call(rd._parse_curl_headers, raw))
    for status, data, html in ((200, b"x" * 50, None), (404, b"x" * 50, None), (200, b"", "y" * 5000), (200, b"z" * 30_000_000, None)):
        ra_, rb_ = td.Response(data, status, "https://e.org"), rd.Response(data, status, "https://e.org")
        ra_.html, rb_.html = html, html
        check(f"downloads._is_suitable_response {status}", call(td._is_suitable_response, "https://e.org", ra_, tsettings.Extractor()),
              call(rd._is_suitable_response, "https://e.org", rb_, rsettings.Extractor()))

    class H(http.server.BaseHTTPRequestHandler):
        def do_GET(self):  # noqa: N802
            if self.path == "/redirect":
                self.send_response(301)
                self.send_header("Location", "/page")
                self.end_headers()
                return
            body = b"<html><body><p>hello</p></body></html>" if self.path != "/missing" else b"nope"
            self.send_response(200 if self.path != "/missing" else 404)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("X-Test", "1")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_HEAD(self):  # noqa: N802
            self.send_response(200 if self.path != "/missing" else 404)
            self.end_headers()

        def log_message(self, *args):
            pass

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{srv.server_address[1]}"
    cfgs = []
    for settings in (tsettings, rsettings):
        c = ConfigParser()
        c.read_dict({"DEFAULT": dict(settings.DEFAULT_CONFIG["DEFAULT"])})
        c["DEFAULT"]["SSRF_PROTECTION"] = "off"
        cfgs.append(c)

    def resp(r):
        if not hasattr(r, "status"):
            return r
        headers = {k: v for k, v in (r.headers or {}).items() if k not in ("date", "server")}
        return (r.data, r.status, r.url, headers)

    for path in ("/page", "/redirect", "/missing"):
        check(f"downloads._send_urllib_request {path}", resp(call(td._send_urllib_request, base + path, False, cfgs[0])),
              resp(call(rd._send_urllib_request, base + path, False, cfgs[1])))
        check(f"downloads._urllib3_is_live_page {path}", call(td._urllib3_is_live_page, base + path, cfgs[0]),
              call(rd._urllib3_is_live_page, base + path, cfgs[1]))
    blocked = (call(td._send_urllib_request, base + "/page", False, tsettings.DEFAULT_CONFIG),
               call(rd._send_urllib_request, base + "/page", False, rsettings.DEFAULT_CONFIG))
    check("downloads._send_urllib_request ssrf", resp(blocked[0]), resp(blocked[1]))
    srv.shutdown()


def test_courlan_htmldate(pages):
    import courlan
    import htmldate

    from rustfilatura import _courlan, _htmldate

    urls = set()
    for p in pages:
        data = open(p, "rb").read().decode("utf-8", "replace")
        urls.update(m.group(1) for m in re.finditer(r'href="([^"]{1,300})"', data))
    urls = sorted(urls)[:4000] + ["", "http://", "https://www.Example.org:80/a/../b/?utm_source=x&b=1#frag", "//cdn.x.org/a",
                                  "https://xn--bcher-kva.example/path", "http://192.168.0.1/admin", "mailto:a@b.c", "ftp://x.org/f"]
    for u in urls:
        for f in ("is_valid_url", "validate_url", "clean_url", "get_hostinfo", "is_navigation_page", "is_not_crawlable"):
            check(f"courlan.{f} {u!r}", call(getattr(courlan, f), u), call(getattr(_courlan, f), u))
        check(f"courlan.extract_domain {u!r}", call(courlan.extract_domain, u), call(_courlan.extract_domain, u))
        check(f"courlan.get_base_url {u!r}", call(courlan.get_base_url, u), call(_courlan.get_base_url, u))
        for strict in (False, True):
            check(f"courlan.check_url {u!r}", call(courlan.check_url, u, strict), call(_courlan.check_url, u, strict))
            check(f"courlan.normalize_url {u!r}", call(courlan.normalize_url, u, strict), call(_courlan.normalize_url, u, strict))
            check(f"courlan.lang_filter {u!r}", call(courlan.lang_filter, u, "de", strict), call(_courlan.lang_filter, u, "de", strict))
        ok, parsed = courlan.validate_url(u)
        if parsed is not None:
            check(f"courlan.normalize_url(split) {u!r}", call(courlan.normalize_url, parsed), call(_courlan.normalize_url, parsed))
            check(f"courlan.get_base_url(split) {u!r}", call(courlan.get_base_url, parsed), call(_courlan.get_base_url, parsed))
    check("courlan.filter_urls", call(courlan.filter_urls, urls, "news"), call(_courlan.filter_urls, urls, "news"))
    for p in pages[:200]:
        data = open(p, "rb").read().decode("utf-8", "replace")
        for ext in (False, True):
            check(f"courlan.extract_links {p}", call(courlan.extract_links, data, "https://www.example.org/page", ext),
                  call(_courlan.extract_links, data, "https://www.example.org/page", ext))
        check(f"htmldate.find_date {p}", call(htmldate.find_date, data), call(_htmldate.find_date, data))
        check(f"htmldate.find_date(orig) {p}", call(htmldate.find_date, data, original_date=True, extensive_search=False),
              call(_htmldate.find_date, data, original_date=True, extensive_search=False))


def main():
    global _RESOURCES
    pages = open(sys.argv[1], encoding="utf-8").read().splitlines()
    # trafilatura's tests/resources next to the pages (tests/cache/*.html, tests/eval/*.html)
    if pages:
        candidate = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(pages[0]))), "resources")
        if os.path.isdir(candidate):
            _RESOURCES = candidate
    limit = int(sys.argv[2]) if len(sys.argv) > 2 else None
    pages = pages[:limit]
    tests = [t for name, t in globals().items() if name.startswith("test_")]
    only = sys.argv[3].split(",") if len(sys.argv) > 3 else None
    for t in tests:
        if only and t.__name__[5:] not in only:
            continue
        try:
            t(pages)
        except Exception:
            FAILURES.append(f"{t.__name__} crashed:\n{traceback.format_exc()}")
    for f in FAILURES[: int(os.environ.get("SHOW_FAILURES", 40))]:
        print("FAIL", f)
    print(f"{CHECKS} checks, {len(FAILURES)} failures")
    sys.exit(1 if FAILURES else 0)


if __name__ == "__main__":
    main()
