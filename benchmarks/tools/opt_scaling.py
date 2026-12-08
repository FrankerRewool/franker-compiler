#!/usr/bin/env python3
"""Compile-time scaling of the optimizer with module size (audit §5.2, §8.3).

    opt_scaling.py [--frcc PATH] [--sizes 500,1000,2000,4000] [--runs 3]
                   [--max-ratio 1.5] [--unit FILE --unit-arg=-I... ...]
                   [--unit-max-optimize-ms 5] [--force]

Generates units of N live functions, each
`int fK(int x){ struct s t = {x, x+K}; return t.a*t.b; }`, profiles them
with `frcc profile -O 3 --backend franker-native --json` and prints, per N,
the median `optimize` time and the time per function of `cse`, `sroa` and
`mem2reg` (the best of the runs, as `frcc profile` reports passes).

Check (exit status 1 when it fails): the time per function of `cse` and of
`sroa` at the largest N is at most --max-ratio times its value at the
smallest N. With --unit, also: the median `optimize` time of each given
unit (compiled with the --unit-arg options, e.g. OpenSSL's include
directories) is at most --unit-max-optimize-ms.

This is a timing benchmark. It refuses to run while an `openssl speed`
measurement runs on the machine (unless --force), and its numbers are only
comparable on an otherwise idle machine.
"""

import argparse
import json
import os
import platform
import subprocess
import sys
import tempfile

TRACKED = ("cse", "sroa", "mem2reg")


def default_frcc():
    here = os.path.dirname(os.path.abspath(__file__))
    exe = "frcc.exe" if os.name == "nt" else "frcc"
    return os.path.normpath(os.path.join(here, "..", "..", "target", "release", exe))


def speed_running():
    if platform.system() != "Linux":
        return False
    r = subprocess.run(["pgrep", "-f", "openssl speed"], capture_output=True, text=True)
    return bool(r.stdout.strip())


def generate(path, n):
    with open(path, "w") as f:
        f.write("struct s { int a, b; };\n")
        for k in range(1, n + 1):
            f.write(f"int f{k}(int x) {{ struct s t = {{ x, x + {k} }}; return t.a * t.b; }}\n")


def profile(frcc, src, runs, extra):
    cmd = [frcc, "profile", "-O", "3", "--backend", "franker-native", "--runs", str(runs), "--json", "-w"]
    if os.name == "nt":
        cmd += ["--target", "x86_64-unknown-linux-gnu"]
    r = subprocess.run(cmd + extra + [src], capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"opt_scaling: frcc profile failed on {src}:\n{r.stderr}")
    j = json.loads(r.stdout)
    passes = {p["name"]: p["ms"] for p in j["passes"]}
    return j["phases"]["optimize"]["median_ms"], passes, j["functions"]


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--frcc", default=default_frcc())
    ap.add_argument("--sizes", default="500,1000,2000,4000")
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--max-ratio", type=float, default=1.5)
    ap.add_argument("--unit", action="append", default=[], help="a real unit to profile (repeatable)")
    ap.add_argument("--unit-arg", action="append", default=[], help="an option for --unit compiles, e.g. --unit-arg=-Iinclude")
    ap.add_argument("--unit-max-optimize-ms", type=float, default=5.0)
    ap.add_argument("--force", action="store_true", help="run even while `openssl speed` runs")
    args = ap.parse_args()
    if not args.force and speed_running():
        print("opt_scaling: an `openssl speed` measurement is running; not measuring (use --force)", file=sys.stderr)
        return 2
    sizes = [int(s) for s in args.sizes.split(",")]
    rows = []
    with tempfile.TemporaryDirectory(prefix="frcc-scaling-") as tmp:
        for n in sizes:
            src = os.path.join(tmp, f"n{n}.c")
            generate(src, n)
            opt, passes, fns = profile(args.frcc, src, args.runs, [])
            if fns != n:
                sys.exit(f"opt_scaling: expected {n} functions, frcc reports {fns}")
            rows.append((n, opt, {p: passes.get(p, 0.0) for p in TRACKED}))
    print(f"frcc: {args.frcc}")
    print("| N | optimize (median) | " + " | ".join(f"`{p}` ms (µs/fn)" for p in TRACKED) + " |")
    print("|---|---|" + "---|" * len(TRACKED))
    for n, opt, t in rows:
        print(f"| {n} | {opt:.1f} ms | " + " | ".join(f"{t[p]:.1f} ({1000 * t[p] / n:.1f})" for p in TRACKED) + " |")
    ok = True
    (n0, _, t0), (n1, _, t1) = rows[0], rows[-1]
    for p in ("cse", "sroa"):
        a, b = 1000 * t0[p] / n0, 1000 * t1[p] / n1
        ratio = b / a if a > 0 else float("inf")
        verdict = "PASS" if ratio <= args.max_ratio else "FAIL"
        ok &= verdict == "PASS"
        print(f"{verdict}: `{p}` µs/fn at N={n1} is {ratio:.2f}x its value at N={n0} (limit {args.max_ratio}x)")
    for u in args.unit:
        opt, passes, fns = profile(args.frcc, u, args.runs, args.unit_arg)
        verdict = "PASS" if opt <= args.unit_max_optimize_ms else "FAIL"
        ok &= verdict == "PASS"
        top = sorted(passes.items(), key=lambda kv: -kv[1])[:4]
        print(f"{verdict}: {u}: optimize {opt:.1f} ms (limit {args.unit_max_optimize_ms} ms), {fns} functions; top passes " + ", ".join(f"{k} {v:.1f}" for k, v in top))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
