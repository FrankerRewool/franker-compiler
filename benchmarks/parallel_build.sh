#!/bin/sh
# Parallel build scaling: wall-clock time of `frcc build -c -j N` over a
# generated set of translation units, for N = 1 .. CPUs, both backends.
#
# usage: benchmarks/parallel_build.sh [FRCC] [UNITS] [FUNCTIONS_PER_UNIT] [RUNS]
#
# The workload is generated deterministically (no random numbers), so the
# same arguments always measure the same sources. Prints a Markdown table:
# the best of RUNS wall-clock times per configuration, in milliseconds, and
# the speedup over -j 1. With gcc installed, `gcc -c` run through
# `xargs -P N` is measured as a reference for the same sources, GCC_RUNS
# times per configuration (default 1: gcc -O2 needs about a minute per run
# on this workload; GCC_RUNS=0 skips gcc).
set -eu
LC_ALL=C
export LC_ALL

FRCC=${1:-target/release/frcc}
UNITS=${2:-48}
FUNCS=${3:-300}
RUNS=${4:-5}
GCC_RUNS=${GCC_RUNS:-1}

FRCC=$(cd "$(dirname "$FRCC")" && pwd)/$(basename "$FRCC")
ROOT=$(cd "$(dirname "$0")/.." && pwd)
FRC_INCLUDE_DIR=${FRC_INCLUDE_DIR:-$ROOT/lib/include}
export FRC_INCLUDE_DIR
WORK=$(mktemp -d "${TMPDIR:-/tmp}/frcc-parallel-bench.XXXXXX")
trap 'rm -rf "$WORK"' EXIT INT TERM
cd "$WORK"

u=0
while [ "$u" -lt "$UNITS" ]; do
    awk -v u="$u" -v n="$FUNCS" 'BEGIN {
        printf "extern unsigned sink(unsigned);\n"
        for (i = 0; i < n; i++) {
            printf "static unsigned f%d_%d(unsigned a, unsigned b) {\n", u, i
            printf "    unsigned s = %du;\n", (u * 31 + i) % 97
            printf "    for (unsigned i = 0; i < a; i++) {\n"
            printf "        if ((i ^ b) & %du) s += i * %du; else s -= b >> %d;\n", (i % 7) + 1, (i % 13) + 2, i % 5
            printf "        s ^= s << %d;\n", (i % 11) + 1
            printf "    }\n    return s + a * %du;\n}\n", i % 17
        }
        printf "unsigned unit%d(unsigned x) {\n    unsigned t = 0;\n", u
        for (i = 0; i < n; i++) printf "    t += f%d_%d(x + %du, t);\n", u, i, i % 9
        printf "    return sink(t);\n}\n"
    }' > "unit$u.c"
    u=$((u + 1))
done
LINES=$(cat unit*.c | wc -l)
CPUS=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)

now_ms() { echo $(($(date +%s%N) / 1000000)); }

# best_ms COMMAND... : best wall-clock time of RUNS runs, in milliseconds.
best_ms() {
    best=
    r=0
    while [ "$r" -lt "$RUNS" ]; do
        rm -f ./*.o
        t0=$(now_ms)
        "$@" > /dev/null 2>&1 || { echo "command failed: $*" >&2; exit 1; }
        t=$(($(now_ms) - t0))
        if [ -z "$best" ] || [ "$t" -lt "$best" ]; then best=$t; fi
        r=$((r + 1))
    done
    echo "$best"
}

gcc_build() { # gcc_build JOBS OPT
    ls unit*.c | xargs -P "$1" -n 1 gcc -std=c11 "$2" -c
}

# Job counts: 1, 2, 3, ... up to the CPU count (at most 8 columns).
JOBS=
j=1
while [ "$j" -le "$CPUS" ] && [ "$j" -le 8 ]; do JOBS="$JOBS $j"; j=$((j + 1)); done

echo "Workload: $UNITS translation units x $FUNCS functions ($LINES lines of C), best of $RUNS runs, $CPUS CPUs."
echo
printf '| Compiler |'
for j in $JOBS; do printf ' -j%s (ms) |' "$j"; done
printf ' speedup at -j%s |\n' "$j"
printf '|---|'
for j in $JOBS; do printf -- '---:|'; done
printf -- '---:|\n'

row() { # row LABEL COMMAND-PREFIX... ; the job count is appended by the caller via $J
    label=$1
    shift
    printf '| %s |' "$label"
    first=
    last=
    for J in $JOBS; do
        ms=$(best_ms "$@" "$J")
        [ -z "$first" ] && first=$ms
        last=$ms
        printf ' %s |' "$ms"
    done
    awk -v a="$first" -v b="$last" 'BEGIN { printf " %.2fx |\n", (b > 0) ? a / b : 0 }'
}

frcc_build() { # frcc_build BACKEND OPT JOBS
    "$FRCC" build -c --backend "$1" "$2" -j "$3" unit*.c
}
gcc_row() { # gcc_row OPT JOBS
    gcc_build "$2" "$1"
}

row "frcc cranelift -O0" frcc_build cranelift -O0
row "frcc cranelift -O2" frcc_build cranelift -O2
row "frcc franker-native -O0" frcc_build franker-native -O0
row "frcc franker-native -O2" frcc_build franker-native -O2
if [ "$GCC_RUNS" -gt 0 ] && command -v gcc > /dev/null 2>&1; then
    RUNS=$GCC_RUNS
    row "gcc -O0 (xargs -P)" gcc_row -O0
    row "gcc -O2 (xargs -P)" gcc_row -O2
fi
