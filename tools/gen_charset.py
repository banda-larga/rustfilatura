"""Export charset_normalizer 3.5.3 constants and derived per-character data to JSON.

    .venv/bin/python tools/gen_charset.py crates/trafilatura/src/data/charset.json
"""
import json
import sys
import unicodedata

from charset_normalizer import api, constant as C
from charset_normalizer.cd import encoding_languages
from charset_normalizer.utils import _character_flags, remove_accent

out = {}
out["iana_supported"] = list(C.IANA_SUPPORTED)
out["iana_supported_mb_first"] = list(api.IANA_SUPPORTED_MB_FIRST)
out["iana_supported_similar"] = {k: list(v) for k, v in C.IANA_SUPPORTED_SIMILAR.items()}
out["iana_names"] = dict(C._IANA_NAMES)
marks = {}
for k, v in C.ENCODING_MARKS.items():
    if isinstance(v, bytes):
        v = [v]
    marks[k] = [m.hex() for m in v]
out["encoding_marks"] = marks  # dict order matters (identify_sig_or_bom)
out["encoding_marks_order"] = list(C.ENCODING_MARKS)
out["single_byte_decoders"] = sorted(C._SINGLE_BYTE_DECODERS)
out["known_mb_decoders"] = sorted(C._KNOWN_MB_DECODERS)
out["cjk_decoders"] = sorted(C._CJK_DECODERS)
out["jp_names"] = sorted(C.JP_NAMES)
out["ko_names"] = sorted(C.KO_NAMES)
out["zh_names"] = sorted(C.ZH_NAMES)
out["frequencies"] = {k: list(v) for k, v in C.FREQUENCIES.items()}
out["unicode_ranges"] = sorted([r.start, r.stop, name] for name, r in C.UNICODE_RANGES_COMBINED.items())
out["range_families"] = dict(C._RANGE_FAMILIES)
out["compatible_range_families"] = sorted(sorted(p._families) for p in C._COMPATIBLE_RANGE_FAMILIES)
out["compatible_with_any"] = sorted(C._COMPATIBLE_WITH_ANY_RANGE_FAMILIES)
out["basic_latin_compatible"] = sorted(C._BASIC_LATIN_COMPATIBLE_RANGE_FAMILIES)
out["secondary_range_names"] = sorted(C._SECONDARY_RANGE_NAMES)
out["common_cjk"] = "".join(sorted(C.COMMON_CJK_CHARACTERS))
out["common_safe_ascii"] = "".join(sorted(C.COMMON_SAFE_ASCII_CHARACTERS))
out["re_possible_encoding_indication"] = C.RE_POSSIBLE_ENCODING_INDICATION.pattern
out["too_small_sequence"] = C.TOO_SMALL_SEQUENCE
out["too_big_sequence"] = C.TOO_BIG_SEQUENCE
out["multibyte_search_radius"] = C._MULTIBYTE_SEARCH_RADIUS
out["encoding_languages"] = {e: encoding_languages(e) for e in sorted(set(C.IANA_SUPPORTED)) if e in C._SINGLE_BYTE_DECODERS}

# per-character flags (unicodedata.name based) as runs, and remove_accent for latin accentuated
runs = []
accent = {}
for cp in range(0x110000):
    if 0xD800 <= cp <= 0xDFFF:
        f = _character_flags(chr(cp))
    else:
        f = _character_flags(chr(cp))
    if runs and runs[-1][2] == f and runs[-1][1] == cp - 1:
        runs[-1][1] = cp
    else:
        runs.append([cp, cp, f])
    if f & C._LATIN and f & C._ACCENTUATED:
        r = remove_accent(chr(cp))
        if r != chr(cp):
            accent[cp] = ord(r)
out["char_flags"] = [r for r in runs if r[2]]
out["remove_accent"] = accent
out["flag_bits"] = {
    "LATIN": C._LATIN, "ACCENTUATED": C._ACCENTUATED, "CJK": C._CJK, "HANGUL": C._HANGUL,
    "KATAKANA": C._KATAKANA, "HIRAGANA": C._HIRAGANA, "THAI": C._THAI, "ARABIC": C._ARABIC,
    "ARABIC_ISOLATED_FORM": C._ARABIC_ISOLATED_FORM, "HALFWIDTH_KATAKANA": C._HALFWIDTH_KATAKANA,
    "LIGATURE": C._LIGATURE, "SUPERSCRIPT": C._SUPERSCRIPT,
    "SENTENCE_OPEN_PUNCTUATION": C._SENTENCE_OPEN_PUNCTUATION,
}
json.dump(out, open(sys.argv[1], "w"), ensure_ascii=False, separators=(",", ":"))
print("flag runs:", len(out["char_flags"]), "accent:", len(accent), "unidata", unicodedata.unidata_version)
