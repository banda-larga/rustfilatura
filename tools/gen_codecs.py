"""Export CPython codec decoding behaviour (tables + error lengths) to a compressed blob.

    .venv/bin/python tools/gen_codecs.py crates/trafilatura/src/data/codecs.bin

CPython itself is used as the oracle: single-byte tables, the decode trie of every
stateless multibyte codec (with exact error lengths from UnicodeDecodeError), the
gb18030 4-byte BMP table and the charset tables used by the stateful ISO-2022 / HZ
decoders (whose control logic is ported from Modules/cjkcodecs).
"""
import codecs
import encodings
import encodings.aliases
import importlib
import json
import os
import pkgutil
import struct
import sys
import zlib

UNDEF = 0xFFFFFFFF
MORE = 0x80000000
ERR = 0x40000000
MULTI = 0x20000000
GB4 = 0x10000000
EUCKR8 = 0x10000001

data = []  # list of u32
multi_strings = []
multi_index = {}


def add_multi(s):
    if s not in multi_index:
        multi_index[s] = len(multi_strings)
        multi_strings.append(s)
    return MULTI | multi_index[s]


def emit(values):
    off = len(data)
    data.extend(values)
    return off


def char_value(s):
    if len(s) == 1:
        return ord(s)
    return add_multi(s)


header = {"single": {}, "trie": {}, "iso": {}}

# --- single-byte codecs -----------------------------------------------------------------
pkg_dir = os.path.dirname(encodings.__file__)
modnames = sorted(m.name for m in pkgutil.iter_modules([pkg_dir]))
for name in modnames:
    try:
        mod = importlib.import_module("encodings." + name)
    except Exception:
        continue
    if not (hasattr(mod, "decoding_table") or hasattr(mod, "decoding_map")):
        continue
    table = []
    ok = True
    for b in range(256):
        try:
            s = bytes([b]).decode(name)
        except UnicodeDecodeError:
            table.append(UNDEF)
            continue
        except Exception:
            ok = False
            break
        if len(s) != 1:
            table.append(char_value(s))
        else:
            table.append(ord(s))
    if ok:
        header["single"][name] = emit(table)

# --- stateless multibyte codecs: decode trie -----------------------------------------------
STATELESS = ["big5", "big5hkscs", "cp932", "cp949", "cp950", "euc_jis_2004", "euc_jisx0213", "euc_jp",
             "euc_kr", "gb18030", "gb2312", "gbk", "johab", "shift_jis", "shift_jis_2004", "shift_jisx0213"]


def outcome(enc, prefix):
    d = codecs.getincrementaldecoder(enc)(errors="strict")
    try:
        out = d.decode(prefix, final=False)
    except UnicodeDecodeError as e:
        assert e.start == 0, (enc, prefix, e.start)
        return ("err", e.end - e.start)
    if out == "":
        return ("more",)
    consumed = len(prefix) - len(d.getstate()[0])
    assert consumed == len(prefix), (enc, prefix, out, consumed)
    return ("ok", out)


for enc in STATELESS:
    nodes = []  # list of 256-lists

    def build(prefix):
        idx = len(nodes)
        nodes.append(None)
        row = []
        for b in range(256):
            q = prefix + bytes([b])
            if enc == "euc_kr" and q == b"\xa4\xd4":
                row.append(EUCKR8)  # KS X 1001:1998 make-up sequence (ported logic)
                continue
            if enc == "gb18030" and len(q) == 2 and 0x30 <= b <= 0x39:
                o = outcome(enc, q)
                assert o == ("more",), (q, o)
                row.append(GB4)
                continue
            o = outcome(enc, q)
            if o[0] == "ok":
                row.append(char_value(o[1]))
            elif o[0] == "err":
                row.append(ERR | o[1])
            else:
                assert len(q) < 4, (enc, q)
                row.append(MORE | build(q))
        nodes[idx] = row
        return idx

    build(b"")
    flat = [v for row in nodes for v in row]
    header["trie"][enc] = {"offset": emit(flat), "count": len(nodes)}

