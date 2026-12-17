#!/usr/bin/env python3
"""Writes crates/concourse-core/data/symbols.tsv: the symbols the box offers
besides emoji (GTK's emoji data covers those), with Unicode's names.

    tools/symbols.py > crates/concourse-core/data/symbols.tsv
"""
import unicodedata

RANGES = [
    (0x00A1, 0x00FF),  # Latin-1 punctuation and signs
    (0x0391, 0x03C9),  # Greek
    (0x2010, 0x2BFF),  # punctuation, arrows, math, technical, boxes, shapes
    (0x1D400, 0x1D433),  # a few bold math letters
]
# The em and en dashes are left out on purpose: this suite never uses them.
LEAVE_OUT = {0x2013, 0x2014}
KEEP = {"Sc", "Sm", "So", "Po", "Pi", "Pf", "Pd", "No", "Nl", "Lu", "Ll"}

print("# char<TAB>name, from Unicode " + unicodedata.unidata_version + " (tools/symbols.py)")
for lo, hi in RANGES:
    for cp in range(lo, hi + 1):
        if cp in LEAVE_OUT:
            continue
        c = chr(cp)
        cat = unicodedata.category(c)
        if cat not in KEEP:
            continue
        if cat in ("Lu", "Ll") and not (0x0391 <= cp <= 0x03C9 or cp >= 0x1D400):
            continue
        name = unicodedata.name(c, "")
        if not name:
            continue
        print(f"{c}\t{name.lower()}")
