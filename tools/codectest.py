"""Python side of examples/codectest.rs. Also generates cases: python tools/codectest.py gen N > cases"""
import sys, random, codecs
if sys.argv[1] == "gen":
    from charset_normalizer.constant import IANA_SUPPORTED
    import encodings, pkgutil, os
    rnd = random.Random(int(sys.argv[3]) if len(sys.argv) > 3 else 7)
    names = sorted(set(IANA_SUPPORTED) | {"utf_8_sig", "utf-8", "latin1", "Windows-1252", "ISO-8859-2", "shift-jis", "EUC-JP", "GB2312", "x-mac-roman", "koi8-r", "bogus-enc"})
    samples = ["Grüße aus Köln – “quotes” €", "日本語のテキスト、カタカナ ﾃｽﾄ", "中文测试，简体字与繁體字", "한국어 테스트 문장입니다", "Ελληνικά κείμενο", "Русский текст", "עברית", "ไทย", "Tiếng Việt", "ascii only text\n", "~{test~}", "\x1b$B\x30\x21\x1b(B", "+AGEAYgBj-", "😀 emoji 𝄞"]
    out = []
    for _ in range(int(sys.argv[2])):
        enc = rnd.choice(names)
        kind = rnd.random()
        if kind < 0.45:
            s = rnd.choice(samples) * rnd.randint(1, 3)
            for e2 in (enc, "utf_8", "cp1252", "shift_jis", "gb18030", "euc_kr", "utf_16", "iso2022_jp_2"):
                try:
                    b = s.encode(e2); break
                except Exception:
                    continue
            b = bytearray(b)
            for _ in range(rnd.randint(0, 3)):
                if b and rnd.random() < 0.7:
                    i = rnd.randrange(len(b)); b[i] = rnd.randrange(256)
            if b and rnd.random() < 0.3:
                b = b[: rnd.randrange(len(b))]
            b = bytes(b)
        elif kind < 0.6:
            b = bytes(rnd.randrange(256) for _ in range(rnd.randint(0, 24)))
        elif kind < 0.8:
            pool = [0x1b, 0x24, 0x28, 0x29, 0x2e, 0x26, 0x40, 0x41, 0x42, 0x43, 0x44, 0x4a, 0x49, 0x4f, 0x50, 0x51, 0x4e, 0x0e, 0x0f, 0x0a, 0x21, 0x30, 0x7e, 0x7b, 0x7d, 0x2b, 0x2d, 0xa4, 0xd4, 0x81, 0x30, 0xfe]
            b = bytes(rnd.choice(pool) if rnd.random() < 0.8 else rnd.randrange(256) for _ in range(rnd.randint(1, 30)))
        else:
            b = bytes(rnd.randrange(0x20, 0x7f) if rnd.random() < 0.7 else rnd.randrange(0x80, 0x100) for _ in range(rnd.randint(1, 40)))
        out.append("%s\t%s\t%s" % (enc, rnd.choice(["strict", "ignore", "replace"]), b.hex()))
    print("\n".join(out))
    sys.exit()
def esc(s):
    r = []
    for c in s:
        cp = ord(c)
        if 0xD800 <= cp <= 0xDFFF: r.append("<SUR>")
        elif cp < 0x20 or cp == 0x7f or c in '\\"': r.append("\\x%02x" % cp)
        else: r.append(c)
    return "".join(r)
for line in sys.stdin:
    enc, errs, hx = line.rstrip("\n").split("\t")
    b = bytes.fromhex(hx)
    try:
        r = esc(b.decode(enc, errs))
    except UnicodeDecodeError as e:
        r = "ERR %d %d" % (e.start, e.end)
    except LookupError:
        r = "LOOKUP"
    print(r)
