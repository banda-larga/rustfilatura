"""Log records of the network functions (downloads, feeds, sitemaps, spider) compared with
trafilatura's, on a local test site.

usage: python tools/logging_net_test.py
"""

import http.server
import importlib
import logging
import sys
import threading
from configparser import ConfigParser

sys.path.insert(0, __file__.rsplit("/", 1)[0])
from logging_test import capture  # noqa: E402

import rustfilatura  # noqa: E402,F401
import trafilatura  # noqa: E402,F401

PAGE = "<html><head><title>T</title>{head}</head><body><article><p>{text}</p>{links}</article></body></html>"
TEXT = "Some article text with enough words to pass the extraction thresholds of the library. " * 6


def site(base: str) -> dict:
    return {
        "/": PAGE.format(head='<link rel="alternate" type="application/rss+xml" href="/feed.xml">', text=TEXT,
                         links='<a href="/a">a</a> <a href="/b">b</a> <a href="/refresh">r</a>'),
        "/a": PAGE.format(head="", text=TEXT, links='<a href="/b">b</a> <a href="/private/x">p</a>'),
        "/b": PAGE.format(head="", text=TEXT, links=""),
        "/small": "<html><body>x</body></html>",
        "/refresh": PAGE.format(head='<meta http-equiv="refresh" content="0; url=/b">', text="refresh", links=""),
        "/refresh-self": PAGE.format(head='<meta http-equiv="refresh" content="0; url=/refresh-self">', text="r", links=""),
        "/refresh-private": PAGE.format(head='<meta http-equiv="refresh" content="0; url=/private/y">', text="r", links=""),
        "/feed.xml": f'<?xml version="1.0"?><rss><channel><item><link>{base}/a</link></item>'
                     '<item><link>https://www.other-domain.org/x</link></item></channel></rss>',
        "/robots.txt": f"User-agent: *\nDisallow: /private\nSitemap: {base}/sitemap.xml\n",
        "/sitemap.xml": f'<?xml version="1.0"?><sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">'
                        f"<sitemap><loc>{base}/sitemap1.xml</loc></sitemap></sitemapindex>",
        "/sitemap1.xml": f'<?xml version="1.0"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">'
                         f"<url><loc>{base}/a</loc></url><url><loc>https://elsewhere.net/z</loc></url></urlset>",
        "/notasitemap.xml": "<html><body>not a sitemap</body></html>",
    }


def main() -> None:
    pages: dict = {}

    class H(http.server.BaseHTTPRequestHandler):
        def _send(self, head: bool) -> None:
            if self.path == "/redirect":
                self.send_response(301)
                self.send_header("Location", "/b")
                self.end_headers()
                return
            body = pages.get(self.path)
            if body is None:
                self.send_response(404)
                self.end_headers()
                return
            data = body.encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8" if not self.path.endswith((".xml", ".txt")) else "text/xml")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            if not head:
                self.wfile.write(data)

        def do_GET(self):  # noqa: N802
            self._send(False)

        def do_HEAD(self):  # noqa: N802
            self._send(True)

        def log_message(self, *args):
            pass

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{srv.server_address[1]}"
    pages.update(site(base))

    def config(pkg: str) -> ConfigParser:
        settings = importlib.import_module(pkg + ".settings")
        c = ConfigParser()
        c.read_dict({"DEFAULT": dict(settings.DEFAULT_CONFIG["DEFAULT"])})
        c["DEFAULT"]["SSRF_PROTECTION"] = "off"
        c["DEFAULT"]["SLEEP_TIME"] = "0"
        c["DEFAULT"]["MIN_FILE_SIZE"] = "100"
        return c

    calls = [
        ("downloads", "fetch_url", (base + "/",), {}),
        ("downloads", "fetch_url", (base + "/missing",), {}),
        ("downloads", "fetch_url", (base + "/small",), {}),
        ("downloads", "fetch_url", (base + "/redirect",), {}),
        ("feeds", "find_feed_urls", (base + "/",), {}),
        ("feeds", "find_feed_urls", ("not a url",), {}),
        ("feeds", "find_feed_urls", (base + "/missing/page",), {}),
        ("sitemaps", "sitemap_search", (base + "/",), {}),
        ("sitemaps", "sitemap_search", ("not a url",), {}),
        ("sitemaps", "sitemap_search", ("http://127.0.0.1:1/",), {}),
        ("sitemaps", "is_plausible_sitemap", (base + "/notasitemap.xml?x=1", "<html><body>x</body></html>"), {}),
        ("spider", "refresh_detection", (pages["/refresh"], base + "/refresh"), {}),
        ("spider", "refresh_detection", (pages["/refresh-self"], base + "/refresh-self"), {}),
        ("spider", "refresh_detection", (pages["/b"].replace("<title>", '<meta http-equiv="refresh" content="5"><title>'), base + "/b"), {}),
        ("spider", "probe_alternative_homepage", (base + "/redirect",), {}),
        ("spider", "focused_crawler", (base + "/",), {"max_seen_urls": 4}),
    ]
    diffs = 0
    for module, fn, args, kwargs in calls:
        out = []
        for pkg in ("trafilatura", "rustfilatura"):
            mod = importlib.import_module(f"{pkg}.{module}")
            kw = dict(kwargs)
            if fn in ("fetch_url", "find_feed_urls", "sitemap_search", "refresh_detection", "probe_alternative_homepage", "focused_crawler"):
                kw["config"] = config(pkg)
            if fn == "focused_crawler":
                importlib.import_module(f"{pkg}.spider").URL_STORE.reset()
            out.append(capture(logging.INFO, getattr(mod, fn), *args, **kw))
        if out[0] != out[1]:
            diffs += 1
            print(f"DIFF {module}.{fn}{args[:1]}\n   traf: {out[0]}\n   rust: {out[1]}")
        else:
            print(f"same {module}.{fn}{args[:1]}: {len(out[0])} records")
    srv.shutdown()
    print(f"{len(calls)} calls, {diffs} with different records")
    sys.exit(1 if diffs else 0)


if __name__ == "__main__":
    main()
