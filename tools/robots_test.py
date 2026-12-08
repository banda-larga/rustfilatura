import sys, json, random
from urllib.robotparser import RobotFileParser
if sys.argv[1] == "gen":
    rnd = random.Random(int(sys.argv[3]))
    agents = ["*", "Googlebot", "trafilatura", "bot/1.0", "BadBot", "*bot*"]
    paths = ["/", "/private", "/private/", "/a/b", "/%7Euser", "/~user", "/search?q=1", "/a*b", "", "/ä", "/page.html", "/admin"]
    keys = ["User-agent", "user-agent", "Disallow", "Allow", "Crawl-delay", "Request-rate", "Sitemap", "Host", "Noindex"]
    for _ in range(int(sys.argv[2])):
        lines = []
        for _ in range(rnd.randint(0, 14)):
            r = rnd.random()
            if r < 0.1: lines.append("")
            elif r < 0.15: lines.append("# comment")
            else:
                k = rnd.choice(keys)
                if k.lower() == "user-agent": val = rnd.choice(agents)
                elif k.lower() in ("disallow", "allow"): val = rnd.choice(paths)
                elif k.lower() == "crawl-delay": val = rnd.choice(["5", "10", " 3 ", "x", "1.5", "²"])
                elif k.lower() == "request-rate": val = rnd.choice(["1/5", "3/20", "a/b", "1/"])
                elif k.lower() == "sitemap": val = "https://example.org/sitemap%d.xml" % rnd.randint(1, 3)
                else: val = "example.org"
                lines.append("%s:%s%s%s" % (k, rnd.choice(["", " ", "  "]), val, rnd.choice(["", " # c"])))
        queries = [[rnd.choice(["*", "Googlebot", "trafilatura/2.0", "BadBot", "OtherBot"]), "https://example.org" + rnd.choice(paths)] for _ in range(6)]
        print(json.dumps({"robots": "\n".join(lines), "queries": queries}))
    sys.exit()
for line in sys.stdin:
    v = json.loads(line)
    rp = RobotFileParser("")
    try:
        rp.parse(v["robots"].splitlines()); ok = "true"
    except ValueError:
        ok = "false"
    parts = [ok]
    for ua, url in v["queries"]:
        rr = rp.request_rate(ua)
        parts.append("%s/%s/%s" % (str(rp.can_fetch(ua, url)).lower(), "None" if rp.crawl_delay(ua) is None else "Some(%d)" % rp.crawl_delay(ua), "None" if rr is None else "Some((%d, %d))" % (rr.requests, rr.seconds)))
    sm = rp.site_maps()
    parts.append("None" if sm is None else "Some([" + ", ".join('"%s"' % s for s in sm) + "])")
    print("|".join(parts))
