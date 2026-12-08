#!/usr/bin/env python3
"""Candidates for linear function test replacement in optimized FIR.

usage: frcc emit-ir -O2 prog.c > prog.fir; python3 lftr_candidates.py prog.fir

A block parameter is reported when, besides branch arguments, its only uses
are one `icmp` (a loop test) and one `add` (its step): a counter that LFTR
could replace by another induction variable of the loop. Prints function,
block, parameter, type and the kinds of its uses.
"""
import re, sys
text = open(sys.argv[1]).read()
for fm in re.finditer(r'^func [^\n]*?@(\w+)\(.*?^\}', text, re.S | re.M):
    name, body = fm.group(1), fm.group(0)
    uses = {}
    defs = {}
    for line in body.split("\n"):
        if re.match(r"^bb\d+", line) or line.startswith("func"):
            continue
        m = re.match(r'\s*(v\d+) = (\S+) (.*)', line)
        ops = re.findall(r'\bv\d+\b', line)
        if m:
            defs[m.group(1)] = (m.group(2), m.group(3))
            ops = ops[1:]
        for o in ops:
            uses.setdefault(o, []).append(line.strip())
    for bm in re.finditer(r'^(bb\d+)\(([^)]*)\):', body, re.M):
        params = re.findall(r'(v\d+): (\w+)', bm.group(2))
        if len(params) < 2:
            continue
        for p, t in params:
            u = uses.get(p, [])
            kinds = sorted(l.split("=")[1].split()[0] if "=" in l else l.split()[0] for l in u)
            # uses: exactly one icmp, one add (the step), the rest branch arguments
            nonbr = [k for k in kinds if not (k.startswith("condbr") or k.startswith("br"))]
            if sorted(x.split(".")[0] for x in nonbr) == ["add", "icmp"]:
                print(name, bm.group(1), p, t, kinds)
