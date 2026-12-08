#!/bin/sh
# Parallel optimization and code generation inside one translation unit:
# time of the optimizer and code generation phases and wall-clock time of
# the whole compilation, for -j 1 .. CPUs, both backends, -O0 and -O2.
#
# usage: benchmarks/function_codegen.sh [FRCC] [RUNS]
#
# Workloads (generated deterministically, no random numbers):
#   tiny    1 function
#   small   20 small functions
#   medium  300 small functions
#   many    5000 small functions
#   large   4 functions of 2500 branches each
#   mixed   `many` plus 5 x `small` as six units of one build (both levels
#           of parallelism at once)
#
# Every measurement is `frcc --json build -c --stats -j N`: the optimizer
# and code generation times are the unit's `times_ms.optimize` and
# `times_ms.codegen` (the sums over the units for `mixed`), the wall-clock
# time is measured around the process. The
# best of RUNS runs is reported, in milliseconds.
#
# With BASELINE=/path/to/older/frcc the same builds are measured with that
# compiler as well (rows marked "baseline"), to compare with a version
# that generates code on one thread.
set -eu
LC_ALL=C
export LC_ALL

FRCC=${1:-target/release/frcc}
RUNS=${2:-7}
BASELINE=${BASELINE:-}

abspath() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }
FRCC=$(abspath "$FRCC")
[ -n "$BASELINE" ] && BASELINE=$(abspath "$BASELINE")
ROOT=$(cd "$(dirname "$0")/.." && pwd)
FRC_INCLUDE_DIR=${FRC_INCLUDE_DIR:-$ROOT/lib/include}
export FRC_INCLUDE_DIR
WORK=$(mktemp -d "${TMPDIR:-/tmp}/frcc-codegen-bench.XXXXXX")
trap 'rm -rf "$WORK"' EXIT INT TERM
cd "$WORK"

gen_small_functions() { # gen_small_functions COUNT PREFIX
    awk -v n="$1" -v p="$2" 'BEGIN {
        printf "extern unsigned sink(unsigned);\n"
        for (i = 0; i < n; i++) {
            printf "static unsigned %sf%d(unsigned a, unsigned b) {\n", p, i
            printf "    unsigned s = %du;\n", (i * 31) % 97
            printf "    for (unsigned i = 0; i < a; i++) {\n"
            printf "        if ((i ^ b) & %du) s += i * %du; else s -= b >> %d;\n", (i % 7) + 1, (i % 13) + 2, i % 5
            printf "        s ^= s << %d;\n", (i % 11) + 1
            printf "    }\n    return s + a * %du;\n}\n", i % 17
        }
        printf "unsigned %sunit(unsigned x) {\n    unsigned t = 0;\n", p
        for (i = 0; i < n; i++) printf "    t += %sf%d(x + %du, t);\n", p, i, i % 9
        printf "    return sink(t);\n}\n"
    }'
}

gen_large_functions() { # gen_large_functions COUNT BRANCHES
    awk -v n="$1" -v k="$2" 'BEGIN {
        printf "extern unsigned sink(unsigned);\n"
        for (i = 0; i < n; i++) {
            printf "unsigned big%d(unsigned a, unsigned b) {\n    unsigned s = %du, t = b;\n", i, i + 1
            for (j = 0; j < k; j++) {
                printf "    if ((s ^ t) & %du) s += a * %du; else t -= s >> %d;\n", (j % 7) + 1, (j % 13) + 2, j % 5
                printf "    s ^= t << %d; t += sink(s) %% %du;\n", (j % 11) + 1, (j % 23) + 3
            }
            printf "    return s + t;\n}\n"
        }
    }'
}

echo 'unsigned only(unsigned x) { return x * 3u + 1u; }' > tiny.c
gen_small_functions 20 s_ > small.c
gen_small_functions 300 m_ > medium.c
gen_small_functions 5000 b_ > many.c
gen_large_functions 4 2500 > large.c
for u in 1 2 3 4 5; do gen_small_functions 20 "u${u}_" > "mixed$u.c"; done

CPUS=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)
JOBS=
j=1
while [ "$j" -le "$CPUS" ] && [ "$j" -le 8 ]; do JOBS="$JOBS $j"; j=$((j + 1)); done

