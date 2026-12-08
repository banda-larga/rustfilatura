import sys
from charset_normalizer.md import CharInfo
out = sys.stdout
b = lambda x: "1" if x else "0"
for cp in range(0x110000):
    if 0xD800 <= cp <= 0xDFFF: continue
    i = CharInfo(chr(cp))
    f = "".join(b(getattr(i, a)) for a in ["printable","alpha","upper","lower","space","digit","is_ascii","case_variable","accentuated","latin","is_cjk","is_katakana","is_halfwidth_katakana","is_arabic","is_ligature","is_superscript","is_sentence_open_punctuation","is_glyph","punct","sym","sep","emoticon","safe"])
    out.write('%x %s %d "%s" %d\n' % (cp, f, i.flags, i.range if i.range else "None", ord(i.unaccented)))
