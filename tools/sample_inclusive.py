"""Inclusive sample counts per function from a macOS `sample` call graph."""
import re, sys, collections
lines = open(sys.argv[1]).read().split("Sort by top of stack")[0].splitlines()
pat = re.compile(r"^([ +!:|]*)(\d+) (.+?)  \(in ")
stack = []  # (depth, name)
incl = collections.Counter()
total = 0
for line in lines:
    m = pat.match(line)
    if not m:
        continue
    depth = len(m.group(1)); count = int(m.group(2)); name = m.group(3)
    name = re.sub(r"::h[0-9a-f]{16}$", "", name)
    while stack and stack[-1][0] >= depth:
        stack.pop()
    if not any(n == name for _, n in stack):
        incl[name] += count
    if not stack:
        total += count
    stack.append((depth, name))
want = sys.argv[2:] or None
for name, c in incl.most_common(400):
    if want and not any(w in name for w in want):
        continue
    print(f"{c:6d} {100*c/max(total,1):5.1f}%  {name}")
