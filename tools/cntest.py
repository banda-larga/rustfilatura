"""Python side of examples/cntest.rs; `gen LIST OUTDIR` creates transcoded test files."""
import sys, os, random
if sys.argv[1] == "gen":
    from lxml import html as lhtml
    paths = open(sys.argv[2]).read().splitlines()
    outdir = sys.argv[3]; os.makedirs(outdir, exist_ok=True)
    rnd = random.Random(int(os.environ.get("CN_SEED", "3")))
    encs = ["cp1252", "latin_1", "cp1250", "cp1251", "koi8_r", "iso8859_7", "cp1253", "iso8859_2", "cp1254", "cp1256",
            "cp1255", "iso8859_15", "mac_roman", "cp850", "cp437", "shift_jis", "euc_jp", "cp932", "gb18030", "gbk",
            "gb2312", "big5", "cp950", "euc_kr", "cp949", "johab", "utf_16", "utf_32", "utf_8_sig", "cp874", "tis_620",
            "iso2022_jp", "hz", "utf_7", "cp866", "mac_cyrillic", "iso8859_9", "big5hkscs", "euc_jis_2004"]
    n = 0
    for p in paths:
        try:
            text = open(p, encoding="utf-8").read()
        except Exception:
            continue
        for _ in range(3):
            enc = rnd.choice(encs)
            body = text
            if rnd.random() < 0.5:
                body = body[: rnd.randint(200, 20000)]
            if rnd.random() < 0.3:
                body = body.replace("charset=utf-8", "charset=" + enc).replace("charset=UTF-8", "charset=" + enc)
            b = body.encode(enc, errors="ignore" if rnd.random() < 0.5 else "replace")
            if enc == "utf_7" and rnd.random() < 0.7:
                b = b"+/v8" + b
            if rnd.random() < 0.1 and len(b) > 10:
                bb = bytearray(b)
                for _ in range(rnd.randint(1, 5)):
                    i = rnd.randrange(len(bb)); bb[i] = rnd.randrange(256)
                b = bytes(bb)
            fn = os.path.join(outdir, "%05d_%s.bin" % (n, enc)); n += 1
            open(fn, "wb").write(b)
    print(n, "files")
    sys.exit()
from charset_normalizer import from_bytes
from trafilatura.utils import detect_encoding
for line in sys.stdin:
    p = line.rstrip("\n")
    b = open(p, "rb").read()
    v = [r.encoding for r in from_bytes(b)]
    print("%s\t%s" % (",".join(v), ",".join(detect_encoding(b))))