# gb18030 four-byte sequences: BMP part (b1 0x81..0x84) enumerated, rest checked algorithmically
bmp4 = []
for b1 in range(0x81, 0x85):
    for b2 in range(0x30, 0x3A):
        for b3 in range(0x81, 0xFF):
            for b4 in range(0x30, 0x3A):
                try:
                    s = bytes([b1, b2, b3, b4]).decode("gb18030")
                    assert len(s) == 1
                    bmp4.append(ord(s))
                except UnicodeDecodeError as e:
                    assert (e.start, e.end) == (0, 1)
                    bmp4.append(UNDEF)
header["gb18030_bmp4"] = {"offset": emit(bmp4), "count": len(bmp4)}
# supplementary: linear index from 0x90 30 81 30 -> U+10000
for b1 in (0x90, 0xA0, 0xE3, 0xE4, 0x85, 0x8F, 0xFE):
    for b2, b3, b4 in ((0x30, 0x81, 0x30), (0x39, 0xFE, 0x39), (0x32, 0x9A, 0x35), (0x32, 0x9A, 0x36)):
        idx = (((b1 - 0x90) * 10 + (b2 - 0x30)) * 126 + (b3 - 0x81)) * 10 + (b4 - 0x30)
        try:
            s = bytes([b1, b2, b3, b4]).decode("gb18030")
            assert 0x90 <= b1 <= 0xE3 and ord(s) == 0x10000 + idx, (hex(b1), s)
        except UnicodeDecodeError as e:
            assert not (0x90 <= b1 <= 0xE3 and 0x10000 + idx <= 0x10FFFF), hex(b1)
            assert (e.start, e.end) == (0, 1)

# --- ISO-2022 / HZ charset tables (oracle through the stateful codecs) ----------------------
ISO = {
    # name: (codec, escape, width)
    "jisx0208": ("iso2022_jp", b"\x1b$B", 2),
    "jisx0212": ("iso2022_jp_1", b"\x1b$(D", 2),
    "ksx1001": ("iso2022_jp_2", b"\x1b$(C", 2),
    "gb2312": ("iso2022_jp_2", b"\x1b$A", 2),
    "jisx0201_r": ("iso2022_jp", b"\x1b(J", 1),
    "jisx0201_k": ("iso2022_jp_ext", b"\x1b(I", 1),
    "jisx0213_2000_1": ("iso2022_jp_3", b"\x1b$(O", 2),
    "jisx0213_2000_2": ("iso2022_jp_3", b"\x1b$(P", 2),
    "jisx0213_2004_1": ("iso2022_jp_2004", b"\x1b$(Q", 2),
    "jisx0213_2004_2": ("iso2022_jp_2004", b"\x1b$(P", 2),
}
for name, (codec, esc, width) in ISO.items():
    table = []
    for c in range(0x20, 0x80):
        seconds = range(256) if width == 2 else [None]
        for c2 in seconds:
            raw = esc + (bytes([c, c2]) if width == 2 else bytes([c]))
            if c in (0x1B, 0x0E, 0x0F, 0x0A):
                table.append(UNDEF)  # never reaches the charset decoder
                continue
            try:
                s = raw.decode(codec)
                table.append(char_value(s))
            except UnicodeDecodeError as e:
                assert e.start == len(esc) and e.end - e.start == width, (name, raw, e.start, e.end)
                table.append(UNDEF)
    header["iso"][name] = {"offset": emit(table), "width": width}

hz = []
for c in range(0x80):
    for c2 in range(256):
        if c == 0x7E:
            hz.append(UNDEF)
            continue
        raw = b"~{" + bytes([c, c2])
        try:
            s = raw.decode("hz")
            hz.append(char_value(s))
        except UnicodeDecodeError as e:
            assert (e.start, e.end) == (2, 3), (raw, e.start, e.end)
            hz.append(UNDEF)
header["hz"] = emit(hz)

# --- codec registry -------------------------------------------------------------------------
header["aliases"] = dict(encodings.aliases.aliases)
header["modules"] = modnames
header["multi"] = multi_strings

hjson = json.dumps(header, ensure_ascii=True).encode()
blob = b"TRSC" + struct.pack("<I", len(hjson)) + hjson + struct.pack("<%dI" % len(data), *data)
open(sys.argv[1], "wb").write(zlib.compress(blob, 9))
print("u32 values:", len(data), "multi:", len(multi_strings), "single:", len(header["single"]),
      "compressed:", len(zlib.compress(blob, 9)))
