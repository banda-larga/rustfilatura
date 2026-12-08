"""Python side of examples/urlstore_test.rs; `gen N SEED` prints random op scripts."""
import sys, random, logging
logging.disable(logging.CRITICAL)
if sys.argv[1] == "gen":
    rnd = random.Random(int(sys.argv[3]))
    hosts = ["example.org", "www.example.org", "EXAMPLE.org", "test.com", "sub.test.com", "bücher.de", "xn--bcher-kva.de", "example.org:443", "example.org:8080", "user@example.org", "[::1]", "127.0.0.1"]
    schemes = ["http://", "https://", "HTTPS://", "", "ftp://"]
    paths = ["", "/", "/a", "/a/", "/a/b", "/a?x=1", "/a?utm_source=x&b=2", "/a#frag", "//a//b", "/../a", "/%7Euser", "/page.html", "/tag/x", "/category/y", "/page/2", "/feed", "/a b", "/ä"]
    def url():
        return rnd.choice(schemes) + rnd.choice(hosts) + rnd.choice(paths)
    ops = []
    for _ in range(int(sys.argv[2])):
        if rnd.random() < 0.03:
            ops.append("new\t%s\t%s\t%s" % (rnd.choice(["", "en", "de"]), rnd.choice("01"), rnd.choice("01")))
        k = rnd.random()
        if k < 0.4:
            ops.append("add\t%s\t%s\t%s" % (rnd.choice("001"), rnd.choice("0001"), " ".join(url() for _ in range(rnd.randint(1, 6)))))
        else:
            op = rnd.choice(["get_url", "dl", "sched", "known", "visited", "unvisited", "known_urls", "discard", "dump", "counts", "total", "domains", "udomains", "exhausted", "kdomain", "funknown", "funvisited", "done", "lines"])
            if op == "get_url": ops.append("get_url\t%s\t%s" % (rnd.choice([url(), rnd.choice(schemes[:3]) + rnd.choice(hosts)]), rnd.choice("011")))
            elif op in ("dl", "sched"): ops.append("%s\t%d" % (op, rnd.randint(1, 5)))
            elif op in ("known", "visited", "exhausted", "kdomain", "unvisited", "known_urls"): ops.append("%s\t%s" % (op, url()))
            elif op in ("discard", "funknown", "funvisited"): ops.append("%s\t%s" % (op, " ".join(url() for _ in range(rnd.randint(1, 3)))))
            else: ops.append(op)
    print("\n".join(ops))
    sys.exit()
from courlan import UrlStore
store = UrlStore()
for line in sys.stdin:
    f = line.rstrip("\n").split("\t")
    lst = lambda i: [x for x in f[i].split(" ") if x] if len(f) > i else []
    op = f[0]
    def fmt(v):
        if isinstance(v, list): return "[" + ", ".join(('"%s"' % x.replace("\t", "\\t")) if isinstance(x, str) else str(x) for x in v) + "]"
        if isinstance(v, bool): return "true" if v else "false"
        if v is None: return "None"
        if isinstance(v, str): return 'Some("%s")' % v
        return str(v)
    if op == "new": store = UrlStore(language=f[1] or None, strict=f[2] == "1", trailing_slash=f[3] == "1"); r = "ok"
    elif op == "add":
        if f[2] == "1": store.add_urls(appendleft=lst(3), visited=f[1] == "1")
        else: store.add_urls(urls=lst(3), visited=f[1] == "1")
        r = "ok"
    elif op == "get_url": r = fmt(store.get_url(f[1], as_visited=f[2] == "1"))
    elif op == "dl": r = fmt(store.get_download_urls(time_limit=-1, max_urls=int(f[1])))
    elif op == "sched": r = fmt([u for _, u in store.establish_download_schedule(max_urls=int(f[1]), time_limit=0)])
    elif op == "known": r = fmt(store.is_known(f[1]))
    elif op == "visited": r = fmt(store.has_been_visited(f[1]))
    elif op == "unvisited": r = fmt(store.find_unvisited_urls(f[1]))
    elif op == "known_urls": r = fmt(store.find_known_urls(f[1]))
    elif op == "discard": store.discard(lst(1)); r = "ok"
    elif op == "dump": r = fmt(store.dump_urls())
    elif op == "counts": r = fmt(store.get_all_counts())
    elif op == "total": r = str(store.total_url_number())
    elif op == "domains": r = fmt(store.get_known_domains())
    elif op == "udomains": r = fmt(store.get_unvisited_domains())
    elif op == "exhausted": r = fmt(store.is_exhausted_domain(f[1]))
    elif op == "kdomain": r = fmt(store.is_known_domain(f[1]))
    elif op == "funknown": r = fmt(store.filter_unknown_urls(lst(1)))
    elif op == "funvisited": r = fmt(store.filter_unvisited_urls(lst(1)))
    elif op == "done": r = fmt(store.done)
    elif op == "lines":
        r = fmt(["%s%s\t%s" % (d, u.path(), u.visited) for d in store.urldict for u in store._load_urls(d)])
    print(r)
