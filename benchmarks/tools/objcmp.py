#!/usr/bin/env python3
"""Compare the object files of two build trees (audit §8.1).

    objcmp.py BEFORE AFTER [--list] [--ext .o]

Every file with the extension under BEFORE is compared with the file of the
same relative path under AFTER. For ELF objects that differ, the sections
that differ are named (`.text`, `.rela.text`, `.symtab`, ...) with their
sizes before and after, so a difference can be explained.

Exit status: 0 when every object is identical and both trees hold the same
objects, 1 otherwise, 2 on a usage error.

Used to check that a compile-time change of frcc leaves its output
byte-identical (docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md §8.1): build the
same tree with the frcc before and after the change, then compare.
"""

import argparse
import os
import struct
import sys


def objects(root, ext):
    out = {}
    for d, _, files in os.walk(root):
        for f in files:
            if f.endswith(ext):
                p = os.path.join(d, f)
                out[os.path.relpath(p, root).replace(os.sep, "/")] = p
    return out


def elf_sections(data):
    """Section name -> (type, size, contents) of an ELF64 little-endian
    object, or None when the data is not one."""
    if len(data) < 64 or data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        return None
    shoff = struct.unpack_from("<Q", data, 0x28)[0]
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", data, 0x3A)
    if shoff == 0 or shentsize < 64 or shoff + shnum * shentsize > len(data):
        return None
    hdrs = []
    for i in range(shnum):
        name, typ, _flags, _addr, off, size = struct.unpack_from("<IIQQQQ", data, shoff + i * shentsize)
        hdrs.append((name, typ, off, size))
    strtab = hdrs[shstrndx] if shstrndx < len(hdrs) else None
    out = {}
    for i, (name, typ, off, size) in enumerate(hdrs):
        if i == 0:
            continue
        label = f"#{i}"
        if strtab is not None:
            s = data[strtab[2] + name:strtab[2] + strtab[3]]
            label = s.split(b"\0", 1)[0].decode("latin-1") or label
        body = b"" if typ == 8 else data[off:off + size]  # SHT_NOBITS
        key = label
        n = 2
        while key in out:  # several sections of one name (e.g. COMDAT)
            key = f"{label}<{n}>"
            n += 1
        out[key] = (typ, size, body)
    return out


def explain(a, b):
    sa, sb = elf_sections(a), elf_sections(b)
    if sa is None or sb is None:
        return f"not ELF64: {len(a)} -> {len(b)} bytes"
    parts = []
    for name in sorted(set(sa) | set(sb)):
        x, y = sa.get(name), sb.get(name)
        if x is None:
            parts.append(f"+{name}({y[1]})")
        elif y is None:
            parts.append(f"-{name}({x[1]})")
        elif x != y:
            parts.append(f"{name} {x[1]}->{y[1]}" if x[1] != y[1] else f"{name}({x[1]}, contents)")
    return ", ".join(parts) or "headers only"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("before")
    ap.add_argument("after")
    ap.add_argument("--ext", default=".o", help="file extension to compare (default .o)")
    ap.add_argument("--list", action="store_true", help="print every differing object with its sections")
    args = ap.parse_args()
    for d in (args.before, args.after):
        if not os.path.isdir(d):
            print(f"objcmp: not a directory: {d}", file=sys.stderr)
            return 2
    a, b = objects(args.before, args.ext), objects(args.after, args.ext)
    only_a = sorted(set(a) - set(b))
    only_b = sorted(set(b) - set(a))
    same, differ = 0, []
    text_delta = 0
    for rel in sorted(set(a) & set(b)):
        with open(a[rel], "rb") as f:
            x = f.read()
        with open(b[rel], "rb") as f:
            y = f.read()
        if x == y:
            same += 1
            continue
        differ.append((rel, explain(x, y)))
        sx, sy = elf_sections(x), elf_sections(y)
        if sx is not None and sy is not None:
            text_delta += sum(s[1] for k, s in sy.items() if k.startswith(".text")) - sum(s[1] for k, s in sx.items() if k.startswith(".text"))
    print(f"objects: {len(a)} before, {len(b)} after; identical {same}, different {len(differ)}, only before {len(only_a)}, only after {len(only_b)}")
    if differ:
        print(f".text bytes of the differing objects: {text_delta:+d}")
    if args.list or len(differ) <= 20:
        for rel, why in differ:
            print(f"  differs: {rel}: {why}")
    for rel in only_a:
        print(f"  only before: {rel}")
    for rel in only_b:
        print(f"  only after: {rel}")
    return 0 if not differ and not only_a and not only_b else 1


if __name__ == "__main__":
    sys.exit(main())
