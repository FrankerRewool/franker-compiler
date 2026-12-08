#!/usr/bin/env python3
"""Count the code patterns of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md §4.2
(redundant moves, epilogues, masks, compares, ...) in the `.text` of ELF
files, and compare two counts.

    patterns.py libcrypto.so.4 [more.so ...]        # print the counts
    patterns.py --json out.json libcrypto.so.4      # also write them
    patterns.py --compare before.json after.json    # the change per row

The disassembly is `objdump -d -w -M intel` (GNU binutils). Rows count
adjacent instructions only, so every row is a lower bound of what an
optimization can remove. Byte columns are the bytes of the redundant
instructions (for epilogues: the whole epilogue).

Definitions (row names as printed):

* `instructions`: every instruction of `.text` (not the jump tables frcc
  places after a function's code) except `nop`s and `int3`s, which are
  alignment padding (between functions and before loop headers) and are
  counted as `nop/int3 (padding)`.
* `functions`: symbols that start code; `functions with >1 ret`.
* `rbp frame prologues`: `push rbp; mov rbp,rsp`.
* `epilogues`: `mov rsp,rbp` or `lea rsp,[rbp-k]`, then `pop`s, then
  `ret`; also (since phase 5, audit S1a) `leave; ret` and `pop`s ending
  with `pop rbp` then `ret` (rsp already in place).
* `mov rax,rX right before an epilogue`.
* `call followed by an epilogue`: the tail-call shape (register moves
  between the call and the epilogue allowed; since phase 5 also a `jmp` to
  an epilogue, the shared one of audit S1a).
* `tail jumps`: a direct `jmp` out of the function (to another function
  or a PLT entry; audit S2).
* `call; mov rX,rax; mov rax,rX`, `mov a,b; mov b,a` (64-bit, the second
  is a no-op).
* `and r32,0xffffffff` (a no-op), `mov X,Y; mov Y32,X32` (a trunc/zext
  round trip), `mov r64,-1` (7 bytes where 5 would do for an `int`),
  `movzx r,BYTE PTR [m]; movzx r2,r8` (an extension of an extended value).
* `setcc; test` of the same byte register (a compare materialized and
  tested again, audit R8).
* Mnemonic counts for the idioms of audit §3: `rol/ror`, `bswap`,
  one-operand `mul`, `adc/sbb`, `imul`, `call`, `setcc`, `test`.
* `REX share`: instructions whose first byte after legacy prefixes is a REX
  prefix, in percent.
"""

import argparse
import json
import re
import subprocess
import sys
from collections import Counter

