"""Reference for examples/urltest.rs; `gen N` writes random inputs."""
import sys, random, ipaddress
def fmt(v): 
    if v is None: return "None"
    if isinstance(v, int): return "Some(%d)" % v
    return "Some(%s)" % rust_str(v)
def rust_str(s):
    out = '"'
    for c in s:
        if c == '"': out += '\\"'
        elif c == '\\': out += '\\\\'
        elif c == '\n': out += '\\n'
        elif c == '\r': out += '\\r'
        elif c == '\t': out += '\\t'
        elif ord(c) < 0x20 or ord(c) == 0x7f: out += '\\u{%x}' % ord(c)
        else: out += c
    return out + '"'
if sys.argv[1] == "gen":
    random.seed(int(sys.argv[3]) if len(sys.argv) > 3 else 1)
    parts = ["http://", "https://", "HTTP://", "ftp://", "//", "", "a.b", "user:pw@", "@", "[::1]", "[fe80::1%25eth0]", "[fe80::1%eth0]", "[::ffff:1.2.3.4]", "127.0.0.1", "0x7f.1", "Example.COM", "ex%41mple.org", "ex%2fa.org", "%", "bücher.de", ":80", ":0080", ":", ":99999", ":65535", "/", "/a/../b", "/./", "/..", "/%7e%zz", " ", "?", "?q=ä b", "#", "#frag ment", "\\", "a:b", "x", "%00", "\t", ".", "..", "host.", "[", "]", "::", "1:2:3:4:5:6:7:8", "[1:2:3:4:5:6:7:8]", "é", "~", "!$&'()*+,;=", "mailto:x@y"]
    n = int(sys.argv[2])
    for _ in range(n):
        u = "".join(random.choice(parts) for _ in range(random.randint(1, 6)))
        print("u\t" + u.replace("\n", "\\n").replace("\t", "\\t"))
    for _ in range(n // 2):
        if random.random() < 0.5:
            ip = ".".join(str(random.choice([0, 10, 100, 127, 169, 172, 192, 198, 203, 224, 240, 255, random.randint(0, 255)])) if i == 0 else str(random.choice([0, 0, 2, 16, 31, 51, 64, 88, 99, 100, 113, 127, 168, 254, 255, random.randint(0, 255)])) for i in range(4))
        else:
            ip = random.choice(["::1", "::", "fe80::%x" % random.randint(0, 65535), "fc00::1", "fd12::3", "2001:db8::1", "2001::%x" % random.randint(0, 65535), "2001:1::1", "2001:1::2", "2001:1::3", "2001:3::5", "2001:4:112::1", "2001:20::1", "2001:2f::1", "2001:30::1", "2002::1", "64:ff9b::1.2.3.4", "64:ff9b:1::1", "100::1", "3fff::1", "2606:4700::1111", "::ffff:10.0.0.1", "::ffff:8.8.8.8", "ff02::1", "2001:%x::1" % random.randint(0, 0x1ff)])
        print("i\t" + ip)
    sys.exit()
from urllib3.util.url import parse_url
for line in sys.stdin:
    kind, val = line.rstrip("\n").split("\t", 1)
    val = val.replace("\\n", "\n").replace("\\t", "\t")
    if kind == "u":
        try:
            u = parse_url(val)
            print(" ".join(fmt(x) for x in (u.scheme, u.auth, u.host, u.port, u.path, u.query, u.fragment)), "|", u.url, "|", u.request_uri)
        except Exception:
            print("ERR")
    else:
        try:
            ip = ipaddress.ip_address(val); ip = getattr(ip, "ipv4_mapped", None) or ip
            print("true" if ip.is_global else "false")
        except ValueError:
            print("ERR")