# measure COMPILER BACKEND OPT JOBS FILE... : prints
# "OPTIMIZE_MS CODEGEN_MS WALL_MS", each the best of RUNS runs.
measure() {
    compiler=$1 backend=$2 opt=$3 jobs=$4
    shift 4
    best_opt=
    best_cg=
    best_wall=
    r=0
    while [ "$r" -lt "$RUNS" ]; do
        rm -f ./*.o
        t0=$(date +%s%N)
        "$compiler" --json build -c --stats --backend "$backend" "$opt" -j "$jobs" "$@" > stats.json 2> errors.txt || { echo "frcc failed: $(cat errors.txt)" >&2; exit 1; }
        t1=$(date +%s%N)
        cg=$(awk '/"codegen":/ { gsub(/[^0-9.]/, "", $2); s += $2 } END { printf "%.3f", s }' stats.json)
        op=$(awk '/"optimize":/ { gsub(/[^0-9.]/, "", $2); s += $2 } END { printf "%.3f", s }' stats.json)
        best_opt=$(awk -v a="${best_opt:-$op}" -v b="$op" 'BEGIN { print (b < a) ? b : a }')
        wall=$(awk -v a="$t0" -v b="$t1" 'BEGIN { printf "%.3f", (b - a) / 1000000 }')
        best_cg=$(awk -v a="${best_cg:-$cg}" -v b="$cg" 'BEGIN { print (b < a) ? b : a }')
        best_wall=$(awk -v a="${best_wall:-$wall}" -v b="$wall" 'BEGIN { print (b < a) ? b : a }')
        r=$((r + 1))
    done
    echo "$best_opt $best_cg $best_wall"
}

header() { # header TITLE
    echo
    echo "### $1"
    echo
    printf '| Workload | Compiler |'
    for j in $JOBS; do printf ' -j%s |' "$j"; done
    printf ' -j1 / -j%s |\n' "$j"
    printf '|---|---|'
    for j in $JOBS; do printf -- '---:|'; done
    printf -- '---:|\n'
}

# Rows are collected for both tables in one pass over the measurements.
: > optimize.rows
: > codegen.rows
: > wall.rows
rows() { # rows LABEL COMPILER-LABEL COMPILER BACKEND OPT FILE...
    label=$1 clabel=$2 compiler=$3 backend=$4 opt=$5
    shift 5
    cg_row="| $label | $clabel $backend $opt |"
    wall_row=$cg_row
    op_row=$cg_row
    cg1= wall1= op1= cgn= walln= opn=
    for J in $JOBS; do
        m=$(measure "$compiler" "$backend" "$opt" "$J" "$@")
        op=${m%% *}
        rest=${m#* }
        cg=${rest% *}
        wall=${rest#* }
        [ -z "$cg1" ] && cg1=$cg && wall1=$wall && op1=$op
        cgn=$cg
        walln=$wall
        opn=$op
        op_row="$op_row $(awk -v v="$op" 'BEGIN { printf "%.1f", v }') |"
        cg_row="$cg_row $(awk -v v="$cg" 'BEGIN { printf "%.1f", v }') |"
        wall_row="$wall_row $(awk -v v="$wall" 'BEGIN { printf "%.1f", v }') |"
    done
    # The optimizer does nothing at -O0: no row.
    [ "$opt" != "-O0" ] && echo "$op_row $(awk -v a="$op1" -v b="$opn" 'BEGIN { printf "%.2fx", (b > 0) ? a / b : 0 }') |" >> optimize.rows
    echo "$cg_row $(awk -v a="$cg1" -v b="$cgn" 'BEGIN { printf "%.2fx", (b > 0) ? a / b : 0 }') |" >> codegen.rows
    echo "$wall_row $(awk -v a="$wall1" -v b="$walln" 'BEGIN { printf "%.2fx", (b > 0) ? a / b : 0 }') |" >> wall.rows
}

workload() { # workload LABEL FILE...
    label=$1
    shift
    for backend in cranelift franker-native; do
        for opt in -O0 -O2; do
            rows "$label" frcc "$FRCC" "$backend" "$opt" "$@"
            [ -n "$BASELINE" ] && rows "$label" baseline "$BASELINE" "$backend" "$opt" "$@"
        done
    done
    return 0
}

lines() { cat "$@" | wc -l | tr -d ' '; }
echo "Workloads: tiny 1 function ($(lines tiny.c) lines), small 20 functions ($(lines small.c)), medium 300 ($(lines medium.c)), many 5000 ($(lines many.c)), large 4 x 2500 branches ($(lines large.c)), mixed = many + 5 x small as six units."
echo "Best of $RUNS runs, milliseconds, $CPUS CPUs. -jN is the thread budget of the build."

workload tiny tiny.c
workload small small.c
workload medium medium.c
workload many many.c
workload large large.c
workload mixed many.c mixed1.c mixed2.c mixed3.c mixed4.c mixed5.c

header "Optimizer phase (ms)"
cat optimize.rows
header "Code generation phase (ms)"
cat codegen.rows
header "Whole compilation, wall clock (ms)"
cat wall.rows