LINE = re.compile(r"^\s*([0-9a-f]+):\t([0-9a-f ]+)\t(.*)$")
FUNC = re.compile(r"^[0-9a-f]+ <(.+)>:$")
R64 = ["rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "rsp"] + [f"r{i}" for i in range(8, 16)]
R32 = {r: (("e" + r[1:]) if not r[1:].isdigit() else r + "d") for r in R64}
R8 = {"rax": "al", "rbx": "bl", "rcx": "cl", "rdx": "dl", "rsi": "sil", "rdi": "dil", "rbp": "bpl", "rsp": "spl"} | {f"r{i}": f"r{i}b" for i in range(8, 16)}


def disassemble(path):
    """Yield (function, mnemonic, operands, nbytes, first opcode byte,
    address) for every instruction of `.text`.

    frcc's franker-native backend puts a function's jump tables right after
    its code (`x64::Code::finish`), where objdump decodes them as
    instructions. The code reaches a table with `lea r, [rip+table]`, a
    reference into the function itself: everything of the function from the
    lowest such address on is data and is skipped."""
    out = subprocess.run(["objdump", "-d", "-w", "-z", "-M", "intel", "-j", ".text", path], capture_output=True, text=True, check=True).stdout
    rows = []
    tables = {}
    fn = None
    for line in out.splitlines():
        m = FUNC.match(line)
        if m:
            fn = m.group(1)
            continue
        m = LINE.match(line)
        if not m:
            continue
        addr = int(m.group(1), 16)
        raw = m.group(2).split()
        full = m.group(3)
        if full.startswith("lea") and "[rip+" in full:
            t = re.search(r"#\s*([0-9a-f]+) <([^>+]+)(?:\+0x[0-9a-f]+)?>", full)
            if t and t.group(2) == fn:
                target = int(t.group(1), 16)
                if target > addr:
                    tables[fn] = min(tables.get(fn, target), target)
        text = full.split("#")[0].strip()
        text = re.sub(r"\s+<[^>]*>", "", text)
        rows.append((fn, addr, raw, text))
    for fn, addr, raw, text in rows:
        if fn in tables and addr >= tables[fn]:
            continue
        parts = text.split(None, 1)
        if not parts:
            continue
        # Prefixes: `rep stos` keeps its prefix in the mnemonic; the
        # `data16`/`cs` of a padding `nop` go.
        mn = ""
        while True:
            head = parts[0]
            rest = parts[1] if len(parts) > 1 else ""
            if head in ("data16", "cs", "ds") and rest:
                parts = rest.split(None, 1)
                continue
            if head in ("rep", "repz", "repnz", "lock", "notrack", "bnd") and rest:
                mn += head + " "
                parts = rest.split(None, 1)
                continue
            mn += head
            ops = rest
            break
        ops = ops.replace(" ", "")
        k = 0
        while k < len(raw) and raw[k] in ("66", "f2", "f3", "f0", "2e", "3e", "26", "64", "65", "36"):
            k += 1
        first = int(raw[k], 16) if k < len(raw) else 0
        yield fn, mn, ops, len(raw), first, addr


def restores_rsp(inst):
    """`mov rsp,rbp` or `lea rsp,[rbp-k]`: the start of an epilogue."""
    mn, ops = inst[1], inst[2]
    return (mn == "mov" and ops == "rsp,rbp") or (mn == "lea" and ops.startswith("rsp,[rbp"))


def epilogue_at(insts, k):
    """Length of the epilogue starting at `k` (0 when there is none)."""
    mn = insts[k][1]
    if mn == "leave":
        return 2 if k + 1 < len(insts) and insts[k + 1][1] == "ret" else 0
    if restores_rsp(insts[k]):
        j = k + 1
    elif mn == "pop" and not (k > 0 and (insts[k - 1][1] == "pop" or restores_rsp(insts[k - 1]))):
        # Only `pop`s, the last of rbp (rsp already in place, audit S1a);
        # counted from the first.
        j = k
    else:
        return 0
    while j < len(insts) and insts[j][1] == "pop" and j - k < 8:
        j += 1
    if j < len(insts) and insts[j][1] == "ret" and (j > k and restores_rsp(insts[k]) or insts[j - 1][2] == "rbp"):
        return j - k + 1
    return 0


def jump_target(inst):
    """The address a direct `jmp` goes to, else None."""
    if inst[1] != "jmp":
        return None
    try:
        return int(inst[2], 16)
    except ValueError:
        return None


def count(path):
    insts = list(disassemble(path))
    at = {x[5]: k for k, x in enumerate(insts)}
    c = Counter()
    b = Counter()
    rets = Counter()
    funcs = set()
    rex = 0
    for k, (fn, mn, ops, n, first, _) in enumerate(insts):
        if mn in ("nop", "int3"):
            # Alignment padding: `int3` between frcc's functions, `nop`
            # between other objects' functions and before loop headers.
            c["nop/int3 (padding)"] += 1
            b["nop/int3 (padding)"] += n
            continue
        c["instructions"] += 1
        b["instructions"] += n
        funcs.add(fn)
        if 0x40 <= first <= 0x4F:
            rex += 1
        if mn == "ret":
            rets[fn] += 1
        a = ops.split(",")
        nxt = insts[k + 1] if k + 1 < len(insts) else (None, "", "", 0, 0, None)
        if mn == "push" and ops == "rbp" and nxt[1] == "mov" and nxt[2] == "rbp,rsp":
            c["rbp frame prologues"] += 1
        e = epilogue_at(insts, k)
        if e:
            c["epilogues"] += 1
            b["epilogues"] += sum(x[3] for x in insts[k : k + e])
            if k > 0 and insts[k - 1][1] == "mov" and insts[k - 1][2].startswith("rax,") and insts[k - 1][2][4:] in R64:
                c["mov rax,rX right before an epilogue"] += 1
                b["mov rax,rX right before an epilogue"] += insts[k - 1][3]
        t = jump_target(insts[k])
        if t is not None and (t not in at or insts[at[t]][0] != fn):
            c["tail jumps"] += 1
        if mn == "call":
            c["call"] += 1
            j = k + 1
            while j < len(insts) and j - k <= 3 and insts[j][1] == "mov" and not restores_rsp(insts[j]) and all(r in R64 for r in insts[j][2].split(",")):
                j += 1
            t = jump_target(insts[j]) if j < len(insts) else None
            if j < len(insts) and (epilogue_at(insts, j) or (t in at and epilogue_at(insts, at[t]))):
                c["call followed by an epilogue"] += 1
            n2 = insts[k + 2] if k + 2 < len(insts) else (None, "", "", 0, 0, None)
            if nxt[1] == "mov" and n2[1] == "mov":
                x = nxt[2].split(",")
                y = n2[2].split(",")
                if len(x) == 2 and x[1] == "rax" and x[0] in R64 and y == ["rax", x[0]]:
                    c["call; mov rX,rax; mov rax,rX"] += 1
                    b["call; mov rX,rax; mov rax,rX"] += n2[3]
        if mn == "mov" and len(a) == 2 and a[0] in R64 and a[1] in R64 and nxt[1] == "mov":
            y = nxt[2].split(",")
            if y == [a[1], a[0]]:
                c["mov a,b; mov b,a"] += 1
                b["mov a,b; mov b,a"] += nxt[3]
            if y == [R32[a[1]], R32[a[0]]]:
                c["mov X,Y; mov Y32,X32"] += 1
                b["mov X,Y; mov Y32,X32"] += n + nxt[3]
        if mn == "and" and len(a) == 2 and a[0] in R32.values() and a[1] == "0xffffffff":
            c["and r32,0xffffffff"] += 1
            b["and r32,0xffffffff"] += n
        if mn == "mov" and len(a) == 2 and a[0] in R64 and a[1] == "0xffffffffffffffff" and n == 7:
            c["mov r64,-1 (7 B)"] += 1
            b["mov r64,-1 (7 B)"] += n
        if mn == "movzx" and len(a) == 2 and a[1].startswith("BYTEPTR[") and nxt[1] == "movzx":
            y = nxt[2].split(",")
            wide = a[0] if a[0] in R64 else next((r for r in R64 if R32[r] == a[0]), None)
            if len(y) == 2 and wide is not None and y[1] == R8[wide]:
                c["movzx r,BYTE PTR [m]; movzx r2,r8"] += 1
                b["movzx r,BYTE PTR [m]; movzx r2,r8"] += nxt[3]
        if mn.startswith("set"):
            c["setcc"] += 1
            if nxt[1] == "test" and nxt[2] == f"{ops},{ops}":
                c["setcc; test"] += 1
                b["setcc; test"] += nxt[3]
        if mn == "test":
            c["test"] += 1
        if mn in ("rol", "ror"):
            c["rol/ror"] += 1
        if mn == "bswap":
            c["bswap"] += 1
        if mn == "mul":
            c["mul (one operand)"] += 1
        if mn in ("adc", "sbb"):
            c["adc/sbb"] += 1
        if mn == "imul":
            c["imul"] += 1
    c["functions"] = len(funcs)
    c["functions with >1 ret"] = sum(1 for v in rets.values() if v > 1)
    c["ret"] = sum(rets.values())
    rows = {k: [c[k], b.get(k, 0)] for k in sorted(c)}
    rows["REX share (%)"] = [round(100.0 * rex / max(1, c["instructions"]), 2), 0]
    return rows


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("files", nargs="*")
    ap.add_argument("--json", help="write the counts of all files to this file")
    ap.add_argument("--compare", nargs=2, metavar=("BEFORE", "AFTER"), help="compare two --json outputs")
    args = ap.parse_args()
    if args.compare:
        before, after = (json.load(open(p)) for p in args.compare)
        for f in sorted(set(before) | set(after)):
            print(f"== {f}")
            rb, ra = before.get(f, {}), after.get(f, {})
            print("| Pattern | before | after | change | bytes before | bytes after |")
            print("|---|---|---|---|---|---|")
            for k in sorted(set(rb) | set(ra)):
                x, y = rb.get(k, [0, 0]), ra.get(k, [0, 0])
                d = round(y[0] - x[0], 2)
                print(f"| {k} | {x[0]} | {y[0]} | {d:+} | {x[1]} | {y[1]} |")
        return 0
    if not args.files:
        ap.error("no input files")
    res = {}
    for f in args.files:
        res[f.rsplit("/", 1)[-1]] = count(f)
        print(f"== {f}")
        for k, (n, by) in res[f.rsplit("/", 1)[-1]].items():
            print(f"{k}\t{n}\t{by if by else ''}")
    if args.json:
        with open(args.json, "w") as fh:
            json.dump(res, fh, indent=1, sort_keys=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
