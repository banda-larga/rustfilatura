#!/bin/bash
# usage: tools/compare.sh NAME LIST [flags...]  -> prints NAME: number of differing outputs
S=${COMPARE_DIR:-${TMPDIR:-/tmp}/rustfilatura-compare}
NAME=$1; LIST=$2; shift 2
mkdir -p $S/cmp/$NAME/rs $S/cmp/$NAME/py
rm -f $S/cmp/$NAME/rs/* $S/cmp/$NAME/py/*
./target/release/examples/extract --out $S/cmp/$NAME/rs --list $LIST "$@" 2>/dev/null
.venv/bin/python -W ignore tools/ref_extract.py --out $S/cmp/$NAME/py --list $LIST "$@" 2>/dev/null
n=0; tot=0
for f in $S/cmp/$NAME/py/*.out; do b=$(basename "$f"); tot=$((tot+1)); if ! cmp -s "$f" "$S/cmp/$NAME/rs/$b"; then n=$((n+1)); fi; done
echo "$NAME: $n / $tot differ"
