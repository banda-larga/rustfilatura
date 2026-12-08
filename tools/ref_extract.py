"""Reference outputs with the Python trafilatura for the comparison harness."""
import sys, os, warnings
warnings.filterwarnings("ignore")
import trafilatura
args = sys.argv[1:]
kw = dict(output_format="txt")
out = None
files = []
i = 0
while i < len(args):
    a = args[i]
    if a == "--format": i += 1; kw["output_format"] = args[i]
    elif a == "--fast": kw["fast"] = True
    elif a == "--precision": kw["favor_precision"] = True
    elif a == "--recall": kw["favor_recall"] = True
    elif a == "--no-comments": kw["include_comments"] = False
    elif a == "--no-tables": kw["include_tables"] = False
    elif a == "--images": kw["include_images"] = True
    elif a == "--links": kw["include_links"] = True
    elif a == "--formatting": kw["include_formatting"] = True
    elif a == "--metadata": kw["with_metadata"] = True
    elif a == "--out": i += 1; out = args[i]
    elif a == "--list": i += 1; files.extend(open(args[i]).read().splitlines())
    else: files.append(a)
    i += 1
for path in files:
    data = open(path, "rb").read()
    try:
        r = trafilatura.extract(data, **kw)
        s = "<<NONE>>" if r is None else r
    except Exception as e:
        s = "<<ERROR %s>>" % type(e).__name__
    open(os.path.join(out, os.path.basename(path) + ".out"), "w").write(s)
