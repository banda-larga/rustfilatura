"""Generate date-like test strings for differential testing (JSON string per line).

usage: python tools/gen_datestrings.py corpus|synthetic LIST_OR_SEED OUT
"""
import json
import random
import sys

kind, arg, out = sys.argv[1], sys.argv[2], sys.argv[3]
strings = []

if kind == "corpus":
    from lxml import html as lhtml

    seen = set()
    for path in open(arg).read().splitlines():
        try:
            data = open(path, "rb").read()
            tree = lhtml.fromstring(data)
        except Exception:
            continue
        cands = []
        for t in tree.itertext():
            cands.append(t)
        for el in tree.iter():
            if not isinstance(el.tag, str):
                continue
            for a in ("content", "datetime", "title", "data-utime"):
                v = el.get(a)
                if v:
                    cands.append(v)
        for c in cands:
            c = c.strip()
            if 4 <= len(c) <= 80 and any(ch.isdigit() for ch in c) and c not in seen:
                seen.add(c)
                strings.append(c)
else:
    import importlib
    from dateparser.data.languages_info import language_order

    rnd = random.Random(int(arg))
    months = ["january", "february", "march", "april", "may", "june", "july", "august",
              "september", "october", "november", "december"]
    days = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"]
    tzs = ["UTC", "GMT", "CET", "CEST", "EST", "PST", "IST", "JST", "+0100", "-05:00", "UTC+2", "GMT-3", "Z", "MSK"]
    infos = {l: importlib.import_module("dateparser.data.date_translation_data." + l).info for l in language_order}
    templates = [
        "{d} {M} {Y}", "{M} {d}, {Y}", "{W}, {d} {M} {Y}", "{d}. {M} {Y}", "{d} de {M} de {Y}",
        "{W} {d} {M} {Y} {H}:{m}", "{M} {d} {Y} {H}:{m} {ap}", "{d}/{mo}/{Y}", "{mo}/{d}/{Y}",
        "{Y}-{mo}-{d}", "{d}.{mo}.{Y} {H}:{m}", "{d} {M} {y}", "{M} {Y}", "{d} {M}", "{Y}年{mo}月{d}日",
        "{d} {M} {Y} {H}:{m} {tz}", "{Y}-{mo}-{d}T{H}:{m}:{s}{tz}", "{d}th {M} {Y}", "{M} {d}st, {Y}",
        "{d}-{M}-{Y}", "{W}, {M} {d}, {Y} at {H}:{m}", "{d} {M} {Y}, {H}.{m}", "{Y}/{mo}/{d} {H}:{m}:{s}",
        "Q{q} {Y}", "{Y} Q{q}", "{d} {M} MMXX", "© MMXIX {d} {M}", "{H}:{m} {d}.{mo}.{y}",
        "{d} {M} {Y} {H}h{m}", "{d}{M}{Y}", "{mo}.{d}.{Y}", "{d} {M}, {Y} {early}",
        "{d} {M} {Y} in the {part}", "{d} {M} {Y} {H} {part}", "{W} {H}:{m}", "{M} {d} - {d2}, {Y}",
    ]
    for _ in range(int(sys.argv[4]) if len(sys.argv) > 4 else 20000):
        lang = rnd.choice(language_order[:60] if rnd.random() < 0.8 else language_order)
        info = infos[lang]
        mi = rnd.randrange(12)
        mnames = info.get(months[mi], [months[mi]]) or [months[mi]]
        wnames = info.get(days[rnd.randrange(7)], ["mon"]) or ["mon"]
        tpl = rnd.choice(templates)
        s = tpl.format(
            d=rnd.choice([rnd.randint(1, 31), rnd.randint(1, 9), "0%d" % rnd.randint(1, 9), 31, 29, 30]),
            d2=rnd.randint(1, 31),
            M=rnd.choice(mnames),
            W=rnd.choice(wnames),
            Y=rnd.choice([rnd.randint(1990, 2026), rnd.randint(1900, 2100), 2019, 2024]),
            y="%02d" % rnd.randint(0, 99),
            mo=rnd.choice(["%02d" % (mi + 1), str(mi + 1), "13"]),
            H="%02d" % rnd.randint(0, 25),
            m="%02d" % rnd.randint(0, 61),
            s="%02d" % rnd.randint(0, 59),
            ap=rnd.choice(["am", "pm", "a.m.", "PM"]),
            tz=rnd.choice(tzs),
            q=rnd.randint(0, 5),
            early=rnd.choice(info.get("early_morning", ["morning"]) or ["x"]),
            part=rnd.choice(["morning", "afternoon", "evening", "night"]),
        )
        if rnd.random() < 0.1:
            s = s.upper()
        if rnd.random() < 0.05:
            s = "  " + s.replace(" ", " ") + " "
        strings.append(s)

with open(out, "w") as f:
    for s in strings:
        f.write(json.dumps(s) + "\n")
print(len(strings), "strings")
