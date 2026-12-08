"""Python side of examples/regextest.rs: `strings OUT` builds test strings, `run PATTERNS STRINGS [i]` hashes."""
import sys, json, random, re
if sys.argv[1] == "strings":
    rnd = random.Random(7)
    out = ["", " ", "\n\n", " ", "ß", "İstanbul", "ﬁle", "12", "2024-01-31", "31.12.2023", "Mon, 05 Feb 2024 10:00:00 +0100",
           "http://example.org/a/b?c=1#d", "<p>a</p>", "\t x \r\n y", "Ⅻ ٣ ½", "ǅ ǈ ǋ", "á", "𝔘𝔫𝔦𝔠𝔬𝔡𝔢"]
    files = open("tests/lists/corpus.txt").read().splitlines()
    for f in rnd.sample(files, 200):
        data = open(f, "rb").read().decode("utf-8", "replace")
        for _ in range(3):
            i = rnd.randrange(max(1, len(data)))
            out.append(data[i:i + rnd.randint(10, 400)])
    dates = [json.loads(l) for l in open(sys.argv[3])]
    for s in rnd.sample(dates, min(500, len(dates))):
        out.append(s); out.append(s.lower())
    for l in open(sys.argv[4]).read().splitlines()[:300]:
        out.append(l.split("\t", 1)[1])
    with open(sys.argv[2], "w") as f:
        for s in out:
            f.write(json.dumps(s, ensure_ascii=False) + "\n")
    sys.exit()
import regex
RX = 1 << 20
strings = [json.loads(l) for l in open(sys.argv[3], encoding="utf-8")]
detail = int(sys.argv[4]) if len(sys.argv) > 4 else None
def fnv(h, s):
    for b in s.encode("utf-8", "surrogatepass"):
        h = ((h ^ b) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    return h
for pi, line in enumerate(open(sys.argv[2], encoding="utf-8")):
    if detail is not None and detail != pi:
        continue
    flags, pat = line.rstrip("\n").split("\t", 1)
    flags = int(flags); pat = json.loads(pat)
    try:
        r = regex.compile(pat, flags & ~RX) if flags & RX else re.compile(pat, flags)
    except Exception:
        print(f"{pi}\tERR"); continue
    h = 0xcbf29ce484222325
    for si, s in enumerate(strings):
        out = []
        for m in r.finditer(s):
            parts = [f"{m.start()},{m.end()}"]
            for g in range(1, (r.groups or 0) + 1):
                a, b = m.span(g)
                parts.append("-" if a == -1 else f"{a}-{b}")
            out.append(",".join(parts) + ";")
        out = "".join(out)
        m = r.match(s)
        out += f"|M{m.start()},{m.end()}" if m else "|M"
        out += "|F1" if r.fullmatch(s) else "|F0"
        if detail is not None:
            print(f"{si}\t{out}")
        else:
            h = fnv(h, f"{si}:{out}\n")
    if detail is None:
        print(f"{pi}\t{h:016x}")
