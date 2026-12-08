"""Normalize dltest.rs output to the format of the Python download client."""
import sys, json, hashlib
def h(b): return None if b is None else hashlib.md5(b if isinstance(b, bytes) else b.encode("utf-8", "surrogatepass")).hexdigest()[:12]
for line in sys.stdin:
    o = json.loads(line)
    if o["resp"] is not None:
        st, url, hd, hexd, html = o["resp"]
        data = bytes.fromhex(hexd)
        o["resp"] = [st, url, hd, h(data), len(data), h(html), (html or "")[:300] if "echo" in o["url"] else None]
    o["fetch_url"] = h(o["fetch_url"])
    o["t"] = int(o["t"])
    print(json.dumps(o, ensure_ascii=False))
