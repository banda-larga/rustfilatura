"""Compare JSON outputs field by field: python tools/cmp_json.py DIR [ignored_field...]"""
import json, os, sys, collections
S = sys.argv[1]
ignore = set(sys.argv[2:])
diffs = collections.Counter(); n = 0; examples = collections.defaultdict(list)
for f in sorted(os.listdir(S + "/py")):
    a = open(S + "/py/" + f).read(); b = open(S + "/rs/" + f).read()
    if a.startswith("<<") or b.startswith("<<"):
        if a != b:
            diffs["status"] += 1; examples["status"].append((f, a[:60], b[:60]))
        continue
    ja, jb = json.loads(a), json.loads(b)
    for k in set(ja) | set(jb):
        if k in ignore: continue
        if ja.get(k) != jb.get(k):
            diffs[k] += 1
            if len(examples[k]) < 4: examples[k].append((f, str(ja.get(k))[:100], str(jb.get(k))[:100]))
    n += 1
print(n, dict(diffs))
for k, v in examples.items():
    print("==", k)
    for e in v: print("  ", e)
