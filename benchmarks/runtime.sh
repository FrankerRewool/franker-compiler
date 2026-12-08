#!/bin/sh
# Run time and code size of the benchmark programs: frcc against an older
# frcc (BASELINE) and gcc, per backend and optimization level.
#
# usage: benchmarks/runtime.sh [FRCC] [RUNS] [LEVELS]
#   BASELINE=/path/to/older/frcc   add rows for an older compiler
#   PROGRAMS="matmul sieve ..."    subset of benchmarks/programs (default: all
#                                  that print a result)
#   EXTRA="-mavx2"                 more flags for frcc and gcc (the same
#                                  spelling works for both); not for BASELINE
#   GCC_ALSO="-O3"                 rows for gcc at more levels (frcc stays at
#                                  LEVELS)
#
# Code placement alone moves the run time of a hot loop by 10-25 % on the
# reference machine (measured: the same `strings` binary took 64 to 80 ms
# depending on how far a padding object linked before it shifted its
# code). So every configuration is built in LAYOUTS (default 5) code
# layouts — with padding functions of different sizes linked first — and
# run RUNS times (default 5) each. Reported: the median over the layouts
# of the best run per layout, and the range of those bests, in
# milliseconds; the size of the .text section of the build without
# padding, in bytes. Outputs are compared with gcc's: a different output
# stops the script with status 1.
set -eu
LC_ALL=C
export LC_ALL

FRCC=${1:-target/release/frcc}
RUNS=${2:-5}
LEVELS=${3:-"-O2"}
BASELINE=${BASELINE:-}
EXTRA=${EXTRA:-}
GCC_ALSO=${GCC_ALSO:-}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
abspath() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }
FRCC=$(abspath "$FRCC")
[ -n "$BASELINE" ] && BASELINE=$(abspath "$BASELINE")
FRC_INCLUDE_DIR=${FRC_INCLUDE_DIR:-$ROOT/lib/include}
export FRC_INCLUDE_DIR
PROGRAMS=${PROGRAMS:-"matmul nbody_int sieve strings struct_abi kernels reductions mixed lz fp ptrs interp branchy"}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/frcc-runtime.XXXXXX")
trap 'rm -rf "$WORK"' EXIT INT TERM

LAYOUTS=${LAYOUTS:-5}
# Padding sources: a function of 0, 3, 5, 8, 13, ... statements each.
k=0
for n in 0 3 5 8 13 21 34 55; do
    [ "$k" -ge "$LAYOUTS" ] && break
    python3 -c "
n = $n
print('int frc_layout_pad(int x) {')
for i in range(n): print('    x = x * 3 + %d;' % i)
print('    return x;\n}')" > "$WORK/pad$k.c"
    k=$((k + 1))
done

best_runs() { # best_runs EXE... -> "median min max" of the per-executable best of RUNS runs
    python3 - "$RUNS" "$@" <<'PY'
import subprocess, sys, time
runs, exes = int(sys.argv[1]), sys.argv[2:]
bests = []
for exe in exes:
    best = None
    for _ in range(runs):
        t = time.perf_counter()
        subprocess.run([exe], stdout=subprocess.DEVNULL, check=False)
        d = (time.perf_counter() - t) * 1000
        best = d if best is None or d < best else best
    bests.append(best)
bests.sort()
print(f"{bests[len(bests) // 2]:.1f} {bests[0]:.1f}-{bests[-1]:.1f}")
PY
}

# build_layouts COMPILER-COMMAND... -- SRC OUT: OUT (no padding) and OUT.0 .. OUT.(LAYOUTS-1)
build_layouts() {
    out=$1 src=$2
    shift 2
    "$@" -o "$out" "$src"
    k=0
    while [ "$k" -lt "$LAYOUTS" ]; do
        "$@" -o "$out.$k" "$WORK/pad$k.c" "$src"
        k=$((k + 1))
    done
}

layouts_of() { k=0; while [ "$k" -lt "$LAYOUTS" ]; do printf '%s ' "$1.$k"; k=$((k + 1)); done; }

text_size() { size -A "$1" | awk '$1 == ".text" { print $2 }'; }

echo "Run time (ms): median over $LAYOUTS code layouts of the best of $RUNS runs, and the range of those bests; .text size (bytes)"
echo
printf '| Program | Level | Compiler | run ms | range | .text |\n|---|---|---|---:|---:|---:|\n'
for p in $PROGRAMS; do
    src=$ROOT/benchmarks/programs/$p.c
    gcc -std=c11 -w -O2 -o "$WORK/$p.ref" "$src" -lm
    "$WORK/$p.ref" > "$WORK/$p.expected"
    for level in $LEVELS; do
        row() { # row LABEL EXE
            if ! "$2" | cmp -s - "$WORK/$p.expected"; then echo "$p $level $1: output differs from gcc" >&2; exit 1; fi
            set -- "$1" "$2" $(best_runs $(layouts_of "$2"))
            printf '| %s | %s | %s | %s | %s | %s |\n' "$p" "$level${EXTRA:+ $EXTRA}" "$1" "$3" "$4" "$(text_size "$2")"
        }
        for backend in cranelift franker-native; do
            # shellcheck disable=SC2086
            build_layouts "$WORK/$p.new" "$src" "$FRCC" build "$level" $EXTRA --backend "$backend"
            row "frcc $backend" "$WORK/$p.new"
            if [ -n "$BASELINE" ]; then
                build_layouts "$WORK/$p.old" "$src" "$BASELINE" build "$level" --backend "$backend"
                row "baseline $backend" "$WORK/$p.old"
            fi
        done
        # shellcheck disable=SC2086
        build_layouts "$WORK/$p.gcc" "$src" gcc -std=c11 -w "$level" $EXTRA -lm
        row "gcc" "$WORK/$p.gcc"
        for g in $GCC_ALSO; do
            # shellcheck disable=SC2086
            build_layouts "$WORK/$p.gcc$g" "$src" gcc -std=c11 -w "$g" $EXTRA -lm
            row "gcc $g" "$WORK/$p.gcc$g"
        done
    done
done
