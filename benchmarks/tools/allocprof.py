#!/usr/bin/env python3
"""Allocation profile of one frcc command.

usage: allocprof.py [--sample N] [--top K] FRCC ARGS...

Runs the command under benchmarks/tools/allocprof.so (built on demand
with gcc), prints the number of allocations, the bytes requested and the
peak of live heap memory, and, with --sample N, the functions of frcc
that are responsible for most sampled allocations: "self" counts the
first frame outside the allocator and the standard library, "incl" every
frame on the stack.
"""
import collections, os, subprocess, sys, tempfile

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]
sample, top = 0, 25
while args and args[0].startswith("--"):
    if args[0] == "--sample":
        sample = int(args[1]); args = args[2:]
    elif args[0] == "--top":
        top = int(args[1]); args = args[2:]
    else:
        sys.exit(__doc__)
if not args:
    sys.exit(__doc__)
so = os.path.join(here, "allocprof.so")
src = os.path.join(here, "allocprof.c")
if not os.path.exists(so) or os.path.getmtime(so) < os.path.getmtime(src):
    subprocess.run(["gcc", "-O2", "-shared", "-fPIC", "-o", so, src, "-ldl"], check=True)

with tempfile.NamedTemporaryFile(prefix="allocprof", delete=False) as t:
    out = t.name
env = dict(os.environ, LD_PRELOAD=so, ALLOCPROF_OUT=out, ALLOCPROF_SAMPLE=str(sample))
r = subprocess.run(args, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
if r.returncode != 0:
    sys.stderr.write(r.stderr.decode(errors="replace"))
lines = open(out).read().splitlines()
os.unlink(out)
summary = [l for l in lines if l.startswith("calls=")]
print(summary[-1] if summary else "no report")
if not sample:
    sys.exit(0)
stacks = [l.split()[2:] for l in lines if l.startswith("stack ")]
offsets = sorted({o for s in stacks for o in s})
exe = args[0]
names = {}
if offsets:
    # -i: inlined functions too (innermost first); -a: the address before
    # each group, to tell the groups apart.
    res = subprocess.run(["addr2line", "-i", "-a", "-f", "-C", "-e", exe] + ["0x" + o for o in offsets], capture_output=True, text=True).stdout.splitlines()
    current, i = None, 0
    while i < len(res):
        line = res[i]
        if line.startswith("0x"):
            current = format(int(line, 16), "x")
            names[current] = []
            i += 1
            continue
        names[current].append(line)
        i += 2  # function, then file:line

def boring(n):
    # The allocator, the standard library and generic helpers (`<T as
    # ...>::to_vec`, `vec![x; n]`): the allocation is attributed to the
    # first function above them.
    return n.startswith(("alloc::", "core::", "std::", "<alloc::", "<core::", "<std::", "__rust", "hashbrown::", "<hashbrown::", "__rdl", "smallvec::", "<smallvec::", "<T as ", "<u8 as ", "<[")) or "GlobalAlloc" in n or n in ("?", "??", "")

def short(n):
    # Keep a leading "<Type as Trait>", drop other generic arguments and
    # the hash suffix.
    head = ""
    if n.startswith("<"):
        depth = 0
        for j, ch in enumerate(n):
            depth += ch == "<"
            depth -= ch == ">"
            if depth == 0:
                head, n = n[: j + 1], n[j + 1 :]
                break
    depth, out = 0, []
    for ch in n:
        if ch == "<":
            depth += 1
        elif ch == ">":
            depth -= 1
        elif depth == 0:
            out.append(ch)
    s = head + "".join(out)
    return s.rsplit("::h", 1)[0] if "::h" in s else s

self_count, incl_count = collections.Counter(), collections.Counter()
for s in stacks:
    fns = [short(f) for o in s for f in names.get(o, ["?"])]
    first = next((f for f in fns if not boring(f)), "(allocator/std only)")
    self_count[first] += 1
    for f in set(fns):
        if not boring(f):
            incl_count[f] += 1
n = len(stacks)
print(f"{n} sampled allocations (1 in {sample})")
print(f"{'self %':>7} {'incl %':>7}  function")
for f, c in self_count.most_common(top):
    print(f"{100 * c / n:7.1f} {100 * incl_count[f] / n:7.1f}  {f}")
