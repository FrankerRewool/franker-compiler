#!/bin/sh
# Startup time budget: wall-clock time of small frcc commands, where the
# fixed cost of the compiler (process start, thread with the compiler
# stack, option parsing, backend set-up, object cache set-up) dominates.
#
# usage: benchmarks/startup.sh [FRCC] [RUNS]
#
# Prints the median and minimum of RUNS runs (default 200) per command in
# milliseconds and the budget; exits with status 1 when a median exceeds
# its budget. The budgets are for a release build on a desktop machine;
# they are about three times what was measured on the reference machine
# (BENCHMARKS.md), so that they catch regressions, not noise.
set -eu
LC_ALL=C
export LC_ALL

FRCC=${1:-target/release/frcc}
RUNS=${2:-200}
FRCC=$(cd "$(dirname "$FRCC")" && pwd)/$(basename "$FRCC")
ROOT=$(cd "$(dirname "$0")/.." && pwd)
FRC_INCLUDE_DIR=${FRC_INCLUDE_DIR:-$ROOT/lib/include}
export FRC_INCLUDE_DIR
WORK=$(mktemp -d "${TMPDIR:-/tmp}/frcc-startup.XXXXXX")
trap 'rm -rf "$WORK"' EXIT INT TERM
cd "$WORK"
FRCC_CACHE_DIR=$WORK/cache
export FRCC_CACHE_DIR

echo 'int main(void) { return 0; }' > tiny.c
printf '#include <stdio.h>\nint main(void) { printf("hi\\n"); return 0; }\n' > hello.c
"$FRCC" build -c --incremental tiny.c > /dev/null 2>&1   # fill the cache

status=0
# measure BUDGET_MS LABEL COMMAND...
measure() {
    budget=$1 label=$2
    shift 2
    python3 - "$RUNS" "$budget" "$label" "$@" <<'PY' || status=1
import subprocess, sys, time
runs, budget, label, cmd = int(sys.argv[1]), float(sys.argv[2]), sys.argv[3], sys.argv[4:]
ts = []
for _ in range(runs):
    t = time.perf_counter()
    r = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    ts.append((time.perf_counter() - t) * 1000)
    if r.returncode != 0:
        sys.exit(f"{label}: command failed: {' '.join(cmd)}")
ts.sort()
median = ts[len(ts) // 2]
ok = median <= budget
print(f"| {label} | {median:.2f} | {ts[0]:.2f} | {budget:.0f} | {'ok' if ok else 'OVER BUDGET'} |")
sys.exit(0 if ok else 1)
PY
}

echo "Startup: median and minimum of $RUNS runs (ms), $(uname -m)"
echo
echo "| Command | median | min | budget | |"
echo "|---|---:|---:|---:|---|"
measure 2 "process start (/bin/true, reference)" /bin/true
measure 5 "frcc --version" "$FRCC" --version
measure 6 "frcc preprocess tiny.c" "$FRCC" preprocess tiny.c
measure 8 "frcc emit-object tiny.c (cranelift)" "$FRCC" emit-object tiny.c -o tiny.o
measure 8 "frcc emit-object tiny.c (franker-native)" "$FRCC" emit-object tiny.c -o tiny.o --backend franker-native
measure 10 "frcc emit-object hello.c (stdio.h)" "$FRCC" emit-object hello.c -o hello.o
measure 10 "frcc build -c --incremental tiny.c (hit)" "$FRCC" build -c --incremental tiny.c
measure 80 "frcc build hello.c (with cc link)" "$FRCC" build hello.c -o hello
exit $status
