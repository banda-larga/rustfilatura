"""Python side of examples/datetest.rs: same modes, same output format."""
import json, sys, warnings
from datetime import datetime
warnings.simplefilter("ignore")
mode = sys.argv[1]
from htmldate import extractors
from htmldate.validators import get_min_date, get_max_date
from dateutil.parser import parse as du
mn, mx = get_min_date(None), get_max_date(None)
ERR = {ValueError: "Value", OverflowError: "Overflow", TypeError: "Type", IndexError: "Index",
       KeyError: "Key", AttributeError: "Attribute", AssertionError: "Assertion"}

def show(f, s):
    try:
        d = f(s)
    except Exception as e:
        for k, v in ERR.items():
            if isinstance(e, k):
                return "ERR " + v
        return "ERR " + type(e).__name__
    return "None" if d is None else d.isoformat()

parser = extractors.get_external_parser()
out = sys.stdout
for line in sys.stdin:
    s = json.loads(line)
    if mode == "dp":
        r = show(lambda x: parser.get_date_data(x)["date_obj"], s)
    elif mode == "du":
        r = show(lambda x: du(x, fuzzy=False), s)
    elif mode == "iso":
        r = show(datetime.fromisoformat, s)
    elif mode == "rp":
        r = show(extractors.regex_parse, s)
    elif mode in ("tde", "tdef"):
        try:
            r = extractors.try_date_expr(s, "%Y-%m-%d", mode == "tde", mn, mx)
            r = "None" if r is None else r
        except Exception as e:
            r = "ERR " + next((v for k, v in ERR.items() if isinstance(e, k)), type(e).__name__)
    out.write(r + "\n")
