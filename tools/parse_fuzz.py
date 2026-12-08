"""Differential fuzz test of the HTML parser: random byte documents (invalid/truncated UTF-8,
NUL, CR/CRLF, entities, character references, comments, raw-text elements, attributes, long runs)
parsed by lxml's HTMLParser and by rustfilatura's (examples/parsedump_raw), trees compared.

usage: python tools/parse_fuzz.py target/release/examples/parsedump_raw [count] [seed] [--save FILE | --expect FILE]

--save FILE saves lxml's trees (on the reference setup: lxml with libxml2 2.14.6) and --expect FILE compares
with them instead of the local lxml (Windows wheels of lxml bundle libxml2 2.11.9)
"""
import json, os, random, subprocess, sys, tempfile
from lxml import etree

ATOMS = [b'a', b'word ', b'x' * 70, b' ', b'\n', b'\r', b'\r\n', b'\t', b'\x00', b'&amp;', b'&lt', b'&#65;',
         b'&#x1F600;', b'&#0;', b'&notit;', b'&', b'&#', b'&#x', b'\xc3\xa9', b'\xe2\x82\xac', b'\xf0\x9f\x98\x80',
         b'\xc3', b'\xe2\x82', b'\xff', b'\x80', b'\xed\xa0\x80', b'\xc0\xaf', b'\xf4\x90\x80\x80', b'\xc2\xa0',
         b'<p>', b'</p>', b'<div class="c&amp;d \xc3\xa9">', b'</div>', b'<!-- c -->', b'<!--', b'-->', b'--!>',
         b'<script>', b'</script>', b'<textarea>', b'</textarea>', b'<title>', b'</title>', b'<style>a<b</style>',
         b'<b title=\'q"\xc3\xa9\' x=y>', b'<br/>', b'<td>', b'<table>', b'<li>', b'<?pi x?>', b'<', b'>', b'"', b"'",
         b'-', b'\xe3\x80\x80', b'\xef\xbf\xbf', b'\xf0\x90\x80', b'<head>', b'<body>', b'<html>', b'<A HREF=x>', b'</A>']


def lxml_dump(doc, remove_comments):
    parser = etree.HTMLParser(encoding='UTF-8', remove_comments=remove_comments, remove_pis=True,
                              default_doctype=False)
    try:
        root = etree.fromstring(doc, parser)
        return 'NONE' if root is None else etree.tostring(root, method='xml', encoding='unicode')
    except Exception as e:
        return 'ERR ' + str(e)


def main():
    argv = sys.argv[1:]
    mode, ref_file = None, None
    for flag in ('--save', '--expect'):
        if flag in argv:
            i = argv.index(flag)
            mode, ref_file = flag[2:], argv[i + 1]
            del argv[i:i + 2]
    binary = argv[0]
    print('lxml', etree.LXML_VERSION, 'libxml2', etree.LIBXML_VERSION, 'compiled', etree.LIBXML_COMPILED_VERSION)
    count = int(argv[1]) if len(argv) > 1 else 3000
    rng = random.Random(int(argv[2]) if len(argv) > 2 else 1)
    expected = json.load(open(ref_file, encoding='utf-8')) if mode == 'expect' else None
    saved = []
    failures = 0
    for remove_comments in (True, False):
        with tempfile.TemporaryDirectory() as tmp:
            src, out = os.path.join(tmp, 'in'), os.path.join(tmp, 'out')
            os.mkdir(src)
            os.mkdir(out)
            docs = []
            for i in range(count):
                doc = b''.join(rng.choice(ATOMS) * rng.choice([1, 1, 1, 2, 40]) for _ in range(rng.randint(1, 60)))
                if rng.random() < 0.7:
                    doc = b'<html><body>' + doc
                path = os.path.join(src, f'f{i}.html')
                with open(path, 'wb') as f:
                    f.write(doc)
                docs.append((path, doc))
            listfile = os.path.join(tmp, 'paths.txt')
            with open(listfile, 'w') as f:
                f.write('\n'.join(p for p, _ in docs))
            if mode == 'save':
                saved.extend(lxml_dump(doc, remove_comments) for _, doc in docs)
                continue
            subprocess.run([binary, out, '1' if remove_comments else '0', '--list', listfile], check=True)
            for path, doc in docs:
                with open(os.path.join(out, os.path.basename(path) + '.xml'), encoding='utf-8') as f:
                    got = f.read()
                want = expected.pop(0) if mode == 'expect' else lxml_dump(doc, remove_comments)
                if got != want:
                    failures += 1
                    if failures <= 5:
                        print('MISMATCH', ascii(doc[:200]))
                        print('   lxml:', ascii(want[:300]))
                        print('   rust:', ascii(got[:300]))
    if mode == 'save':
        with open(ref_file, 'w', encoding='utf-8') as f:
            json.dump(saved, f)
        print(f'{2 * count} documents saved')
        return
    print(f'{2 * count} documents, {failures} mismatches')
    sys.exit(1 if failures else 0)


if __name__ == '__main__':
    main()
